//! Whether the virtual device the `[mic]` table names is present.
//!
//! On macOS and Windows the user installs the virtual cable, so the app
//! looks it up: [`PresenceTracker`] (pure) decides when the next lookup is
//! due and turns the answers into a [`Presence`], and [`PresenceWorker`] is
//! the one long-lived thread that runs the lookups (the engine's
//! `find_mic_sink`, which opens no stream) off the event loop and delivers
//! them as loop events. On Linux the app creates its own device, so the
//! tracker never asks and the device always counts as present.

use std::fmt::{self, Display};
use std::io;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::config::DeviceTarget;
use crate::config_edit::ConfigEdit;
use crate::lang::Lang;
use crate::text::Text;

/// How long after a lookup ends the next one is due.
pub const PRESENCE_INTERVAL: Duration = Duration::from_secs(2);

/// The interval while [`PresenceTracker::set_fast`] holds (an install
/// waiting for its device).
pub const PRESENCE_FAST_INTERVAL: Duration = Duration::from_secs(1);

/// How long a lookup may stay in flight before the presence counts as
/// unknown: a lookup blocked on a sound server that stopped answering never
/// keeps an old answer.
pub const PRESENCE_STALE: Duration = Duration::from_secs(5);

/// Whether the virtual device is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    /// A device matches the configured pattern.
    Present,
    /// No output device matches the configured pattern.
    Absent,
    /// Not known yet, the lookup failed, or it hangs.
    Unknown,
}

/// A lookup to run: the device `target` names, for the tracker's
/// `generation` (its target when it asked).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenceRequest {
    pub id: u64,
    pub generation: u64,
    pub target: DeviceTarget,
}

/// A lookup's answer: the matching device's name, `None` when nothing
/// matches, or the lookup's error as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenceResult {
    pub id: u64,
    pub generation: u64,
    pub result: Result<Option<String>, String>,
}

/// The lookup in flight.
#[derive(Debug, Clone, Copy)]
struct InFlight {
    id: u64,
    since: Instant,
}

/// When the virtual device is looked up, and what the answers mean. Pure.
///
/// A lookup is due [`PRESENCE_INTERVAL`] after the last one ended
/// ([`PRESENCE_FAST_INTERVAL`] while [`set_fast`](Self::set_fast) holds),
/// at once after a new target. At most one is ever in flight. An answer for
/// an older target (generation) is dropped, and a lookup in flight for
/// longer than [`PRESENCE_STALE`] turns the presence to
/// [`Presence::Unknown`] until an answer comes.
#[derive(Debug)]
pub struct PresenceTracker {
    /// Whether the platform looks the device up at all.
    applies: bool,
    /// The device looked up; `None` before the first target.
    target: Option<DeviceTarget>,
    /// Bumped by every new target.
    generation: u64,
    state: Presence,
    fast: bool,
    in_flight: Option<InFlight>,
    /// The id the next request gets.
    next_id: u64,
    /// When the last lookup ended; `None` makes the next one due at once.
    last_done: Option<Instant>,
}

impl PresenceTracker {
    /// A tracker that looks the device up if `applies`; otherwise the
    /// device is always [`Presence::Present`] and nothing is ever asked.
    pub fn new(applies: bool) -> PresenceTracker {
        PresenceTracker {
            applies,
            target: None,
            generation: 0,
            state: Presence::Unknown,
            fast: false,
            in_flight: None,
            next_id: 0,
            last_done: None,
        }
    }

    /// The current presence.
    pub fn state(&self) -> Presence {
        if self.applies {
            self.state
        } else {
            Presence::Present
        }
    }

    /// Looks up `target` from now on: the presence is unknown until its
    /// first answer, which is due at once (once nothing is in flight), and
    /// an answer about the old target is dropped. The target it already has
    /// changes nothing.
    pub fn set_target(&mut self, target: DeviceTarget) {
        if self.target.as_ref() == Some(&target) {
            return;
        }
        self.target = Some(target);
        self.generation += 1;
        self.state = Presence::Unknown;
        self.last_done = None;
    }

    /// Starts a fresh epoch for the same target (the driver install, once
    /// the audio server was replaced): a new generation, so an answer in
    /// flight is dropped, the presence unknown until the next answer, and a
    /// lookup due at once (once nothing is in flight).
    pub fn fresh_epoch(&mut self) {
        self.generation += 1;
        self.state = Presence::Unknown;
        self.last_done = None;
    }

    /// Looks the device up every [`PRESENCE_FAST_INTERVAL`] while `fast`
    /// holds, every [`PRESENCE_INTERVAL`] otherwise.
    pub fn set_fast(&mut self, fast: bool) {
        self.fast = fast;
    }

