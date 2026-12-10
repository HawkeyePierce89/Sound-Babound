//! The macOS driver install's state, pure: no threads, the clock passed in.
//!
//! [`DriverFlow`] is the sibling of the VB-CABLE
//! [`InstallFlow`](super::flow::InstallFlow). It turns the install button,
//! the runner's [`DriverEvent`]s, the device's [`Presence`] and the
//! committed config into the [`InstallState`] the missing-device block shows,
//! and into [`Effect`]s for the shell.
//!
//! Unlike the VB-CABLE setup's exit code, the privileged transaction's
//! result is authoritative about the commit: a result before the commit
//! (busy, cancelled, denied, unknown, not committed, no privileges, nothing
//! in place, failed) stays that failure whatever the presence says, and only
//! a committed driver can become [`InstallState::Installed`].
//!
//! A commit arms the post-install note at once (at most once per attempt,
//! while the attempt is tracked), then two things are confirmed in order,
//! within one [`DEVICE_WAIT`] window from the processing of the committed
//! result:
//!
//! 1. the audio server's replacement ([`DriverStep::ServerReplaced`], from
//!    the runner), which starts a fresh presence epoch
//!    ([`Effect::FreshPresence`]): every presence answer from before it is
//!    dropped by the presence tracker, and the flow ignores presence until
//!    then;
//! 2. the device: a [`Presence::Present`] processed strictly before the
//!    window's end gives [`InstallState::Installed`], with
//!    [`Effect::EnableMic`] if the intent still holds and the mic is off.
//!
//! A step not confirmed in time (or a restart that failed, or a server pid
//! that was not known) gives [`InstallState::DriverNotConfirmed`]: the files
//! were copied, and a restart of the Mac is advised. A device that shows up
//! after that is not credited to the attempt. Like the VB-CABLE flow, a
//! presence or a replacement processed at or after the window's end expires
//! the window first, whether or not [`tick`](DriverFlow::tick) ran.
//!
//! The intent and the tracking follow the VB-CABLE rules, through
//! [`IntentTracker`]: a target change or the mic turned off withdraws the
//! intent, and a target change stops tracking the attempt's result, which
//! then goes to the plain offer.

use std::time::Instant;

use super::driver::{TxStep, UnknownCause};
use super::fail::FailReason;
use super::flow::{DEVICE_WAIT, Effect, InstallState, InstallView, OfferNote, Unconfirmed};
use super::intent::IntentTracker;
use crate::config::DeviceTarget;
use crate::config_edit::EditFailure;
use crate::presence::Presence;

/// Whether the transaction's restart request of the audio server went out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartRequest {
    /// A restart command succeeded.
    Requested,
    /// Both restart commands failed.
    BothFailed,
}

/// Whether the transaction removed its staging after the commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cleanup {
    Done,
    /// Staging was left behind (root-private, outside the HAL's discovery);
    /// the next authorized attempt removes it. The flow treats it exactly
    /// like [`Cleanup::Done`].
    LeftOver,
}

/// A step of a driver install attempt, from its runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriverStep {
    /// Another install holds the machine-wide guard.
    Busy,
    /// The attempt failed before the authorization (the payload no longer
    /// matches, the wrapper could not start, …), with the reason.
    Failed(FailReason),
    /// The user cancelled the authorization prompt.
    Cancelled,
    /// The authorization was denied.
    Denied,
    /// The result is missing or unparsable: whether the files were copied
    /// is unknown, for this cause.
    Unknown(UnknownCause),
    /// The transaction stopped before the commit at this step.
    NotCommitted(TxStep),
    /// The transaction did not run with administrator rights.
    NoPrivileges,
    /// A reinstall's rollback failed: no driver is in place.
    NothingInPlace,
    /// The driver was committed into the HAL folder. `pid` is the audio
    /// server's pid sampled before the restart request, if exactly one ran.
    Committed {
        pid: Option<u32>,
        restart: RestartRequest,
        cleanup: Cleanup,
    },
    /// The old audio server is gone and another one runs.
    ServerReplaced,
    /// The runner is done; always its last step.
    Finished,
}

