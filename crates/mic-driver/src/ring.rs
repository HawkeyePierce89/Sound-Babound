//! The loopback ring: the output stream's WriteMix stores the call mix by
//! sample time, and the input stream's ReadInput reads it back.
//!
//! Everything is allocated once, in [`Ring::new`], and never freed while the
//! ring lives. [`Ring::write`] and [`Ring::read`] run on the HAL's realtime IO
//! thread: they take no lock, allocate nothing, never wait for each other and
//! have no panic path.
//!
//! # State
//!
//! - `samples`: 2 × capacity `f32` bit patterns, interleaved L/R. The frame of
//!   sample time `t` lives in slot `t & (capacity - 1)`.
//! - `generation`: bumped by [`Ring::invalidate`] and by every restart of the
//!   writer's range. Values come from `fetch_add`, so each belongs to one range.
//! - The range descriptor `{ seq, generation, start, end }`, a seqlock that
//!   only the writer stores to. The valid range is `[start, end)`. A descriptor
//!   whose generation differs from the ring's is invalid.
//! - `writing`: the writer flag, so the descriptor has a single writer.
//!
//! # Writer
//!
//! 1. Take `writing`; if another write holds it, drop this write.
//! 2. Keep only the last `capacity` frames.
//! 3. Continue when the descriptor is current, non-empty and ends at `t`; its
//!    start becomes `max(start, t + n - capacity)`. Otherwise restart: a fresh
//!    generation and an empty range at `t`, which drops the old range.
//! 4. Publish that eviction or restart (seqlock write), then `fence(Release)`.
//! 5. Store the samples, split at the wrap.
//! 6. Publish the extension, `end = t + n`.
//! 7. Release `writing`.
//!
//! # Reader
//!
//! 1. Load the generation `g1`, then take snapshot 1 (seqlock read).
//! 2. An unstable snapshot, another generation or an empty range: silence.
//! 3. Otherwise zero the requested frames outside `[x, y)` = request ∩ range
//!    and copy `[x, y)`.
//! 4. `fence(Acquire)`, then snapshot 2 and the generation `g2`.
//! 5. Keep the copy only if snapshot 2 is stable, `g2 == g1`, its generation is
//!    `g1` and its `start <= x`; otherwise zero the whole read.
//!
//! # Why a kept copy is right
//!
//! Every payload access is atomic, so there is no data race. Within one
//! generation `start` and `end` only grow. Every overwrite of a slot holding
//! frame `f` comes after a published descriptor that moves `start` past `f` or
//! carries a new generation, followed by a release fence. If the reader loaded
//! an overwritten sample, its acquire fence synchronizes with that release
//! fence, so snapshot 2 sees that publication or a later one (or an odd or
//! changed `seq`), and the read is zeroed. A stable snapshot 2 of the same
//! generation with `start <= x` therefore proves that every copied frame, both
//! channels, is the frame of its requested sample time. Frames are published
//! to the reader by the extension's release store of `seq`, which snapshot 1's
//! acquire load reads. (The seqlock write's own release fence, after its odd
//! `seq` store, orders later stores the same way, since a reader that sees one
//! sees an odd or newer `seq`; the separate fence of step 4 keeps the argument
//! local to the eviction.) The loom model check (`loom_tests`) runs this protocol
//! with the same orderings and fences (see `sync.rs`).

use crate::sync::{
    AtomicBool, AtomicI64, AtomicU32, AtomicU64, DESC_LOAD, DESC_STORE, Ordering, PAYLOAD_LOAD,
    PAYLOAD_STORE, fence_acquire, fence_release,
};

/// The loopback ring. See the module docs for the protocol.
pub struct Ring {
    capacity: usize,
    /// `capacity` as a sample-time distance.
    span: i64,
    /// `capacity - 1`, the slot mask.
    mask: i64,
    samples: Box<[AtomicU32]>,
    generation: AtomicU64,
    desc: Descriptor,
    writing: AtomicBool,
}

/// The seqlock-published valid range. Only the writer stores to it.
struct Descriptor {
    seq: AtomicU64,
    generation: AtomicU64,
    start: AtomicI64,
    end: AtomicI64,
}

/// One stable reading of the descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Range {
    generation: u64,
    start: i64,
    end: i64,
}

impl Ring {
    /// A silent ring of `capacity` stereo frames, or `None` unless `capacity`
    /// is a power of two and at least 2.
    pub fn new(capacity: usize) -> Option<Ring> {
        if capacity < 2 || !capacity.is_power_of_two() {
            return None;
        }
        let span = i64::try_from(capacity).ok()?;
        let samples = (0..capacity.checked_mul(2)?)
            .map(|_| AtomicU32::new(0))
            .collect();
        Some(Ring {
            capacity,
            span,
            mask: span - 1,
            samples,
            generation: AtomicU64::new(0),
            desc: Descriptor {
                seq: AtomicU64::new(0),
                generation: AtomicU64::new(0),
                start: AtomicI64::new(0),
                end: AtomicI64::new(0),
            },
            writing: AtomicBool::new(false),
        })
    }