    fn interval(&self) -> Duration {
        if self.fast {
            PRESENCE_FAST_INTERVAL
        } else {
            PRESENCE_INTERVAL
        }
    }

    /// When the tracker next needs the loop: the next lookup, or, while one
    /// is in flight, the moment it turns stale (its answer wakes the loop
    /// sooner). `None` when nothing is due: the tracker does not apply, has
    /// no target, or a stale lookup is still in flight.
    pub fn next_due(&self, now: Instant) -> Option<Instant> {
        if !self.applies || self.target.is_none() {
            return None;
        }
        match self.in_flight {
            Some(flight) => {
                (self.state != Presence::Unknown).then_some(flight.since + PRESENCE_STALE)
            }
            None => Some(self.last_done.map_or(now, |done| done + self.interval())),
        }
    }

    /// The lookup to request now, if one is due; it is then in flight. A
    /// lookup in flight past [`PRESENCE_STALE`] makes the presence unknown.
    pub fn poll(&mut self, now: Instant) -> Option<PresenceRequest> {
        if !self.applies {
            return None;
        }
        if let Some(flight) = self.in_flight {
            if now >= flight.since + PRESENCE_STALE {
                self.state = Presence::Unknown;
            }
            return None;
        }
        let target = self.target.clone()?;
        if self.next_due(now)? > now {
            return None;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.in_flight = Some(InFlight { id, since: now });
        Some(PresenceRequest {
            id,
            generation: self.generation,
            target,
        })
    }

    /// The lookup `id` for `generation` ended at `now` with `result`.
    /// Returns whether the answer was taken: one for the current target
    /// gives [`Presence::Present`] for a device, [`Presence::Absent`] for
    /// none and [`Presence::Unknown`] for an error. An answer for an older
    /// target is dropped (the next lookup is then due at once), and one for
    /// an id not in flight changes nothing.
    pub fn finished(
        &mut self,
        id: u64,
        generation: u64,
        result: &Result<Option<String>, String>,
        now: Instant,
    ) -> bool {
        if self.in_flight.is_none_or(|flight| flight.id != id) {
            return false;
        }
        self.in_flight = None;
        if generation != self.generation {
            self.last_done = None;
            return false;
        }
        self.last_done = Some(now);
        self.state = match result {
            Ok(Some(_)) => Presence::Present,
            Ok(None) => Presence::Absent,
            Err(_) => Presence::Unknown,
        };
        true
    }
}

/// Why "Mic to call" cannot be turned on: the virtual device is absent.
/// The window shows it rendered in its language ([`MicRefusal::text`]);
/// logs and the tray's warning use its `Display`, the English text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MicRefusal;

impl MicRefusal {
    /// The refusal as a UI text.
    pub fn text(self) -> Text {
        Text::MicOnRefusal
    }
}

impl fmt::Display for MicRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text().render(Lang::En))
    }
}

impl std::error::Error for MicRefusal {}

/// Whether the "Mic to call" toggle may flip from `enabled` now, and if
/// not, why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MicToggle {
    pub allowed: bool,
    pub refusal: Option<MicRefusal>,
}

/// The "Mic to call" rule. Turning the mic off is always allowed; turning
/// it on is refused only while the device is known to be absent (an
/// unknown presence, such as a lookup that failed or hangs, allows it).
pub fn mic_toggle(enabled: bool, presence: Presence) -> MicToggle {
    let refused = !enabled && presence == Presence::Absent;
    MicToggle {
        allowed: !refused,
        refusal: refused.then_some(MicRefusal),
    }
}

/// Why the window's edit `edit` is refused under the "Mic to call" rule:
/// turning the mic on while the device is `Absent`. Every other edit
/// (turning it off included) passes.
pub fn refuse_edit(edit: &ConfigEdit, presence: Presence) -> Option<MicRefusal> {
    match edit {
        ConfigEdit::SetMicEnabled(true) => mic_toggle(false, presence).refusal,
        _ => None,
    }
}

/// The one long-lived thread that runs the presence lookups off the event
/// loop, in request order.
///
/// Dropping it closes the request channel: the thread ends after the lookup
/// it runs, if any. It is never joined, since a lookup can block on a sound
/// server that stopped answering.
pub struct PresenceWorker {
    requests: mpsc::Sender<PresenceRequest>,
}

