//! The device clock: the host clock, the ticks per zero-timestamp period and
//! the published timeline that `GetZeroTimeStamp` reads.
//!
//! # Ticks per period
//!
//! One zero-timestamp period is [`ZERO_TIMESTAMP_PERIOD`] frames. In host
//! ticks that is the reduced integer ratio `num / den`, with
//! `num = 16384 · 10⁹ · denom` and `den = numer · rate` (the mach timebase's
//! `numer`/`denom` convert ticks to nanoseconds). [`PeriodRatio::new`] computes
//! it outside the realtime thread; a ratio that does not fit `u64`, or a zero
//! factor, is refused, which fails `Initialize`. Real timebases fit: 1/1 on
//! Intel, 125/3 on Apple Silicon.
//!
//! # Timelines and their publication
//!
//! A [`Timeline`] is `{ anchor, ratio, seed }`: the host time of sample time 0,
//! the ratio of its rate and its seed. A new timeline (the first start, a
//! performed rate change) has anchor = now and sample origin 0, and takes the
//! next seed: the seed is the publication number, a counter.
//!
//! [`TimelineCell`] holds 4 slots of atomics, each with a `tag`, plus
//! `current`. The publisher runs only under the device's state mutex, on
//! non-realtime threads, and takes publication number `p = current + 1`. It
//! writes slot `p % 4`: `tag = 0`, `fence(Release)`, the fields, `tag = p`
//! (Release), `current = p` (Release).
//!
//! The timestamp call reads in at most 4 attempts: load `current` (Acquire),
//! giving `p`; check the slot's `tag == p` (Acquire); read the fields;
//! `fence(Acquire)`; re-check `tag == p`. If it read a field the next
//! publication of the same slot stored, its acquire fence synchronizes with
//! that publication's release fence, so the re-check sees `tag = 0` or a later
//! tag, never `p` again (tags are unique per slot). A paused publisher only
//! ever writes slot `current + 1`, so the slot `current` names is complete and
//! the first attempt succeeds. An attempt fails only if the reader itself
//! stalls across 3 complete publications; after 4 failed attempts the call
//! returns `kAudioHardwareUnspecifiedError`. A slot whose `num` or `den` reads
//! as 0 (never published) counts as a failed attempt, so the read side never
//! divides by zero.
//!
//! # Zero timestamp
//!
//! In `u128` integer arithmetic: `elapsed = now - anchor` (saturating at 0),
//! `periods = elapsed · den / num`, sample time `periods · 16384`, host time
//! `anchor + periods · num / den`. `periods` is computed directly, so a late
//! call catches up by whole periods at once. Within one seed the pair is
//! constant inside a period and never goes backwards.

use std::num::{NonZeroU64, NonZeroU128};
use std::sync::atomic::{AtomicU64, Ordering, fence};

use objc2_core_audio::kAudioHardwareUnspecifiedError;

use crate::Status;
use crate::ids::ZERO_TIMESTAMP_PERIOD;

/// The host's clock: `mach_absolute_time` in production, a fake in tests.
pub trait HostClock: Send + Sync {
    /// The current host time, in ticks.
    fn now(&self) -> u64;
    /// The tick-to-nanosecond conversion, `(numer, denom)`.
    fn timebase(&self) -> (u32, u32);
}

/// `mach_timebase_info_data_t`.
#[repr(C)]
#[derive(Default)]
struct MachTimebaseInfo {
    numer: u32,
    denom: u32,
}

// libSystem, declared by hand.
unsafe extern "C" {
    safe fn mach_absolute_time() -> u64;
    fn mach_timebase_info(info: *mut MachTimebaseInfo) -> i32;
}

/// The mach host clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct MachClock;

impl HostClock for MachClock {
    #[inline(always)]
    fn now(&self) -> u64 {
        mach_absolute_time()
    }

    /// `(0, 0)` if the kernel refuses, which [`PeriodRatio::new`] refuses.
    fn timebase(&self) -> (u32, u32) {
        let mut info = MachTimebaseInfo::default();
        // SAFETY: `info` is a valid, writable `mach_timebase_info_data_t`.
        let status = unsafe { mach_timebase_info(&mut info) };
        if status == 0 {
            (info.numer, info.denom)
        } else {
            (0, 0)
        }
    }
}