    /// The capacity in stereo frames.
    #[cfg(test)]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Makes everything written so far silent until the next write (the first
    /// StartIO, a performed rate change).
    pub fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Stores interleaved stereo `frames` for the sample times starting at
    /// `sample_time`. An odd trailing sample is ignored. A write that finds
    /// another write in progress is dropped.
    #[cfg_attr(no_panic_check, no_panic::no_panic)]
    pub fn write(&self, sample_time: f64, frames: &[f32]) {
        if self.writing.swap(true, Ordering::Acquire) {
            return;
        }
        self.write_owned(frame_time(sample_time), frames);
        self.writing.store(false, Ordering::Release);
    }

    /// The write, with `writing` held.
    #[inline(always)]
    fn write_owned(&self, t: i64, frames: &[f32]) {
        let n = frames.len() / 2;
        // Keep only the last `capacity` frames.
        let skip = n.saturating_sub(self.capacity);
        let t = t.saturating_add(i64::try_from(skip).unwrap_or(i64::MAX));
        let mut n = n.min(self.capacity);
        // Frames past `i64::MAX` have no sample time; keep those that do.
        if t > i64::MAX.wrapping_sub(self.span) {
            n = n.min(usize::try_from(i64::MAX.wrapping_sub(t)).unwrap_or(0));
        }
        if n == 0 {
            return;
        }
        let Some(src) = frames.get(skip.wrapping_mul(2)..skip.wrapping_add(n).wrapping_mul(2))
        else {
            return;
        };
        // `n <= capacity`, which fits `i64`.
        let n_time = i64::try_from(n).unwrap_or(0);
        let end = t.saturating_add(n_time);

        let current = self.own_range();
        let generation = self.generation.load(Ordering::Acquire);
        let (generation, start) = if current.generation == generation
            && current.end == t
            && current.start < current.end
        {
            (generation, current.start.max(end.saturating_sub(self.span)))
        } else {
            let fresh = self
                .generation
                .fetch_add(1, Ordering::AcqRel)
                .wrapping_add(1);
            (fresh, t)
        };

        // Publish the eviction or the restart before any slot is overwritten.
        self.publish(Range {
            generation,
            start,
            end: t,
        });
        fence_release();

        let start = if self.store_frames(t, src) {
            start
        } else {
            // Unreachable: the slots always fit. Publish an empty range rather
            // than frames that were not stored.
            end
        };
        self.publish(Range {
            generation,
            start,
            end,
        });
    }

    /// Stores `src` (whole frames) into the slots of the sample times from
    /// `t`, split at the wrap. False if the slots do not fit.
    #[inline(always)]
    fn store_frames(&self, t: i64, src: &[f32]) -> bool {
        let Some((first, second)) = self.slots(t, src.len()) else {
            return false;
        };
        let Some((src_first, src_second)) = src.split_at_checked(first.len()) else {
            return false;
        };
        for (slot, sample) in first.iter().zip(src_first) {
            slot.store(sample.to_bits(), PAYLOAD_STORE);
        }
        for (slot, sample) in second.iter().zip(src_second) {
            slot.store(sample.to_bits(), PAYLOAD_STORE);
        }
        true
    }

    /// Fills interleaved stereo `out` with the frames of the sample times
    /// starting at `sample_time`: the verified written frames, silence for
    /// every other frame, or silence throughout when the copy cannot be
    /// verified. An odd trailing sample is left untouched.
    #[cfg_attr(no_panic_check, no_panic::no_panic)]
    pub fn read(&self, sample_time: f64, out: &mut [f32]) {
        self.read_impl(sample_time, out, || {});
    }

    /// [`Ring::read`] calling `hook` between the copy and the re-check.
    #[cfg(all(test, not(loom)))]
    pub(crate) fn read_with_hook(&self, sample_time: f64, out: &mut [f32], hook: impl FnMut()) {
        self.read_impl(sample_time, out, hook);
    }