/// A step of the driver install attempt `attempt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverEvent {
    pub attempt: u64,
    pub step: DriverStep,
}

/// The driver install flow. One per process, owned by the shell beside the
/// VB-CABLE flow, so hiding the window cancels nothing.
#[derive(Debug)]
pub struct DriverFlow {
    state: InstallState,
    /// The last attempt started (0: none).
    attempt: u64,
    /// Whether the last attempt's runner has not sent
    /// [`DriverStep::Finished`] yet.
    runner_running: bool,
    /// The intent, the tracking and the note-once logic.
    intent: IntentTracker,
}

impl Default for DriverFlow {
    fn default() -> Self {
        DriverFlow::new()
    }
}

impl DriverFlow {
    pub fn new() -> DriverFlow {
        DriverFlow {
            state: InstallState::Offer {
                note: OfferNote::None,
            },
            attempt: 0,
            runner_running: false,
            intent: IntentTracker::new(),
        }
    }

    #[cfg(test)]
    pub fn state(&self) -> &InstallState {
        &self.state
    }

    /// The state and whether an attempt runs, for the window.
    pub fn view(&self) -> InstallView {
        InstallView {
            state: self.state.clone(),
            running: self.attempt_running(),
        }
    }

    /// Why turning the mic on after the install failed, if it did.
    pub fn enable_error(&self) -> Option<&EditFailure> {
        match &self.state {
            InstallState::Installed {
                enable: Some(Err(error)),
            } => Some(error),
            _ => None,
        }
    }

    /// Whether an attempt runs: its runner has not finished, or the flow
    /// confirms the restart or detects the device. The install button is
    /// disabled meanwhile.
    pub fn attempt_running(&self) -> bool {
        self.runner_running
            || matches!(
                self.state,
                InstallState::ConfirmingRestart { .. } | InstallState::DetectingDriver { .. }
            )
    }

    /// The install button. Refused (`None`, nothing changes) unless the
    /// target is the platform's own device (not `explicit`), the device is
    /// [`Presence::Absent`], the bundled driver is available and no attempt
    /// runs. Records the intent to turn the mic on for `target` once the
    /// device is there.
    pub fn start(
        &mut self,
        target: DeviceTarget,
        mic_enabled: bool,
        presence: Presence,
        payload_available: bool,
    ) -> Option<Effect> {
        if target.explicit
            || presence != Presence::Absent
            || !payload_available
            || self.attempt_running()
        {
            return None;
        }
        self.attempt += 1;
        self.runner_running = true;
        self.state = InstallState::Authorizing;
        self.intent.started(self.attempt, target, mic_enabled);
        Some(Effect::Run(self.attempt))
    }

    /// A runner's step at `now`. Steps of an older attempt are ignored. A
    /// window that is over by `now` expires first.
    pub fn event(&mut self, event: DriverEvent, now: Instant) -> Vec<Effect> {
        if event.attempt != self.attempt {
            return Vec::new();
        }
        self.tick(now);
        let note = match event.step {
            DriverStep::Finished => {
                self.runner_running = false;
                if self.state == InstallState::Authorizing {
                    self.offer(OfferNote::Unknown(UnknownCause::RunnerEnded));
                }
                return Vec::new();
            }
            DriverStep::ServerReplaced => {
                if let InstallState::ConfirmingRestart { until } = self.state {
                    self.state = InstallState::DetectingDriver { until };
                    return vec![Effect::FreshPresence];
                }
                return Vec::new();
            }
            DriverStep::Committed { pid, restart, .. } => return self.committed(pid, restart, now),
            // The target moved away: the result is another target's.
            _ if self.untracked() => OfferNote::None,
            DriverStep::Busy => OfferNote::AlreadyRunning,
            DriverStep::Failed(reason) => OfferNote::Failed(reason),
            DriverStep::Cancelled => OfferNote::None,
            DriverStep::Denied => OfferNote::Denied,
            DriverStep::Unknown(diagnostic) => OfferNote::Unknown(diagnostic),
            DriverStep::NotCommitted(step) => OfferNote::NotCommitted(step),
            DriverStep::NoPrivileges => OfferNote::NoPrivileges,
            DriverStep::NothingInPlace => OfferNote::NothingInPlace,
        };
        self.offer(note);
        Vec::new()
    }