/// Host ticks per zero-timestamp period, as the reduced ratio `num / den`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeriodRatio {
    num: NonZeroU64,
    den: NonZeroU64,
}

impl PeriodRatio {
    /// The ratio for the mach `timebase` (`numer`, `denom`) and the sample
    /// `rate`. `None` for a zero factor, a rate that is not a whole positive
    /// number, or a reduced ratio that does not fit `u64`.
    pub fn new(timebase: (u32, u32), rate: f64) -> Option<PeriodRatio> {
        let (numer, denom) = timebase;
        if !(rate.is_finite() && rate >= 1.0 && rate.fract() == 0.0 && rate <= u64::MAX as f64) {
            return None;
        }
        // Whole, at least 1 and in range, so the cast is exact.
        let rate = rate as u64;
        let num = u128::from(u64::from(ZERO_TIMESTAMP_PERIOD))
            .checked_mul(1_000_000_000)?
            .checked_mul(u128::from(denom))?;
        let den = u128::from(numer).checked_mul(u128::from(rate))?;
        if num == 0 || den == 0 {
            return None;
        }
        let divisor = gcd(num, den);
        Some(PeriodRatio {
            num: NonZeroU64::new(u64::try_from(num / divisor).ok()?)?,
            den: NonZeroU64::new(u64::try_from(den / divisor).ok()?)?,
        })
    }

    /// Builds a ratio from its terms, without reducing them.
    #[cfg(test)]
    pub(crate) fn from_terms(num: u64, den: u64) -> Option<PeriodRatio> {
        Some(PeriodRatio {
            num: NonZeroU64::new(num)?,
            den: NonZeroU64::new(den)?,
        })
    }

    /// The numerator: host ticks per `den` periods.
    #[cfg(test)]
    pub fn num(&self) -> NonZeroU64 {
        self.num
    }

    /// The denominator.
    #[cfg(test)]
    pub fn den(&self) -> NonZeroU64 {
        self.den
    }
}

/// The greatest common divisor, for nonzero `a` and `b`.
fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// One published timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeline {
    /// The host time of sample time 0.
    pub anchor: u64,
    /// Host ticks per zero-timestamp period.
    pub ratio: PeriodRatio,
    /// The publication number, unique per timeline.
    pub seed: u64,
}

impl Timeline {
    /// `(sample time, host time, seed)` of the latest zero timestamp at or
    /// before `now`.
    #[inline(always)]
    fn zero_timestamp(&self, now: u64) -> Result<(f64, u64, u64), Status> {
        let num = NonZeroU128::from(self.ratio.num);
        let den = NonZeroU128::from(self.ratio.den);
        let elapsed = u128::from(now.saturating_sub(self.anchor));
        // Two `u64`s: the product cannot overflow `u128`.
        let periods = elapsed.wrapping_mul(den.get()) / num;
        let sample_time = periods as f64 * f64::from(ZERO_TIMESTAMP_PERIOD);
        let Some(ticks) = periods.checked_mul(num.get()) else {
            return Err(kAudioHardwareUnspecifiedError);
        };
        let offset = u64::try_from(ticks / den).unwrap_or(u64::MAX);
        Ok((sample_time, self.anchor.saturating_add(offset), self.seed))
    }
}

/// The number of slots, a power of two.
const SLOTS: usize = 4;

/// How many times a timestamp read tries before it gives up.
const ATTEMPTS: usize = 4;

/// One slot of the cell. `num` and `den` read as 0 until published.
struct Slot {
    tag: AtomicU64,
    anchor: AtomicU64,
    num: AtomicU64,
    den: AtomicU64,
}

impl Slot {
    const fn new() -> Slot {
        Slot {
            tag: AtomicU64::new(0),
            anchor: AtomicU64::new(0),
            num: AtomicU64::new(0),
            den: AtomicU64::new(0),
        }
    }
}

/// The published timeline. See the module docs for the protocol.
pub struct TimelineCell {
    slots: [Slot; SLOTS],
    current: AtomicU64,
}

impl TimelineCell {
    /// A cell with no timeline: every timestamp read fails until the first
    /// [`TimelineCell::publish`].
    pub const fn new() -> TimelineCell {
        TimelineCell {
            slots: [const { Slot::new() }; SLOTS],
            current: AtomicU64::new(0),
        }
    }