    #[inline(always)]
    fn read_impl(&self, sample_time: f64, out: &mut [f32], mut hook: impl FnMut()) {
        let frames = out.len() / 2;
        let Some(out) = out.get_mut(..frames.wrapping_mul(2)) else {
            return;
        };
        let t = frame_time(sample_time);
        let request_end = t.saturating_add(i64::try_from(frames).unwrap_or(i64::MAX));

        let g1 = self.generation.load(Ordering::Acquire);
        let range = match self.snapshot() {
            Some(range) if range.generation == g1 && range.start < range.end => range,
            _ => {
                out.fill(0.0);
                return;
            }
        };
        let x = t.max(range.start);
        let y = request_end.min(range.end);
        if x >= y {
            out.fill(0.0);
            return;
        }
        // `t <= x < y <= request_end`, so both distances fit the request.
        let offset = usize::try_from(x.wrapping_sub(t)).unwrap_or(usize::MAX);
        let len = usize::try_from(y.wrapping_sub(x)).unwrap_or(usize::MAX);
        let Some((before, rest)) = out.split_at_mut_checked(offset.saturating_mul(2)) else {
            out.fill(0.0);
            return;
        };
        before.fill(0.0);
        let Some((inside, after)) = rest.split_at_mut_checked(len.saturating_mul(2)) else {
            rest.fill(0.0);
            return;
        };
        after.fill(0.0);
        if !self.load_frames(x, inside) {
            inside.fill(0.0);
            return;
        }

        hook();

        fence_acquire();
        let verified = self.snapshot();
        let g2 = self.generation.load(Ordering::Acquire);
        let kept = matches!(verified, Some(r) if r.generation == g1 && r.start <= x) && g2 == g1;
        if !kept {
            inside.fill(0.0);
        }
    }

    /// Copies the slots of the sample times from `x` into `dst` (whole
    /// frames), split at the wrap. False if the slots do not fit.
    #[inline(always)]
    fn load_frames(&self, x: i64, dst: &mut [f32]) -> bool {
        let Some((first, second)) = self.slots(x, dst.len()) else {
            return false;
        };
        let Some((dst_first, dst_second)) = dst.split_at_mut_checked(first.len()) else {
            return false;
        };
        for (sample, slot) in dst_first.iter_mut().zip(first) {
            *sample = f32::from_bits(slot.load(PAYLOAD_LOAD));
        }
        for (sample, slot) in dst_second.iter_mut().zip(second) {
            *sample = f32::from_bits(slot.load(PAYLOAD_LOAD));
        }
        true
    }

    /// The `samples` slots of `len` samples from the slot of sample time `t`:
    /// the part up to the end of the ring and the part wrapped to its start.
    #[inline(always)]
    fn slots(&self, t: i64, len: usize) -> Option<(&[AtomicU32], &[AtomicU32])> {
        // The mask keeps the slot in `0..capacity`, also for negative times.
        let slot = usize::try_from(t & self.mask).ok()?;
        let tail = self.samples.get(slot.wrapping_mul(2)..)?;
        if len <= tail.len() {
            Some((tail.get(..len)?, &[]))
        } else {
            let head = self.samples.get(..len.wrapping_sub(tail.len()))?;
            Some((tail, head))
        }
    }

    /// The descriptor as the writer, its only storer, sees it.
    #[inline(always)]
    fn own_range(&self) -> Range {
        Range {
            generation: self.desc.generation.load(DESC_LOAD),
            start: self.desc.start.load(DESC_LOAD),
            end: self.desc.end.load(DESC_LOAD),
        }
    }

    /// One seqlock write of the descriptor.
    #[inline(always)]
    fn publish(&self, range: Range) {
        let seq = self.desc.seq.load(Ordering::Relaxed);
        self.desc.seq.store(seq.wrapping_add(1), DESC_STORE);
        fence_release();
        self.desc.generation.store(range.generation, DESC_STORE);
        self.desc.start.store(range.start, DESC_STORE);
        self.desc.end.store(range.end, DESC_STORE);
        self.desc.seq.store(seq.wrapping_add(2), Ordering::Release);
    }

    /// One seqlock read of the descriptor: `None` while a publication is in
    /// progress or when one happened across the field loads.
    #[inline(always)]
    fn snapshot(&self) -> Option<Range> {
        let before = self.desc.seq.load(Ordering::Acquire);
        if before & 1 != 0 {
            return None;
        }
        let range = Range {
            generation: self.desc.generation.load(DESC_LOAD),
            start: self.desc.start.load(DESC_LOAD),
            end: self.desc.end.load(DESC_LOAD),
        };
        fence_acquire();
        let after = self.desc.seq.load(Ordering::Relaxed);
        (before == after).then_some(range)
    }
}