    /// The device's presence changed (or is told again) at `now`. Ignored
    /// until the audio server was replaced; a window that is over by `now`
    /// expires first, so only a presence processed strictly before the
    /// window's end is credited to the attempt. An offer (a failure before
    /// the commit included) is never changed by a presence.
    pub fn presence(&mut self, presence: Presence, now: Instant) -> Vec<Effect> {
        self.tick(now);
        match (&self.state, presence) {
            (InstallState::DetectingDriver { .. }, Presence::Present) => self.found(),
            // Not confirmed in time: a device now is not credited.
            (InstallState::DriverNotConfirmed(_), Presence::Present)
            | (InstallState::Installed { .. }, Presence::Absent) => {
                self.offer(OfferNote::None);
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// Ends a window that is over by `now`: an unconfirmed restart gives
    /// [`Unconfirmed::ReplacementUnconfirmed`], an undetected device
    /// [`Unconfirmed::DeviceNotDetected`]. Returns whether the state changed.
    pub fn tick(&mut self, now: Instant) -> bool {
        let unconfirmed = match self.state {
            InstallState::ConfirmingRestart { until } if now >= until => {
                Unconfirmed::ReplacementUnconfirmed
            }
            InstallState::DetectingDriver { until } if now >= until => {
                Unconfirmed::DeviceNotDetected
            }
            _ => return false,
        };
        self.not_confirmed(unconfirmed);
        true
    }

    /// The loop's deadline for [`tick`](Self::tick).
    pub fn next_due(&self) -> Option<Instant> {
        match self.state {
            InstallState::ConfirmingRestart { until } | InstallState::DetectingDriver { until } => {
                Some(until)
            }
            _ => None,
        }
    }

    /// Whether the presence tracker should poll fast: during the whole
    /// window (the lookups are also what makes launchd start the server).
    pub fn fast_presence(&self) -> bool {
        matches!(
            self.state,
            InstallState::ConfirmingRestart { .. } | InstallState::DetectingDriver { .. }
        )
    }

    /// The committed `[mic]` target and `enabled` (after every edit, tray
    /// toggle and reload), with the VB-CABLE flow's withdrawal and tracking
    /// rules: a target change stops tracking the attempt (a window or a
    /// not-confirmed state goes back to the plain offer) and clears a shown
    /// note.
    pub fn config_changed(&mut self, target: DeviceTarget, enabled: bool) {
        let change = self.intent.config_changed(target, enabled);
        let reset = match &self.state {
            InstallState::ConfirmingRestart { .. }
            | InstallState::DetectingDriver { .. }
            | InstallState::DriverNotConfirmed(_) => change.tracking_lost,
            InstallState::Offer { note } if *note != OfferNote::None => {
                change.tracking_lost || change.committed_moved
            }
            _ => false,
        };
        if reset {
            self.state = InstallState::Offer {
                note: OfferNote::None,
            };
        }
    }

    /// The result of the [`Effect::EnableMic`] edit, shown apart from the
    /// install's own result.
    pub fn enable_result(&mut self, result: Result<(), EditFailure>) {
        if let InstallState::Installed { enable } = &mut self.state {
            *enable = Some(result);
        }
    }

    fn untracked(&self) -> bool {
        self.intent.untracked(self.attempt)
    }

    fn offer(&mut self, note: OfferNote) {
        self.state = InstallState::Offer { note };
        self.intent.drop_intent();
    }

    fn not_confirmed(&mut self, unconfirmed: Unconfirmed) {
        self.state = InstallState::DriverNotConfirmed(unconfirmed);
        self.intent.drop_intent();
    }

    /// The driver was committed: arm the note, then confirm the restart
    /// (the cleanup changes nothing).
    fn committed(
        &mut self,
        pid: Option<u32>,
        restart: RestartRequest,
        now: Instant,
    ) -> Vec<Effect> {
        if self.untracked() {
            self.offer(OfferNote::None);
            return Vec::new();
        }
        let effects = if self.intent.arm_note_once(self.attempt) {
            vec![Effect::ArmNote]
        } else {
            Vec::new()
        };
        match (restart, pid) {
            (RestartRequest::BothFailed, _) => self.not_confirmed(Unconfirmed::RestartFailed),
            (RestartRequest::Requested, None) => {
                self.not_confirmed(Unconfirmed::ReplacementUnconfirmed)
            }
            (RestartRequest::Requested, Some(_)) => {
                self.state = InstallState::ConfirmingRestart {
                    until: now + DEVICE_WAIT,
                }
            }
        }
        effects
    }

    /// The installed device is there: turn the mic on if the intent still
    /// holds and it is off.
    fn found(&mut self) -> Vec<Effect> {
        self.state = InstallState::Installed { enable: None };
        if self.intent.take_enable(self.attempt) {
            vec![Effect::EnableMic]
        } else {
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::install::OsError;
    use std::time::Duration;

    use super::*;
    use crate::presence::PresenceTracker;
    use crate::test_support::read_only_config;

    fn mic() -> DeviceTarget {
        DeviceTarget {
            pattern: "Sound-Babound Mic".to_owned(),
            prefer: None,
            explicit: false,
        }
    }

    fn other() -> DeviceTarget {
        DeviceTarget {
            pattern: "BlackHole".to_owned(),
            prefer: None,
            explicit: true,
        }
    }

    fn offer(note: OfferNote) -> InstallState {
        InstallState::Offer { note }
    }

    fn committed(cleanup: Cleanup) -> DriverStep {
        DriverStep::Committed {
            pid: Some(88),
            restart: RestartRequest::Requested,
            cleanup,
        }
    }

    struct Rig {
        flow: DriverFlow,
        now: Instant,
        attempt: u64,
    }

    impl Rig {
        /// A flow told the default target with the mic off, and a started
        /// attempt.
        fn started() -> Rig {
            let mut flow = DriverFlow::new();
            flow.config_changed(mic(), false);
            let Some(Effect::Run(attempt)) = flow.start(mic(), false, Presence::Absent, true)
            else {
                panic!("the install did not start");
            };
            assert_eq!(flow.state(), &InstallState::Authorizing);
            assert!(flow.attempt_running());
            Rig {
                flow,
                now: Instant::now(),
                attempt,
            }
        }

        fn step(&mut self, step: DriverStep) -> Vec<Effect> {
            self.flow.event(
                DriverEvent {
                    attempt: self.attempt,
                    step,
                },
                self.now,
            )
        }

        fn presence(&mut self, presence: Presence) -> Vec<Effect> {
            self.flow.presence(presence, self.now)
        }

        fn until(&self) -> Instant {
            self.now + DEVICE_WAIT
        }

        /// Committed (with `cleanup`) and the server replaced, at the rig's
        /// clock.
        fn detecting(cleanup: Cleanup) -> Rig {
            Rig::detecting_at(cleanup, Instant::now())
        }

        fn detecting_at(cleanup: Cleanup, now: Instant) -> Rig {
            let mut rig = Rig::started();
            rig.now = now;
            assert_eq!(rig.step(committed(cleanup)), [Effect::ArmNote]);
            assert_eq!(
                rig.step(DriverStep::ServerReplaced),
                [Effect::FreshPresence]
            );
            rig
        }
    }

    #[test]
    fn the_happy_path_installs_and_turns_the_mic_on() {
        let mut rig = Rig::started();
        assert!(!rig.flow.fast_presence());
        assert_eq!(rig.flow.next_due(), None);

        assert_eq!(rig.step(committed(Cleanup::Done)), [Effect::ArmNote]);
        let until = rig.until();
        assert_eq!(rig.flow.state(), &InstallState::ConfirmingRestart { until });
        assert!(rig.flow.fast_presence());
        assert!(rig.flow.attempt_running());
        assert_eq!(rig.flow.next_due(), Some(until));

        rig.now += Duration::from_secs(3);
        assert_eq!(
            rig.step(DriverStep::ServerReplaced),
            [Effect::FreshPresence]
        );
        // The same deadline: one window covers both.
        assert_eq!(rig.flow.state(), &InstallState::DetectingDriver { until });
        assert!(rig.flow.fast_presence());
        assert_eq!(rig.flow.next_due(), Some(until));

        assert!(rig.presence(Presence::Unknown).is_empty());
        assert!(rig.presence(Presence::Absent).is_empty());
        assert_eq!(rig.presence(Presence::Present), [Effect::EnableMic]);
        assert_eq!(rig.flow.state(), &InstallState::Installed { enable: None });
        assert!(!rig.flow.fast_presence());
        assert_eq!(rig.flow.next_due(), None);
        // The runner still polls until its own deadline.
        assert!(rig.flow.attempt_running());
        assert!(rig.step(DriverStep::Finished).is_empty());
        assert!(!rig.flow.attempt_running());
        assert_eq!(
            rig.flow.view().state,
            InstallState::Installed { enable: None }
        );

        rig.flow.enable_result(Err(read_only_config()));
        assert_eq!(rig.flow.enable_error(), Some(&read_only_config()));
        // Told again, the presence changes nothing.
        assert!(rig.presence(Presence::Present).is_empty());
        // A device gone after the install shows the offer again.
        assert!(rig.presence(Presence::Absent).is_empty());
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));
    }

    #[test]
    fn a_cleanup_leftover_is_handled_exactly_like_done() {
        let now = Instant::now();
        let mut done = Rig::detecting_at(Cleanup::Done, now);
        let mut left = Rig::detecting_at(Cleanup::LeftOver, now);
        assert_eq!(left.flow.state(), done.flow.state());
        assert_eq!(left.presence(Presence::Present), [Effect::EnableMic]);
        assert_eq!(done.presence(Presence::Present), [Effect::EnableMic]);
        assert_eq!(left.flow.state(), &InstallState::Installed { enable: None });
        assert_eq!(left.flow.view(), done.flow.view());
    }

    #[test]
    fn start_is_refused_unless_everything_holds() {
        let mut flow = DriverFlow::new();
        let explicit = DeviceTarget {
            explicit: true,
            ..mic()
        };
        assert_eq!(flow.start(explicit, false, Presence::Absent, true), None);
        assert_eq!(flow.start(mic(), false, Presence::Present, true), None);
        assert_eq!(flow.start(mic(), false, Presence::Unknown, true), None);
        assert_eq!(flow.start(mic(), false, Presence::Absent, false), None);
        assert_eq!(flow.state(), &offer(OfferNote::None));
        assert!(!flow.attempt_running());
        assert_eq!(
            flow.start(mic(), false, Presence::Absent, true),
            Some(Effect::Run(1))
        );
    }

    #[test]
    fn a_second_click_while_one_runs_does_nothing() {
        let mut rig = Rig::started();
        assert_eq!(rig.flow.start(mic(), false, Presence::Absent, true), None);
        rig.step(committed(Cleanup::Done));
        assert!(rig.step(DriverStep::Finished).is_empty());
        // Still confirming the restart.
        assert_eq!(rig.flow.start(mic(), false, Presence::Absent, true), None);
        rig.step(DriverStep::ServerReplaced);
        assert_eq!(rig.flow.start(mic(), false, Presence::Absent, true), None);
        // Not confirmed: a retry is possible.
        rig.flow.tick(rig.until());
        assert_eq!(
            rig.flow.start(mic(), false, Presence::Absent, true),
            Some(Effect::Run(2))
        );
    }

    #[test]
    fn results_before_the_commit_give_their_notes() {
        let cases = [
            (DriverStep::Busy, OfferNote::AlreadyRunning),
            (
                DriverStep::Failed(FailReason::Extract(OsError::os("gone"))),
                OfferNote::Failed(FailReason::Extract(OsError::os("gone"))),
            ),
            (DriverStep::Cancelled, OfferNote::None),
            (DriverStep::Denied, OfferNote::Denied),
            (
                DriverStep::Unknown(UnknownCause::UnexpectedOutput {
                    excerpt: "exit 1".to_owned(),
                }),
                OfferNote::Unknown(UnknownCause::UnexpectedOutput {
                    excerpt: "exit 1".to_owned(),
                }),
            ),
            (
                DriverStep::NotCommitted(TxStep::Signature),
                OfferNote::NotCommitted(TxStep::Signature),
            ),
            (DriverStep::NoPrivileges, OfferNote::NoPrivileges),
            (DriverStep::NothingInPlace, OfferNote::NothingInPlace),
        ];
        for (step, note) in cases {
            let mut rig = Rig::started();
            // A result arms no note and has no effect.
            assert!(rig.step(step.clone()).is_empty(), "{step:?}");
            assert_eq!(rig.flow.state(), &offer(note), "{step:?}");
            assert!(!rig.flow.fast_presence());
            assert_eq!(rig.flow.next_due(), None);
            assert!(rig.step(DriverStep::Finished).is_empty());
            assert!(!rig.flow.attempt_running());
        }
    }

    #[test]
    fn a_failure_before_the_commit_stays_a_failure_whatever_the_presence() {
        let mut rig = Rig::started();
        // A device seen while authorizing is ignored.
        assert!(rig.presence(Presence::Present).is_empty());
        assert_eq!(rig.flow.state(), &InstallState::Authorizing);
        assert!(rig.step(DriverStep::NotCommitted(TxStep::Copy)).is_empty());
        assert_eq!(
            rig.flow.state(),
            &offer(OfferNote::NotCommitted(TxStep::Copy))
        );
        // Told after the failure, the presence changes nothing either.
        assert!(rig.presence(Presence::Present).is_empty());
        assert!(rig.presence(Presence::Absent).is_empty());
        assert_eq!(
            rig.flow.state(),
            &offer(OfferNote::NotCommitted(TxStep::Copy))
        );
    }

    #[test]
    fn no_privileges_gives_its_note_and_arms_nothing() {
        let mut rig = Rig::started();
        assert!(rig.step(DriverStep::NoPrivileges).is_empty());
        assert_eq!(rig.flow.state(), &offer(OfferNote::NoPrivileges));
        assert!(rig.step(DriverStep::Finished).is_empty());
        assert!(!rig.flow.attempt_running());
    }

    #[test]
    fn a_runner_finished_without_a_result_is_unknown() {
        let mut rig = Rig::started();
        assert!(rig.step(DriverStep::Finished).is_empty());
        assert_eq!(
            rig.flow.state(),
            &offer(OfferNote::Unknown(UnknownCause::RunnerEnded))
        );
        assert!(!rig.flow.attempt_running());
    }

    #[test]
    fn a_failed_restart_is_not_confirmed() {
        let mut rig = Rig::started();
        let step = DriverStep::Committed {
            pid: Some(88),
            restart: RestartRequest::BothFailed,
            cleanup: Cleanup::Done,
        };
        assert_eq!(rig.step(step), [Effect::ArmNote]);
        assert_eq!(
            rig.flow.state(),
            &InstallState::DriverNotConfirmed(Unconfirmed::RestartFailed)
        );
        assert!(!rig.flow.fast_presence());
        assert_eq!(rig.flow.next_due(), None);
        // A replacement now is not waited for.
        assert!(rig.step(DriverStep::ServerReplaced).is_empty());
        assert!(rig.step(DriverStep::Finished).is_empty());
        assert!(!rig.flow.attempt_running());
    }

    #[test]
    fn no_pid_leaves_the_replacement_unconfirmed() {
        let mut rig = Rig::started();
        let step = DriverStep::Committed {
            pid: None,
            restart: RestartRequest::Requested,
            cleanup: Cleanup::LeftOver,
        };
        assert_eq!(rig.step(step), [Effect::ArmNote]);
        assert_eq!(
            rig.flow.state(),
            &InstallState::DriverNotConfirmed(Unconfirmed::ReplacementUnconfirmed)
        );
    }

    #[test]
    fn no_replacement_in_time_is_unconfirmed() {
        let mut rig = Rig::started();
        rig.step(committed(Cleanup::Done));
        let until = rig.until();
        assert!(!rig.flow.tick(until - Duration::from_millis(1)));
        assert!(rig.flow.tick(until));
        assert_eq!(
            rig.flow.state(),
            &InstallState::DriverNotConfirmed(Unconfirmed::ReplacementUnconfirmed)
        );
        assert!(!rig.flow.tick(until));
        assert!(!rig.flow.fast_presence());
    }

    #[test]
    fn a_late_replacement_is_ignored() {
        let mut rig = Rig::started();
        rig.step(committed(Cleanup::Done));
        let until = rig.until();
        // Processed at the deadline without a tick: the window expires first.
        rig.now = until;
        assert!(rig.step(DriverStep::ServerReplaced).is_empty());
        assert_eq!(
            rig.flow.state(),
            &InstallState::DriverNotConfirmed(Unconfirmed::ReplacementUnconfirmed)
        );
    }

    #[test]
    fn presence_is_ignored_until_the_server_was_replaced() {
        let mut rig = Rig::started();
        rig.step(committed(Cleanup::Done));
        // An answer from before the epoch (the old server still answering).
        assert!(rig.presence(Presence::Present).is_empty());
        let until = rig.until();
        assert_eq!(rig.flow.state(), &InstallState::ConfirmingRestart { until });
        // The replacement does not credit the earlier answer.
        assert_eq!(
            rig.step(DriverStep::ServerReplaced),
            [Effect::FreshPresence]
        );
        assert_eq!(rig.flow.state(), &InstallState::DetectingDriver { until });
        assert_eq!(rig.presence(Presence::Present), [Effect::EnableMic]);
    }

    #[test]
    fn an_answer_in_flight_across_the_epoch_is_discarded() {
        let start = Instant::now();
        let mut tracker = PresenceTracker::new(true);
        tracker.set_target(mic());
        let first = tracker.poll(start).unwrap();
        assert!(tracker.finished(first.id, first.generation, &Ok(None), start));

        let mut rig = Rig::started();
        rig.now = start;
        rig.step(committed(Cleanup::Done));
        // A lookup asked of the old server is in flight at the replacement.
        let asked = start + Duration::from_secs(2);
        let old = tracker.poll(asked).unwrap();
        rig.now = asked;
        for effect in rig.step(DriverStep::ServerReplaced) {
            assert_eq!(effect, Effect::FreshPresence);
            tracker.fresh_epoch();
        }
        assert_eq!(tracker.state(), Presence::Unknown);
        // Its answer is dropped, so the flow never hears it.
        assert!(!tracker.finished(old.id, old.generation, &Ok(Some("x".into())), asked));
        assert_eq!(rig.presence(tracker.state()), []);
        assert_eq!(
            rig.flow.state(),
            &InstallState::DetectingDriver {
                until: start + DEVICE_WAIT
            }
        );
        // The fresh lookup is due at once and counts.
        let fresh = tracker.poll(asked).unwrap();
        assert!(tracker.finished(fresh.id, fresh.generation, &Ok(Some("x".into())), asked));
        assert_eq!(rig.presence(tracker.state()), [Effect::EnableMic]);
    }

    #[test]
    fn a_device_at_the_deadline_is_not_credited_whatever_the_order() {
        // Ticked first.
        let mut rig = Rig::detecting(Cleanup::Done);
        let until = rig.until();
        assert!(rig.flow.tick(until));
        assert_eq!(
            rig.flow.state(),
            &InstallState::DriverNotConfirmed(Unconfirmed::DeviceNotDetected)
        );
        rig.now = until;
        assert!(rig.presence(Presence::Present).is_empty());
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));

        // The presence first, at the deadline, without a tick.
        let mut rig = Rig::detecting(Cleanup::Done);
        rig.now = rig.until();
        assert!(rig.presence(Presence::Present).is_empty());
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));