    /// Publishes a new timeline anchored at `anchor` with `ratio`, taking the
    /// next seed, and returns that seed. Non-realtime: the caller holds the
    /// device's state mutex, so there is one publisher at a time.
    pub fn publish(&self, anchor: u64, ratio: PeriodRatio) -> u64 {
        let p = self.write_slot(anchor, ratio);
        self.finish(p);
        p
    }

    /// [`TimelineCell::publish`] stopped after the slot's fields, before its
    /// tag and `current`: a publisher paused mid-update. Returns the slot's
    /// publication number.
    #[cfg(test)]
    pub(crate) fn publish_paused(&self, anchor: u64, ratio: PeriodRatio) -> u64 {
        self.write_slot(anchor, ratio)
    }

    /// Writes slot `p % 4` up to its fields, with `p = current + 1`.
    fn write_slot(&self, anchor: u64, ratio: PeriodRatio) -> u64 {
        let p = self.current.load(Ordering::Relaxed).wrapping_add(1);
        let Some(slot) = self.slot(p) else {
            return p;
        };
        slot.tag.store(0, Ordering::Relaxed);
        fence(Ordering::Release);
        slot.anchor.store(anchor, Ordering::Relaxed);
        slot.num.store(ratio.num.get(), Ordering::Relaxed);
        slot.den.store(ratio.den.get(), Ordering::Relaxed);
        p
    }

    /// Completes publication `p`: its tag, then `current`.
    fn finish(&self, p: u64) {
        if let Some(slot) = self.slot(p) {
            slot.tag.store(p, Ordering::Release);
        }
        self.current.store(p, Ordering::Release);
    }

    /// The current timeline, read like a timestamp; `None` if none is
    /// published (or the reads kept failing).
    #[cfg(test)]
    pub fn timeline(&self) -> Option<Timeline> {
        self.load(|| {})
    }

    /// `(sample time, host time, seed)` of the latest zero timestamp at or
    /// before `now`, or `kAudioHardwareUnspecifiedError` if no timeline could
    /// be read. Realtime: bounded, lock-free, no panic path.
    #[cfg_attr(no_panic_check, no_panic::no_panic)]
    pub fn zero_timestamp(&self, now: u64) -> Result<(f64, u64, u64), Status> {
        self.zero_timestamp_impl(now, || {})
    }

    /// [`TimelineCell::zero_timestamp`] calling `hook` in every attempt
    /// between the field reads and the re-check.
    #[cfg(test)]
    pub(crate) fn zero_timestamp_with_hook(
        &self,
        now: u64,
        hook: impl FnMut(),
    ) -> Result<(f64, u64, u64), Status> {
        self.zero_timestamp_impl(now, hook)
    }

    #[inline(always)]
    fn zero_timestamp_impl(&self, now: u64, hook: impl FnMut()) -> Result<(f64, u64, u64), Status> {
        match self.load(hook) {
            Some(timeline) => timeline.zero_timestamp(now),
            None => Err(kAudioHardwareUnspecifiedError),
        }
    }

    /// At most [`ATTEMPTS`] reads of the current slot; the first complete
    /// one wins.
    #[inline(always)]
    fn load(&self, mut hook: impl FnMut()) -> Option<Timeline> {
        for _ in 0..ATTEMPTS {
            let p = self.current.load(Ordering::Acquire);
            let Some(slot) = self.slot(p) else {
                continue;
            };
            if slot.tag.load(Ordering::Acquire) != p {
                continue;
            }
            let anchor = slot.anchor.load(Ordering::Relaxed);
            let num = slot.num.load(Ordering::Relaxed);
            let den = slot.den.load(Ordering::Relaxed);
            hook();
            fence(Ordering::Acquire);
            if slot.tag.load(Ordering::Relaxed) != p {
                continue;
            }
            let (Some(num), Some(den)) = (NonZeroU64::new(num), NonZeroU64::new(den)) else {
                continue;
            };
            return Some(Timeline {
                anchor,
                ratio: PeriodRatio { num, den },
                seed: p,
            });
        }
        None
    }