/// The HAL's sample time as a frame time: `floor`, then a saturating cast
/// (NaN gives 0, ±inf saturate).
#[inline(always)]
fn frame_time(sample_time: f64) -> i64 {
    sample_time.floor() as i64
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool as StdBool, AtomicI64 as StdI64, Ordering as Std};
    use std::thread;
    use std::time::Duration;

    /// The test encoding of frame `t`: L = t, R = −t − 1.
    fn frame(t: i64) -> [f32; 2] {
        [t as f32, (-t - 1) as f32]
    }

    /// The encoded frames of the sample times `t..t + n`.
    fn frames(t: i64, n: usize) -> Vec<f32> {
        (0..n as i64).flat_map(|i| frame(t + i)).collect()
    }

    fn read(ring: &Ring, t: i64, n: usize) -> Vec<f32> {
        let mut out = vec![f32::NAN; n * 2];
        ring.read(t as f64, &mut out);
        out
    }

    /// For each frame of `out` (read at `t`): `Some(time)` if it is the frame
    /// of its sample time, `None` if silent. Panics on anything else.
    fn decode(t: i64, out: &[f32]) -> Vec<Option<i64>> {
        out.as_chunks::<2>()
            .0
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let time = t + i as i64;
                if *f == frame(time) {
                    Some(time)
                } else if *f == [0.0, 0.0] {
                    None
                } else {
                    panic!(
                        "frame {time} read as {f:?}, expected {:?} or silence",
                        frame(time)
                    )
                }
            })
            .collect()
    }

    /// The sample times of the audible frames of a read at `t` of `n` frames.
    fn audible(ring: &Ring, t: i64, n: usize) -> Vec<i64> {
        decode(t, &read(ring, t, n)).into_iter().flatten().collect()
    }

    fn times(range: std::ops::Range<i64>) -> Vec<i64> {
        range.collect()
    }

    fn ring(capacity: usize) -> Ring {
        Ring::new(capacity).unwrap()
    }

    #[test]
    fn new_wants_a_power_of_two_of_at_least_two() {
        assert!(Ring::new(0).is_none());
        assert!(Ring::new(1).is_none());
        assert!(Ring::new(3).is_none());
        assert!(Ring::new(12).is_none());
        assert_eq!(Ring::new(2).unwrap().capacity(), 2);
        assert_eq!(
            Ring::new(crate::ids::RING_FRAMES).unwrap().capacity(),
            65_536
        );
    }

    #[test]
    fn a_new_ring_is_silent() {
        let ring = ring(8);
        assert_eq!(read(&ring, 0, 8), vec![0.0; 16]);
        assert_eq!(read(&ring, -4, 8), vec![0.0; 16]);
    }

    #[test]
    fn write_then_read_at_the_same_time_returns_the_same_frames() {
        let ring = ring(8);
        ring.write(0.0, &frames(0, 4));
        assert_eq!(read(&ring, 0, 4), frames(0, 4));
        ring.write(4.0, &frames(4, 3));
        assert_eq!(read(&ring, 4, 3), frames(4, 3));
        assert_eq!(read(&ring, 0, 7), frames(0, 7));
    }

    #[test]
    fn write_then_read_across_the_wrap() {
        let ring = ring(8);
        // Slots 6, 7, 0, 1.
        ring.write(6.0, &frames(6, 4));
        assert_eq!(read(&ring, 6, 4), frames(6, 4));
        // A continuation that wraps again.
        ring.write(10.0, &frames(10, 4));
        assert_eq!(read(&ring, 6, 8), frames(6, 8));
    }

    #[test]
    fn fractional_sample_times_floor() {
        let ring = ring(8);
        ring.write(2.75, &frames(2, 2));
        assert_eq!(read(&ring, 2, 2), frames(2, 2));
        let mut out = vec![f32::NAN; 4];
        ring.read(2.5, &mut out);
        assert_eq!(out, frames(2, 2));
    }

    #[test]
    fn reads_outside_the_range_are_silent_for_exactly_the_outside_frames() {
        let ring = ring(16);
        ring.write(10.0, &frames(10, 4)); // [10, 14)
        // Wholly before and wholly after.
        assert_eq!(audible(&ring, 0, 10), Vec::<i64>::new());
        assert_eq!(audible(&ring, 14, 6), Vec::<i64>::new());
        // Partly before, partly after, and both.
        assert_eq!(audible(&ring, 8, 4), times(10..12));
        assert_eq!(audible(&ring, 12, 4), times(12..14));
        assert_eq!(audible(&ring, 8, 8), times(10..14));
        let out = read(&ring, 8, 8);
        assert_eq!(&out[..4], &[0.0; 4]);
        assert_eq!(&out[4..12], &frames(10, 4)[..]);
        assert_eq!(&out[12..], &[0.0; 4]);
    }

    #[test]
    fn a_gap_between_two_writes_is_never_audio() {
        let ring = ring(16);
        ring.write(0.0, &frames(0, 4));
        ring.write(10.0, &frames(10, 4));
        // The gap is silent, and the restart dropped the old range.
        assert_eq!(audible(&ring, 0, 14), times(10..14));
        // Even what the slots of the gap held before stays silent.
        let ring = ring_with_history();
        ring.write(40.0, &frames(40, 2));
        ring.write(44.0, &frames(44, 2));
        assert_eq!(audible(&ring, 40, 6), vec![44, 45]);
    }

    /// A 16-frame ring whose every slot has held a frame.
    fn ring_with_history() -> Ring {
        let ring = ring(16);
        ring.write(0.0, &frames(0, 16));
        ring.write(16.0, &frames(16, 16));
        ring
    }

    #[test]
    fn a_read_before_its_write_is_silent() {
        let ring = ring_with_history();
        assert_eq!(audible(&ring, 32, 4), Vec::<i64>::new());
        ring.write(32.0, &frames(32, 4));
        assert_eq!(audible(&ring, 32, 4), times(32..36));
    }

    #[test]
    fn a_backward_jump_drops_the_old_range() {
        let ring = ring(16);
        ring.write(100.0, &frames(100, 4));
        ring.write(50.0, &frames(50, 4));
        assert_eq!(audible(&ring, 100, 4), Vec::<i64>::new());
        assert_eq!(audible(&ring, 50, 4), times(50..54));
        // A jump back to the old range's end is not a continuation either.
        ring.write(104.0, &frames(104, 2));
        assert_eq!(audible(&ring, 100, 6), vec![104, 105]);
    }

    #[test]
    fn a_reader_past_the_last_written_frame_gets_silence_from_the_first_unwritten_one() {
        let ring = ring_with_history();
        ring.write(32.0, &frames(32, 8));
        assert_eq!(audible(&ring, 36, 8), times(36..40));
        let out = read(&ring, 36, 8);
        assert_eq!(&out[8..], &[0.0; 8]);
    }

    #[test]
    fn frames_evicted_by_a_wrap_are_silent() {
        let ring = ring(8);
        ring.write(0.0, &frames(0, 6));
        ring.write(6.0, &frames(6, 6)); // evicts 0..4
        assert_eq!(audible(&ring, 0, 12), times(4..12));
        ring.write(12.0, &frames(12, 1)); // evicts 4
        assert_eq!(audible(&ring, 0, 13), times(5..13));
    }

    #[test]
    fn invalidate_silences_everything_until_the_next_write() {
        let ring = ring(16);
        ring.write(0.0, &frames(0, 8));
        ring.invalidate();
        assert_eq!(audible(&ring, 0, 8), Vec::<i64>::new());
        assert_eq!(audible(&ring, 0, 8), Vec::<i64>::new());
        // The next write starts a new range, even where the old one ended.
        ring.write(8.0, &frames(8, 4));
        assert_eq!(audible(&ring, 0, 12), times(8..12));
    }

    #[test]
    fn more_frames_than_the_capacity_keeps_the_last_capacity() {
        let ring = ring(8);
        ring.write(0.0, &frames(0, 12));
        assert_eq!(audible(&ring, 0, 12), times(4..12));
        // And it continues from its real end.
        ring.write(12.0, &frames(12, 2));
        assert_eq!(audible(&ring, 0, 14), times(6..14));
    }

    #[test]
    fn odd_trailing_samples_are_ignored() {
        let ring = ring(8);
        let mut src = frames(0, 2);
        src.push(99.0);
        ring.write(0.0, &src);
        assert_eq!(audible(&ring, 0, 4), times(0..2));
        // The next frame continues at 2, not 2.5.
        ring.write(2.0, &frames(2, 1));
        assert_eq!(audible(&ring, 0, 4), times(0..3));
        let mut out = vec![f32::NAN; 5];
        ring.read(0.0, &mut out);
        assert_eq!(&out[..4], &frames(0, 2)[..]);
        assert!(out[4].is_nan(), "the odd trailing sample is left untouched");
    }

    #[test]
    fn empty_writes_and_reads_do_nothing() {
        let ring = ring(8);
        ring.write(0.0, &frames(0, 4));
        ring.write(4.0, &[]);
        ring.write(4.0, &[1.0]);
        let mut out: [f32; 0] = [];
        ring.read(0.0, &mut out);
        ring.write(4.0, &frames(4, 2));
        assert_eq!(audible(&ring, 0, 6), times(0..6));
    }

    #[test]
    fn negative_sample_times_work() {
        let ring = ring(8);
        ring.write(-10.0, &frames(-10, 6));
        assert_eq!(audible(&ring, -12, 10), times(-10..-4));
        ring.write(-4.0, &frames(-4, 6)); // crosses zero, evicts -10..-8
        assert_eq!(audible(&ring, -12, 16), times(-6..2));
    }

    #[test]
    fn nan_infinite_huge_and_negative_sample_times_do_not_panic() {
        let ring = ring(8);
        let src = frames(0, 4);
        let mut out = vec![0.0f32; 8];
        for t in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MAX,
            f64::MIN,
            1e300,
            -1e300,
            9.3e18,
            -9.3e18,
            i64::MAX as f64,
            i64::MIN as f64,
            -1.0,
            -0.5,
            f64::MIN_POSITIVE,
        ] {
            ring.write(t, &src);
            ring.read(t, &mut out);
            ring.read(t - 4.0, &mut out);
            ring.write(t + 4.0, &src);
            ring.read(t, &mut out);
        }
        // NaN is time 0.
        ring.write(f64::NAN, &frames(0, 2));
        assert_eq!(audible(&ring, 0, 2), times(0..2));
    }

    #[test]
    fn frames_at_the_end_of_time_are_kept_only_where_they_have_a_time() {
        let ring = ring(8);
        // From `i64::MAX - 2` only two frames have a time below `i64::MAX`.
        ring.write_owned(i64::MAX - 2, &frames(0, 4));
        let range = ring.own_range();
        assert_eq!((range.start, range.end), (i64::MAX - 2, i64::MAX));
        // At `i64::MAX` itself nothing has a time.
        ring.write_owned(i64::MAX, &frames(0, 4));
        let range = ring.own_range();
        assert_eq!((range.start, range.end), (i64::MAX - 2, i64::MAX));
        // `as f64` rounds to 2^63, which saturates to `i64::MAX`.
        let mut out = vec![1.0f32; 8];
        ring.read((i64::MAX - 2) as f64, &mut out);
        assert_eq!(out, vec![0.0; 8]);
    }

    #[test]
    fn a_concurrent_second_writer_is_dropped() {
        let ring = ring(8);
        ring.write(0.0, &frames(0, 2));
        // Another write holds the writer flag.
        ring.writing.store(true, Ordering::Relaxed);
        ring.write(2.0, &frames(2, 2));
        assert_eq!(audible(&ring, 0, 4), times(0..2));
        ring.writing.store(false, Ordering::Relaxed);
        ring.write(2.0, &frames(2, 2));
        assert_eq!(audible(&ring, 0, 4), times(0..4));
    }

    #[test]
    fn a_read_across_the_end_of_a_stable_range_keeps_its_valid_prefix() {
        let ring = ring(16);
        ring.write(0.0, &frames(0, 10));
        let mut out = vec![f32::NAN; 20];
        let mut called = false;
        ring.read_with_hook(5.0, &mut out, || called = true);
        assert!(called);
        assert_eq!(&out[..10], &frames(5, 5)[..]);
        assert_eq!(&out[10..], &[0.0; 10]);
    }

    #[test]
    fn an_overwrite_of_the_copied_slots_during_the_hook_zeroes_the_whole_read() {
        let ring = ring(16);
        ring.write(0.0, &frames(0, 8));
        let mut out = vec![f32::NAN; 16];
        // The hook laps the ring: every copied slot now holds a later frame.
        ring.read_with_hook(0.0, &mut out, || ring.write(8.0, &frames(8, 16)));
        assert_eq!(out, vec![0.0; 16]);
        // Only one slot overwritten still zeroes the whole read.
        let ring = self::ring(16);
        ring.write(0.0, &frames(0, 16));
        let mut out = vec![f32::NAN; 16];
        ring.read_with_hook(0.0, &mut out, || ring.write(16.0, &frames(16, 1)));
        assert_eq!(out, vec![0.0; 16]);
        // An extension that evicts nothing the read copied keeps it.
        let ring = self::ring(16);
        ring.write(0.0, &frames(0, 8));
        let mut out = vec![f32::NAN; 8];
        ring.read_with_hook(4.0, &mut out, || ring.write(8.0, &frames(8, 12)));
        assert_eq!(out, frames(4, 4));
    }

    #[test]
    fn an_invalidation_during_the_hook_zeroes_the_whole_read() {
        let ring = ring(16);
        ring.write(0.0, &frames(0, 8));
        let mut out = vec![f32::NAN; 16];
        ring.read_with_hook(0.0, &mut out, || ring.invalidate());
        assert_eq!(out, vec![0.0; 16]);
        // A restart (backward jump) during the hook too.
        let ring = self::ring(16);
        ring.write(4.0, &frames(4, 8));
        let mut out = vec![f32::NAN; 8];
        ring.read_with_hook(4.0, &mut out, || ring.write(0.0, &frames(0, 2)));
        assert_eq!(out, vec![0.0; 8]);
    }

    /// Checks a concurrent read at `t`: every frame is its sample time's
    /// frame or silence, and the audible frames are one contiguous block.
    /// Returns whether any frame was audible.
    fn check_read(t: i64, out: &[f32]) -> bool {
        let decoded = decode(t, out);
        let first = decoded.iter().position(Option::is_some);
        let last = decoded.iter().rposition(Option::is_some);
        match (first, last) {
            (Some(first), Some(last)) => {
                assert!(
                    decoded[first..=last].iter().all(Option::is_some),
                    "the audible frames of a read at {t} are not contiguous: {decoded:?}"
                );
                true
            }
            _ => false,
        }
    }

    #[test]
    fn stress_one_writer_two_readers_never_mix_frames() {
        const CAPACITY: usize = 256;
        let ring = Arc::new(ring(CAPACITY));
        let latest = Arc::new(StdI64::new(1000));
        let done = Arc::new(StdBool::new(false));

        let writer = {
            let (ring, latest, done) = (ring.clone(), latest.clone(), done.clone());
            thread::spawn(move || {
                // Times from 1000, so no frame encodes as silence.
                let mut t = 1000i64;
                let mut block = 0u64;
                while !done.load(Std::Relaxed) {
                    block += 1;
                    if block.is_multiple_of(97) {
                        t += 13; // a gap
                    }
                    if block.is_multiple_of(151) {
                        ring.invalidate();
                    }
                    ring.write(t as f64, &frames(t, 37));
                    t += 37;
                    latest.store(t, Std::Relaxed);
                    thread::sleep(Duration::from_micros(20));
                }
            })
        };

        let reader = |sleep_in_hook: Option<Duration>, reads: u32, seed: u64| {
            let (ring, latest) = (ring.clone(), latest.clone());
            thread::spawn(move || {
                let mut rng = seed;
                let mut audible_reads = 0u32;
                let mut out = vec![0.0f32; 2 * 96];
                for _ in 0..reads {
                    rng = rng
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    let end = latest.load(Std::Relaxed);
                    let back = (rng >> 33) % (CAPACITY as u64 + 64);
                    let n = 1 + ((rng >> 20) % 96) as usize;
                    let t = end - back as i64;
                    let out = &mut out[..2 * n];
                    match sleep_in_hook {
                        Some(pause) => ring.read_with_hook(t as f64, out, || thread::sleep(pause)),
                        None => ring.read(t as f64, out),
                    }
                    if check_read(t, out) {
                        audible_reads += 1;
                    }
                }
                audible_reads
            })
        };
        let fast = reader(None, 20_000, 1);
        let sleepy = reader(Some(Duration::from_millis(1)), 200, 2);
        let fast_audible = fast.join().unwrap();
        let _sleepy_audible = sleepy.join().unwrap();
        done.store(true, Std::Relaxed);
        writer.join().unwrap();
        assert!(fast_audible > 0, "the fast reader never read audio");
    }
}