        // Just before the deadline it counts.
        let mut rig = Rig::detecting(Cleanup::Done);
        rig.now = rig.until() - Duration::from_millis(1);
        assert_eq!(rig.presence(Presence::Present), [Effect::EnableMic]);
    }

    #[test]
    fn a_device_after_a_failed_restart_is_not_credited() {
        let mut rig = Rig::started();
        rig.step(DriverStep::Committed {
            pid: Some(88),
            restart: RestartRequest::BothFailed,
            cleanup: Cleanup::Done,
        });
        assert!(rig.presence(Presence::Present).is_empty());
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));
    }

    #[test]
    fn the_note_is_armed_once_per_attempt() {
        let mut rig = Rig::started();
        assert_eq!(rig.step(committed(Cleanup::Done)), [Effect::ArmNote]);
        // A repeated commit of the same attempt arms nothing more.
        assert!(rig.step(committed(Cleanup::Done)).is_empty());
        rig.step(DriverStep::ServerReplaced);
        assert_eq!(rig.presence(Presence::Present), [Effect::EnableMic]);
    }

    #[test]
    fn an_untracked_commit_arms_nothing_and_goes_to_the_plain_offer() {
        let mut rig = Rig::started();
        rig.flow.config_changed(other(), false);
        // Still shown while it runs.
        assert_eq!(rig.flow.state(), &InstallState::Authorizing);
        assert!(rig.step(committed(Cleanup::Done)).is_empty());
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));
        assert!(rig.step(DriverStep::ServerReplaced).is_empty());
        assert!(rig.flow.attempt_running());
        assert!(rig.step(DriverStep::Finished).is_empty());
        assert!(!rig.flow.attempt_running());
    }

    #[test]
    fn an_untracked_failure_goes_to_the_plain_offer() {
        let mut rig = Rig::started();
        rig.flow.config_changed(other(), false);
        // Coming back does not track the attempt again.
        rig.flow.config_changed(mic(), false);
        assert!(rig.step(DriverStep::Denied).is_empty());
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));
    }

    #[test]
    fn a_target_change_ends_the_window() {
        let mut rig = Rig::started();
        rig.step(committed(Cleanup::Done));
        rig.flow.config_changed(other(), false);
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));
        assert!(!rig.flow.fast_presence());
        assert!(rig.step(DriverStep::ServerReplaced).is_empty());

        let mut rig = Rig::detecting(Cleanup::Done);
        rig.flow.config_changed(other(), false);
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));
        assert!(rig.presence(Presence::Present).is_empty());

        let mut rig = Rig::started();
        rig.step(DriverStep::Committed {
            pid: None,
            restart: RestartRequest::Requested,
            cleanup: Cleanup::Done,
        });
        rig.flow.config_changed(other(), false);
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));
    }

    #[test]
    fn a_target_change_clears_a_note() {
        let mut rig = Rig::started();
        rig.step(DriverStep::Denied);
        rig.step(DriverStep::Finished);
        // Unrelated config changes keep it.
        rig.flow.config_changed(mic(), true);
        assert_eq!(rig.flow.state(), &offer(OfferNote::Denied));
        rig.flow.config_changed(other(), true);
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));
    }

    #[test]
    fn turning_the_mic_off_withdraws_the_intent() {
        let mut rig = Rig::detecting(Cleanup::Done);
        rig.flow.config_changed(mic(), true);
        rig.flow.config_changed(mic(), false);
        // Still tracked: installed, but the mic stays off.
        assert!(rig.presence(Presence::Present).is_empty());
        assert_eq!(rig.flow.state(), &InstallState::Installed { enable: None });
    }

    #[test]
    fn no_enable_when_the_mic_is_already_on() {
        let mut rig = Rig::detecting(Cleanup::Done);
        rig.flow.config_changed(mic(), true);
        assert!(rig.presence(Presence::Present).is_empty());
        assert_eq!(rig.flow.state(), &InstallState::Installed { enable: None });
    }

    #[test]
    fn steps_of_an_older_attempt_are_ignored() {
        let mut rig = Rig::started();
        rig.step(DriverStep::Cancelled);
        rig.step(DriverStep::Finished);
        let old = rig.attempt;
        let Some(Effect::Run(attempt)) = rig.flow.start(mic(), false, Presence::Absent, true)
        else {
            panic!("no second attempt");
        };
        rig.attempt = attempt;
        let stale = DriverEvent {
            attempt: old,
            step: committed(Cleanup::Done),
        };
        assert!(rig.flow.event(stale, rig.now).is_empty());
        assert_eq!(rig.flow.state(), &InstallState::Authorizing);
    }
}