    /// The slot of publication `p`.
    #[inline(always)]
    fn slot(&self, p: u64) -> Option<&Slot> {
        // The mask keeps the index below `SLOTS`.
        self.slots.get((p & (SLOTS as u64 - 1)) as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Apple Silicon's timebase: 125/3 ns per tick.
    const APPLE_SILICON: (u32, u32) = (125, 3);
    /// Intel's timebase: 1 ns per tick.
    const INTEL: (u32, u32) = (1, 1);
    const PERIOD: f64 = ZERO_TIMESTAMP_PERIOD as f64;

    fn ratio(timebase: (u32, u32), rate: f64) -> PeriodRatio {
        PeriodRatio::new(timebase, rate).unwrap()
    }

    fn cell(anchor: u64, ratio: PeriodRatio) -> TimelineCell {
        let cell = TimelineCell::new();
        cell.publish(anchor, ratio);
        cell
    }

    /// The exact host time of `periods` periods after `anchor`, by the
    /// definition (floor of `periods · num / den`).
    fn host_of(anchor: u64, ratio: PeriodRatio, periods: u64) -> u64 {
        anchor
            + (u128::from(periods) * u128::from(ratio.num().get()) / u128::from(ratio.den().get()))
                as u64
    }

    #[test]
    fn the_ratio_is_reduced() {
        // 16384 / 48000 s = 341 333 333 1/3 ns.
        let r = ratio(INTEL, 48_000.0);
        assert_eq!((r.num().get(), r.den().get()), (1_024_000_000, 3));
        // In 125/3 ns ticks that is exactly 8 192 000 ticks.
        let r = ratio(APPLE_SILICON, 48_000.0);
        assert_eq!((r.num().get(), r.den().get()), (8_192_000, 1));
        let r = ratio(INTEL, 44_100.0);
        assert_eq!((r.num().get(), r.den().get()), (163_840_000_000, 441));
        // 491 520 000 000 / 55 125, reduced by 375.
        let r = ratio(APPLE_SILICON, 44_100.0);
        assert_eq!((r.num().get(), r.den().get()), (1_310_720_000, 147));
    }

    #[test]
    fn zero_factors_and_bad_rates_are_refused() {
        assert_eq!(PeriodRatio::new((0, 1), 48_000.0), None);
        assert_eq!(PeriodRatio::new((1, 0), 48_000.0), None);
        assert_eq!(PeriodRatio::new((0, 0), 48_000.0), None);
        for rate in [
            0.0,
            -48_000.0,
            0.5,
            44_100.5,
            f64::NAN,
            f64::INFINITY,
            -f64::INFINITY,
        ] {
            assert_eq!(PeriodRatio::new(INTEL, rate), None, "{rate}");
        }
    }

    #[test]
    fn overflow_is_refused() {
        // num = 16384 · 10⁹ · (2³² − 1) has no factor in common with 1.
        assert_eq!(PeriodRatio::new((1, u32::MAX), 1.0), None);
        // den = (2³² − 1) · 2⁶³ does not fit either, after reduction.
        assert_eq!(PeriodRatio::new((u32::MAX, 1), 2f64.powi(63)), None);
        assert_eq!(PeriodRatio::new(INTEL, f64::MAX), None);
        // The largest real timebases fit.
        assert!(PeriodRatio::new((u32::MAX, u32::MAX), 48_000.0).is_some());
    }

    #[test]
    fn mach_clock_runs_and_its_timebase_gives_a_ratio() {
        let clock = MachClock;
        let a = clock.now();
        let b = clock.now();
        assert!(b >= a);
        assert!(PeriodRatio::new(clock.timebase(), 44_100.0).is_some());
        assert!(PeriodRatio::new(clock.timebase(), 48_000.0).is_some());
    }

    #[test]
    fn an_unpublished_cell_fails() {
        let cell = TimelineCell::new();
        assert_eq!(cell.zero_timestamp(0), Err(kAudioHardwareUnspecifiedError));
        assert_eq!(
            cell.zero_timestamp(u64::MAX),
            Err(kAudioHardwareUnspecifiedError)
        );
        assert_eq!(cell.timeline(), None);
    }

    #[test]
    fn a_sequence_of_host_times_gives_the_expected_pairs() {
        // 8 192 000 ticks per period.
        let r = ratio(APPLE_SILICON, 48_000.0);
        let cell = cell(1_000, r);
        let seed = cell.timeline().unwrap().seed;
        let cases = [
            (1_000, 0.0, 1_000),
            (1_001, 0.0, 1_000),
            (1_000 + 8_191_999, 0.0, 1_000),
            (1_000 + 8_192_000, PERIOD, 1_000 + 8_192_000),
            (
                1_000 + 2 * 8_192_000 + 5,
                2.0 * PERIOD,
                1_000 + 2 * 8_192_000,
            ),
        ];
        for (now, sample, host) in cases {
            assert_eq!(cell.zero_timestamp(now), Ok((sample, host, seed)), "{now}");
        }
    }

    #[test]
    fn a_fractional_period_rounds_down() {
        // 341 333 333 1/3 ticks per period.
        let r = ratio(INTEL, 48_000.0);
        let cell = cell(0, r);
        let seed = cell.timeline().unwrap().seed;
        assert_eq!(cell.zero_timestamp(341_333_333), Ok((0.0, 0, seed)));
        assert_eq!(
            cell.zero_timestamp(341_333_334),
            Ok((PERIOD, 341_333_333, seed))
        );
        // Three periods are exactly 1 024 000 000 ticks.
        assert_eq!(
            cell.zero_timestamp(1_024_000_000),
            Ok((3.0 * PERIOD, 1_024_000_000, seed))
        );
        assert_eq!(
            cell.zero_timestamp(1_023_999_999),
            Ok((2.0 * PERIOD, 682_666_666, seed))
        );
    }

    #[test]
    fn the_same_pair_within_one_period() {
        for timebase in [INTEL, APPLE_SILICON] {
            for rate in [44_100.0, 48_000.0] {
                let r = ratio(timebase, rate);
                let anchor = 77_777;
                let cell = cell(anchor, r);
                let start = host_of(anchor, r, 4) + 1;
                let end = host_of(anchor, r, 5);
                let first = cell.zero_timestamp(start).unwrap();
                assert_eq!(first.0, 4.0 * PERIOD);
                for now in [start, start + 1, (start + end) / 2, end - 1] {
                    assert_eq!(cell.zero_timestamp(now), Ok(first), "{timebase:?} {rate}");
                }
                assert_eq!(cell.zero_timestamp(end + 1).unwrap().0, 5.0 * PERIOD);
            }
        }
    }

    #[test]
    fn a_late_call_catches_up_in_one_call() {
        for timebase in [INTEL, APPLE_SILICON] {
            for rate in [44_100.0, 48_000.0] {
                let r = ratio(timebase, rate);
                let anchor = 5_000;
                let cell = cell(anchor, r);
                let seed = cell.timeline().unwrap().seed;
                assert_eq!(cell.zero_timestamp(anchor + 10).unwrap().0, 0.0);
                // An awake stall of a thousand periods and a bit.
                let now = host_of(anchor, r, 1_000) + 3;
                assert_eq!(
                    cell.zero_timestamp(now),
                    Ok((1_000.0 * PERIOD, host_of(anchor, r, 1_000), seed)),
                    "{timebase:?} {rate}"
                );
            }
        }
    }

    #[test]
    fn the_host_time_per_period_matches_the_rate() {
        // 16384 frames at the rate, in nanoseconds, converted to ticks.
        for (timebase, tick_ns) in [(INTEL, 1.0), (APPLE_SILICON, 125.0 / 3.0)] {
            for rate in [44_100.0, 48_000.0] {
                let r = ratio(timebase, rate);
                let cell = cell(0, r);
                let now = 1_000_000_000_000u64;
                let (sample, host, _) = cell.zero_timestamp(now).unwrap();
                let seconds = host as f64 * tick_ns / 1e9;
                assert!(
                    (seconds - sample / rate).abs() < 1e-6,
                    "{timebase:?} {rate}"
                );
                assert!(host <= now);
                assert!(now - host < host_of(0, r, 1) + 1);
            }
        }
    }

    #[test]
    fn pairs_never_go_backwards() {
        for timebase in [INTEL, APPLE_SILICON] {
            for rate in [44_100.0, 48_000.0] {
                let r = ratio(timebase, rate);
                let anchor = 123_456_789;
                let cell = cell(anchor, r);
                let mut last = (0.0, 0u64);
                let mut now = anchor - 1_000;
                // A deterministic pseudo-random walk, small and large steps.
                let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
                for _ in 0..20_000 {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    now += x % 50_000_000;
                    let (sample, host, _) = cell.zero_timestamp(now).unwrap();
                    assert!(sample >= last.0 && host >= last.1, "{timebase:?} {rate}");
                    assert!(host <= now.max(anchor));
                    last = (sample, host);
                }
            }
        }
    }

    #[test]
    fn a_new_publish_gives_a_new_seed_and_origin_zero() {
        let r = ratio(APPLE_SILICON, 48_000.0);
        let cell = TimelineCell::new();
        let first = cell.publish(1_000, r);
        let before = cell.zero_timestamp(1_000 + 10 * 8_192_000).unwrap();
        assert_eq!(before, (10.0 * PERIOD, 1_000 + 10 * 8_192_000, first));
        // A restart, or a wake from sleep: a new timeline at now.
        let anchor = 1_000 + 10 * 8_192_000 + 777;
        let second = cell.publish(anchor, r);
        assert_ne!(second, first);
        assert_eq!(cell.zero_timestamp(anchor), Ok((0.0, anchor, second)));
        assert_eq!(
            cell.zero_timestamp(anchor + 8_192_000),
            Ok((PERIOD, anchor + 8_192_000, second))
        );
        // A new ratio (a rate change) takes effect with its timeline.
        let r44 = ratio(APPLE_SILICON, 44_100.0);
        let third = cell.publish(anchor + 1, r44);
        assert_eq!(
            cell.timeline(),
            Some(Timeline {
                anchor: anchor + 1,
                ratio: r44,
                seed: third
            })
        );
        // Seeds keep counting across more publications than slots.
        let seeds: Vec<u64> = (0..10).map(|i| cell.publish(i, r)).collect();
        assert!(seeds.windows(2).all(|w| w[1] == w[0] + 1));
        assert_eq!(cell.timeline().unwrap().seed, *seeds.last().unwrap());
    }

    #[test]
    fn a_paused_publish_leaves_the_old_timeline_readable() {
        let r = ratio(APPLE_SILICON, 48_000.0);
        let cell = TimelineCell::new();
        let seed = cell.publish(1_000, r);
        let paused = cell.publish_paused(5_000_000, ratio(INTEL, 44_100.0));
        assert_eq!(paused, seed + 1);
        assert_eq!(
            cell.zero_timestamp(1_000 + 8_192_000),
            Ok((PERIOD, 1_000 + 8_192_000, seed))
        );
        assert_eq!(cell.timeline().unwrap().anchor, 1_000);
        // Completing it switches readers to the new timeline.
        cell.finish(paused);
        assert_eq!(cell.zero_timestamp(5_000_000), Ok((0.0, 5_000_000, paused)));
    }

    #[test]
    fn a_reader_whose_slot_was_reused_retries_and_gets_the_newest() {
        let r = ratio(APPLE_SILICON, 48_000.0);
        let cell = TimelineCell::new();
        cell.publish(1_000, r);
        let mut newest = 0;
        let mut calls = 0;
        // During the first attempt, four more publications reuse its slot.
        let result = cell.zero_timestamp_with_hook(9_000_000, || {
            calls += 1;
            if calls == 1 {
                for anchor in [2_000, 3_000, 4_000, 9_000_000] {
                    newest = cell.publish(anchor, r);
                }
            }
        });
        assert_eq!(calls, 2);
        assert_eq!(result, Ok((0.0, 9_000_000, newest)));
    }

    #[test]
    fn a_slot_reused_by_a_paused_publish_fails_the_attempt() {
        let r = ratio(APPLE_SILICON, 48_000.0);
        let cell = TimelineCell::new();
        cell.publish(1_000, r);
        let mut calls = 0;
        let mut newest = 0;
        // Three complete publications, then a fourth paused in the same slot.
        let result = cell.zero_timestamp_with_hook(9_000_000, || {
            calls += 1;
            if calls == 1 {
                for anchor in [2_000, 3_000, 4_000] {
                    newest = cell.publish(anchor, r);
                }
                cell.publish_paused(5_000, r);
            }
        });
        assert_eq!(calls, 2);
        assert_eq!(result.unwrap().2, newest);
    }

    #[test]
    fn four_failed_attempts_give_the_unspecified_error() {
        let r = ratio(APPLE_SILICON, 48_000.0);
        let cell = TimelineCell::new();
        cell.publish(1_000, r);
        let mut calls = 0;
        // Every attempt sees its slot reused.
        let result = cell.zero_timestamp_with_hook(9_000_000, || {
            calls += 1;
            for anchor in 0..4 {
                cell.publish(anchor, r);
            }
        });
        assert_eq!(calls, ATTEMPTS);
        assert_eq!(result, Err(kAudioHardwareUnspecifiedError));
        // The next call reads the newest timeline.
        assert!(cell.zero_timestamp(9_000_000).is_ok());
    }

    #[test]
    fn now_before_the_anchor_and_at_the_end_of_time_do_not_panic() {
        for r in [
            ratio(INTEL, 48_000.0),
            ratio(APPLE_SILICON, 44_100.0),
            PeriodRatio::from_terms(1, u64::MAX).unwrap(),
            PeriodRatio::from_terms(u64::MAX, 1).unwrap(),
            PeriodRatio::from_terms(u64::MAX, u64::MAX).unwrap(),
        ] {
            for anchor in [0, 1_000, u64::MAX - 1, u64::MAX] {
                let cell = cell(anchor, r);
                let seed = cell.timeline().unwrap().seed;
                if anchor > 0 {
                    assert_eq!(cell.zero_timestamp(anchor - 1), Ok((0.0, anchor, seed)));
                    assert_eq!(cell.zero_timestamp(0), Ok((0.0, anchor, seed)));
                }
                let (sample, host, _) = cell.zero_timestamp(u64::MAX).unwrap();
                assert!(sample >= 0.0 && sample.is_finite());
                assert!(host >= anchor);
            }
        }
        // The extreme ratio at the end of time: many periods, the host time
        // still at or before now.
        let cell = cell(0, PeriodRatio::from_terms(1, u64::MAX).unwrap());
        let (sample, host, _) = cell.zero_timestamp(u64::MAX).unwrap();
        assert!(sample > 1e38);
        assert_eq!(host, u64::MAX);
    }

    #[test]
    fn concurrent_publishers_and_readers_only_see_published_timelines() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicU64};

        /// Reads each reader makes while the publisher runs, at least.
        const MIN_READS: u64 = 10_000;

        // Each publication's anchor encodes its ratio, so a torn read shows.
        let ratios: Vec<PeriodRatio> = (1..=8)
            .map(|k| PeriodRatio::from_terms(1_000 * k, k).unwrap())
            .collect();
        let cell = Arc::new(TimelineCell::new());
        cell.publish(1, ratios[0]);
        let done = Arc::new(AtomicBool::new(false));
        let reads: Arc<[AtomicU64; 2]> = Arc::new([AtomicU64::new(0), AtomicU64::new(0)]);
        let readers: Vec<_> = (0..2)
            .map(|index| {
                let cell = Arc::clone(&cell);
                let done = Arc::clone(&done);
                let reads = Arc::clone(&reads);
                let ratios = ratios.clone();
                std::thread::spawn(move || {
                    let mut last_seed = 0;
                    while !done.load(Ordering::Relaxed) {
                        if let Some(t) = cell.timeline() {
                            let k = t.anchor as usize;
                            assert_eq!(t.ratio, ratios[k - 1]);
                            assert!(t.seed >= last_seed);
                            last_seed = t.seed;
                            reads[index].fetch_add(1, Ordering::Relaxed);
                        }
                    }
                })
            })
            .collect();
        // Publish at least 200 000 times, and until every reader has read
        // often enough meanwhile (however the threads were scheduled).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let mut i = 0usize;
        while i < 200_000
            || reads
                .iter()
                .any(|count| count.load(Ordering::Relaxed) < MIN_READS)
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the readers did not get {MIN_READS} reads in"
            );
            let k = i % ratios.len();
            cell.publish(k as u64 + 1, ratios[k]);
            i += 1;
        }
        done.store(true, Ordering::Relaxed);
        for reader in readers {
            reader.join().unwrap();
        }
    }
}