impl PresenceWorker {
    /// Starts the thread: each request runs `query` on its target's
    /// pattern, preference and exact device UID ([`DeviceTarget::uid`]; in
    /// the app, the engine's `find_mic_sink`) and hands the answer to
    /// `deliver` (in the app, a loop event).
    pub fn spawn<E: Display>(
        query: impl Fn(&str, Option<&str>, Option<&str>) -> Result<Option<String>, E> + Send + 'static,
        deliver: impl Fn(PresenceResult) + Send + 'static,
    ) -> io::Result<PresenceWorker> {
        let (requests, received) = mpsc::channel::<PresenceRequest>();
        thread::Builder::new()
            .name("presence".to_string())
            .spawn(move || {
                for request in received {
                    let target = &request.target;
                    let result = query(&target.pattern, target.prefer.as_deref(), target.uid())
                        .map_err(|err| err.to_string());
                    deliver(PresenceResult {
                        id: request.id,
                        generation: request.generation,
                        result,
                    });
                }
            })?;
        Ok(PresenceWorker { requests })
    }

    /// Queues `request`. False if the thread is gone (a lookup panicked).
    pub fn request(&self, request: PresenceRequest) -> bool {
        self.requests.send(request).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(pattern: &str) -> DeviceTarget {
        DeviceTarget {
            pattern: pattern.to_string(),
            prefer: None,
            explicit: false,
        }
    }

    /// Answers the lookup in flight at `now` with `result`.
    fn answer(
        tracker: &mut PresenceTracker,
        request: &PresenceRequest,
        result: Result<Option<String>, String>,
        now: Instant,
    ) -> bool {
        tracker.finished(request.id, request.generation, &result, now)
    }

    #[test]
    fn the_mic_toggle_refuses_only_turning_on_while_absent() {
        for (enabled, presence, allowed) in [
            (false, Presence::Present, true),
            (false, Presence::Unknown, true),
            (false, Presence::Absent, false),
            (true, Presence::Present, true),
            (true, Presence::Unknown, true),
            (true, Presence::Absent, true),
        ] {
            let toggle = mic_toggle(enabled, presence);
            assert_eq!(toggle.allowed, allowed, "{enabled} {presence:?}");
            assert_eq!(
                toggle.refusal,
                (!allowed).then_some(MicRefusal),
                "{enabled} {presence:?}"
            );
        }
        assert_eq!(
            MicRefusal.to_string(),
            "No virtual mic device: install it first"
        );
        assert_eq!(
            MicRefusal.text().render(Lang::En),
            "No virtual mic device: install it first"
        );
        assert_eq!(
            MicRefusal.text().render(Lang::Ru),
            "Нет виртуального микрофона: сначала установите его"
        );
    }

    #[test]
    fn only_turning_the_mic_on_while_absent_is_refused_as_an_edit() {
        for presence in [Presence::Present, Presence::Absent, Presence::Unknown] {
            let refused = (presence == Presence::Absent).then_some(MicRefusal);
            assert_eq!(
                refuse_edit(&ConfigEdit::SetMicEnabled(true), presence),
                refused
            );
            assert_eq!(
                refuse_edit(&ConfigEdit::SetMicEnabled(false), presence),
                None
            );
            assert_eq!(refuse_edit(&ConfigEdit::SetMasterGain(0.5), presence), None);
        }
    }

    #[test]
    fn answers_map_to_the_three_states() {
        let now = Instant::now();
        let mut tracker = PresenceTracker::new(true);
        assert_eq!(tracker.state(), Presence::Unknown);
        tracker.set_target(target("CABLE"));
        assert_eq!(tracker.state(), Presence::Unknown);

        let mut at = now;
        for (result, state) in [
            (Ok(Some("CABLE Input".to_string())), Presence::Present),
            (Ok(None), Presence::Absent),
            (Err("server gone".to_string()), Presence::Unknown),
            (Ok(Some("CABLE Input".to_string())), Presence::Present),
        ] {
            let request = tracker.poll(at).unwrap();
            assert_eq!(request.target, target("CABLE"));
            assert!(answer(&mut tracker, &request, result, at));
            assert_eq!(tracker.state(), state);
            at += PRESENCE_INTERVAL;
        }
    }

    #[test]
    fn where_it_does_not_apply_the_device_is_present_and_never_asked() {
        let now = Instant::now();
        let mut tracker = PresenceTracker::new(false);
        assert_eq!(tracker.state(), Presence::Present);
        tracker.set_target(target("CABLE"));
        tracker.set_fast(true);
        for step in 0..10 {
            let at = now + PRESENCE_INTERVAL * step;
            assert_eq!(tracker.poll(at), None);
            assert_eq!(tracker.next_due(at), None);
            assert_eq!(tracker.state(), Presence::Present);
        }
        assert!(!tracker.finished(0, 1, &Ok(None), now));
        assert_eq!(tracker.state(), Presence::Present);
    }

    #[test]
    fn nothing_is_asked_before_a_target() {
        let now = Instant::now();
        let mut tracker = PresenceTracker::new(true);
        assert_eq!(tracker.next_due(now), None);
        assert_eq!(tracker.poll(now), None);
    }

    #[test]
    fn an_answer_for_the_old_target_is_dropped() {
        let now = Instant::now();
        let mut tracker = PresenceTracker::new(true);
        tracker.set_target(target("CABLE"));
        let first = tracker.poll(now).unwrap();
        assert!(answer(&mut tracker, &first, Ok(None), now));
        assert_eq!(tracker.state(), Presence::Absent);

        let later = now + PRESENCE_INTERVAL;
        let old = tracker.poll(later).unwrap();
        tracker.set_target(target("BlackHole"));
        assert_eq!(tracker.state(), Presence::Unknown);
        // The old lookup is still in flight: nothing new until it ends.
        assert_eq!(tracker.poll(later), None);
        assert!(!answer(&mut tracker, &old, Ok(Some("x".into())), later));
        assert_eq!(tracker.state(), Presence::Unknown);
        // The new target's lookup is due at once.
        assert_eq!(tracker.next_due(later), Some(later));
        let new = tracker.poll(later).unwrap();
        assert_eq!(new.target, target("BlackHole"));
        assert!(new.generation > old.generation);
        assert!(answer(
            &mut tracker,
            &new,
            Ok(Some("BlackHole 2ch".into())),
            later
        ));
        assert_eq!(tracker.state(), Presence::Present);
    }

    #[test]
    fn a_fresh_epoch_drops_a_late_answer() {
        let now = Instant::now();
        let mut tracker = PresenceTracker::new(true);
        tracker.set_target(target("Sound-Babound Mic"));
        let first = tracker.poll(now).unwrap();
        assert!(answer(&mut tracker, &first, Ok(None), now));
        assert_eq!(tracker.state(), Presence::Absent);

        let later = now + PRESENCE_INTERVAL;
        let old = tracker.poll(later).unwrap();
        tracker.fresh_epoch();
        assert_eq!(tracker.state(), Presence::Unknown);
        // The old lookup is still in flight: nothing new until it ends.
        assert_eq!(tracker.poll(later), None);
        assert!(!answer(&mut tracker, &old, Ok(Some("x".into())), later));
        assert_eq!(tracker.state(), Presence::Unknown);
        // The fresh lookup, for the same target, is due at once.
        assert_eq!(tracker.next_due(later), Some(later));
        let fresh = tracker.poll(later).unwrap();
        assert_eq!(fresh.target, target("Sound-Babound Mic"));
        assert!(fresh.generation > old.generation);
        assert!(answer(&mut tracker, &fresh, Ok(Some("x".into())), later));
        assert_eq!(tracker.state(), Presence::Present);

        // With nothing in flight, the next lookup is due at once too.
        tracker.fresh_epoch();
        assert_eq!(tracker.state(), Presence::Unknown);
        assert_eq!(tracker.next_due(later), Some(later));
    }

    #[test]
    fn the_same_target_again_changes_nothing() {
        let now = Instant::now();
        let mut tracker = PresenceTracker::new(true);
        tracker.set_target(target("CABLE"));
        let request = tracker.poll(now).unwrap();
        tracker.set_target(target("CABLE"));
        assert!(answer(&mut tracker, &request, Ok(None), now));
        tracker.set_target(target("CABLE"));
        assert_eq!(tracker.state(), Presence::Absent);
        assert_eq!(tracker.next_due(now), Some(now + PRESENCE_INTERVAL));
        // Only the explicit flag differs: a new target.
        tracker.set_target(DeviceTarget {
            explicit: true,
            ..target("CABLE")
        });
        assert_eq!(tracker.state(), Presence::Unknown);
    }

    #[test]
    fn an_answer_for_an_id_not_in_flight_changes_nothing() {
        let now = Instant::now();
        let mut tracker = PresenceTracker::new(true);
        tracker.set_target(target("CABLE"));
        let request = tracker.poll(now).unwrap();
        assert!(!tracker.finished(request.id + 1, request.generation, &Ok(None), now));
        assert_eq!(tracker.state(), Presence::Unknown);
        assert!(answer(&mut tracker, &request, Ok(None), now));
        // Answered twice: the second changes nothing.
        assert!(!answer(&mut tracker, &request, Ok(Some("x".into())), now));
        assert_eq!(tracker.state(), Presence::Absent);
    }

    #[test]
    fn at_most_one_lookup_is_in_flight_and_the_interval_follows_the_last() {
        let now = Instant::now();
        let mut tracker = PresenceTracker::new(true);
        tracker.set_target(target("CABLE"));
        assert_eq!(tracker.next_due(now), Some(now));
        let first = tracker.poll(now).unwrap();
        assert_eq!(tracker.poll(now + PRESENCE_INTERVAL), None);
        let done = now + Duration::from_millis(300);
        assert!(answer(&mut tracker, &first, Ok(None), done));
        assert_eq!(tracker.next_due(done), Some(done + PRESENCE_INTERVAL));
        assert_eq!(tracker.poll(done + PRESENCE_INTERVAL / 2), None);
        let second = tracker.poll(done + PRESENCE_INTERVAL).unwrap();
        assert!(second.id > first.id);

        // Fast while an install waits for its device.
        tracker.set_fast(true);
        let done = done + PRESENCE_INTERVAL;
        assert!(answer(&mut tracker, &second, Ok(None), done));
        assert_eq!(tracker.next_due(done), Some(done + PRESENCE_FAST_INTERVAL));
        tracker.set_fast(false);
        assert_eq!(tracker.next_due(done), Some(done + PRESENCE_INTERVAL));
    }

    #[test]
    fn a_hung_lookup_turns_the_presence_unknown() {
        let now = Instant::now();
        let mut tracker = PresenceTracker::new(true);
        tracker.set_target(target("CABLE"));
        let first = tracker.poll(now).unwrap();
        assert!(answer(&mut tracker, &first, Ok(None), now));
        assert_eq!(tracker.state(), Presence::Absent);

        let asked = now + PRESENCE_INTERVAL;
        let hung = tracker.poll(asked).unwrap();
        // While in flight, the loop wakes when it turns stale.
        assert_eq!(tracker.next_due(asked), Some(asked + PRESENCE_STALE));
        assert_eq!(tracker.poll(asked + PRESENCE_STALE / 2), None);
        assert_eq!(tracker.state(), Presence::Absent);
        assert_eq!(tracker.poll(asked + PRESENCE_STALE), None);
        assert_eq!(tracker.state(), Presence::Unknown);
        // Stale and still in flight: no deadline, its answer wakes the loop.
        assert_eq!(tracker.next_due(asked + PRESENCE_STALE), None);
        assert_eq!(tracker.poll(asked + PRESENCE_STALE * 4), None);

        // Its late answer still counts, and the lookups go on.
        let late = asked + PRESENCE_STALE * 4;
        assert!(answer(&mut tracker, &hung, Ok(Some("CABLE".into())), late));
        assert_eq!(tracker.state(), Presence::Present);
        assert_eq!(tracker.next_due(late), Some(late + PRESENCE_INTERVAL));
    }

    #[test]
    fn the_worker_answers_in_order_with_the_target() {
        let (results, delivered) = mpsc::channel();
        let worker = PresenceWorker::spawn(
            |pattern: &str, prefer: Option<&str>, uid: Option<&str>| match pattern {
                "missing" => Ok(None),
                "broken" => Err("no host"),
                _ => Ok(Some(format!(
                    "{pattern} {} {}",
                    prefer.unwrap_or("-"),
                    uid.unwrap_or("-")
                ))),
            },
            move |result| results.send(result).unwrap(),
        )
        .unwrap();
        // The implicit target is looked up by the platform's UID, if any; a
        // pattern the file sets by name only.
        let implicit = format!(
            "Sound-Babound Mic - {}",
            crate::platform::default_virtual_device_uid().unwrap_or("-")
        );
        let requests = [
            (
                "CABLE",
                Some("2ch"),
                true,
                Ok(Some("CABLE 2ch -".to_string())),
            ),
            ("Sound-Babound Mic", None, false, Ok(Some(implicit))),
            ("missing", None, true, Ok(None)),
            ("broken", None, true, Err("no host".to_string())),
        ];
        for (id, (pattern, prefer, explicit, _)) in requests.iter().enumerate() {
            assert!(worker.request(PresenceRequest {
                id: id as u64,
                generation: 7,
                target: DeviceTarget {
                    pattern: pattern.to_string(),
                    prefer: prefer.map(str::to_owned),
                    explicit: *explicit,
                },
            }));
        }
        for (id, (_, _, _, expected)) in requests.into_iter().enumerate() {
            let result = delivered.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(
                result,
                PresenceResult {
                    id: id as u64,
                    generation: 7,
                    result: expected,
                }
            );
        }
    }
}