#[cfg(all(test, loom))]
mod loom_tests {
    use super::Ring;
    use crate::sync::{
        AtomicBool, AtomicU32, DESC_LOAD, DESC_STORE, PAYLOAD_LOAD, PAYLOAD_STORE, fence_acquire,
        fence_release,
    };
    use loom::sync::Arc;
    use loom::thread;
    use std::sync::Arc as StdArc;
    use std::sync::atomic::{AtomicBool as StdBool, Ordering as Std};

    fn frame(t: i64) -> [f32; 2] {
        [t as f32, (-t - 1) as f32]
    }

    fn frames(t: i64, n: usize) -> Vec<f32> {
        (0..n as i64).flat_map(|i| frame(t + i)).collect()
    }

    /// Message passing through the sync module's orderings: a Relaxed payload
    /// store, (`fence_release`), a Relaxed flag store; a Relaxed flag load,
    /// (`fence_acquire`), a Relaxed payload load. Returns whether any
    /// execution read the flag set and the payload stale.
    fn message_passing(fences: bool) -> bool {
        let stale = StdArc::new(StdBool::new(false));
        let seen = stale.clone();
        loom::model(move || {
            let data = Arc::new(AtomicU32::new(0));
            let flag = Arc::new(AtomicBool::new(false));
            let writer = {
                let (data, flag) = (data.clone(), flag.clone());
                thread::spawn(move || {
                    data.store(42, PAYLOAD_STORE);
                    if fences {
                        fence_release();
                    }
                    flag.store(true, DESC_STORE);
                })
            };
            if flag.load(DESC_LOAD) {
                if fences {
                    fence_acquire();
                }
                if data.load(PAYLOAD_LOAD) != 42 {
                    seen.store(true, Std::Relaxed);
                }
            }
            writer.join().unwrap();
        });
        stale.load(Std::Relaxed)
    }

    #[test]
    fn loom_litmus_without_fences_finds_the_stale_read() {
        assert!(message_passing(false));
    }

    #[test]
    fn loom_litmus_with_fences_never_reads_stale() {
        assert!(!message_passing(true));
    }

    /// The model with at most `PREEMPTIONS` preemptions per execution (the
    /// bound loom recommends; every interleaving within it is explored).
    fn bounded_model(f: impl Fn() + Sync + Send + 'static) {
        let mut builder = loom::model::Builder::new();
        if builder.preemption_bound.is_none() {
            builder.preemption_bound = Some(PREEMPTIONS);
        }
        builder.check(f);
    }

    const PREEMPTIONS: usize = 3;

    #[test]
    fn loom_one_writer_wrapping_and_one_reader_read_right_frames_or_silence() {
        bounded_model(|| {
            let ring = Arc::new(Ring::new(4).unwrap());
            let writer = {
                let ring = ring.clone();
                thread::spawn(move || {
                    // Slots 1, 2; then 3, 0, 1, which wraps and evicts frame 1.
                    ring.write(1.0, &frames(1, 2));
                    ring.write(3.0, &frames(3, 3));
                })
            };
            let reader = {
                let ring = ring.clone();
                thread::spawn(move || {
                    let mut out = [f32::NAN; 8];
                    ring.read(1.0, &mut out);
                    out
                })
            };
            let out = reader.join().unwrap();
            let decoded: Vec<Option<i64>> = out
                .as_chunks::<2>()
                .0
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    let time = 1 + i as i64;
                    if *f == frame(time) {
                        Some(time)
                    } else {
                        assert_eq!(*f, [0.0, 0.0], "frame {time} read as {f:?}");
                        None
                    }
                })
                .collect();
            let first = decoded.iter().position(Option::is_some);
            let last = decoded.iter().rposition(Option::is_some);
            if let (Some(first), Some(last)) = (first, last) {
                assert!(
                    decoded[first..=last].iter().all(Option::is_some),
                    "{decoded:?}"
                );
            }
            writer.join().unwrap();
            // After both writes, the evicted frame is silent and the rest right.
            let mut out = [f32::NAN; 8];
            ring.read(1.0, &mut out);
            let mut expected = vec![0.0, 0.0];
            expected.extend(frames(2, 3));
            assert_eq!(out.to_vec(), expected);
        });
    }

    /// The other data written over the same sample times by a restart.
    fn other_frame(t: i64) -> [f32; 2] {
        [100.0 + t as f32, -100.0 - t as f32]
    }

    /// With frames 1 to 3 written, the writer restarts over the same slots
    /// with other data (by `invalidate` then a write, or by a write that
    /// jumps back) while a reader reads frames 1 and 2: every read is the old frames,
    /// the new ones or silence, never a mix of the two generations.
    fn restart_while_reading(invalidate: bool) {
        bounded_model(move || {
            let ring = Arc::new(Ring::new(4).unwrap());
            // The range is [1, 4), so a write at 1 jumps back and restarts.
            ring.write(1.0, &frames(1, 3));
            let writer = {
                let ring = ring.clone();
                thread::spawn(move || {
                    if invalidate {
                        ring.invalidate();
                    }
                    let other: Vec<f32> = (1..=2).flat_map(other_frame).collect();
                    ring.write(1.0, &other);
                })
            };
            let reader = {
                let ring = ring.clone();
                thread::spawn(move || {
                    let mut out = [f32::NAN; 4];
                    ring.read(1.0, &mut out);
                    out
                })
            };
            let out = reader.join().unwrap();
            let (mut old, mut new) = (false, false);
            for (i, f) in out.as_chunks::<2>().0.iter().enumerate() {
                let time = 1 + i as i64;
                if *f == frame(time) {
                    old = true;
                } else if *f == other_frame(time) {
                    new = true;
                } else {
                    assert_eq!(*f, [0.0, 0.0], "frame {time} read as {f:?}");
                }
            }
            assert!(!(old && new), "a mix of two generations: {out:?}");
            writer.join().unwrap();
            let mut out = [f32::NAN; 4];
            ring.read(1.0, &mut out);
            let expected: Vec<f32> = (1..=2).flat_map(other_frame).collect();
            assert_eq!(out.to_vec(), expected);
        });
    }

    #[test]
    fn loom_an_invalidate_while_reading_never_mixes_generations() {
        restart_while_reading(true);
    }

    #[test]
    fn loom_a_restart_while_reading_never_mixes_generations() {
        restart_while_reading(false);
    }
}
