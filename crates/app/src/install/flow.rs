//! The install's state, pure: no threads, the clock passed in.
//!
//! [`InstallFlow`] turns the install button, the runner's [`InstallEvent`]s,
//! the device's [`Presence`] and the committed config into the state the
//! missing-device block shows, and into [`Effect`]s for the shell: start a
//! runner, turn "Mic to call" on, arm the post-install note.
//!
//! The vendor's exit codes are not documented, so presence stays the source
//! of truth once the setup has exited: a zero exit waits up to
//! [`DEVICE_WAIT`] for the device (then a restart is needed, as the pack's
//! own readme says a reboot finalizes the install), and a device that shows
//! up after a non-zero exit clears the failure like a device that appeared
//! on its own.
//!
//! Turning the mic on after the install is the user's intent when they
//! clicked install: it is recorded with the attempt and the device target,
//! withdrawn when the target changes or the mic is turned off meanwhile,
//! and never outlives the process.
//!
//! The presence the flow is told is the committed target's, so the attempt's
//! result is tracked only while that target is the one the button was
//! clicked for. A target change stops the tracking for good: a device wait
//! or a restart note goes back to the plain offer, and a setup still running
//! is shown until it exits, but its result (any exit code, a failure or a
//! busy machine) then goes to the plain offer and only to the log: the
//! block shown is another device's, and its presence would decide nothing
//! about this attempt.

use std::time::{Duration, Instant};

use super::runner::{CLEANUP_ATTEMPT, InstallEvent, Step};
use crate::config::DeviceTarget;
use crate::presence::Presence;

/// How long the flow waits for the device after the setup exited with 0
/// before it says a restart is needed.
pub const DEVICE_WAIT: Duration = Duration::from_secs(30);

/// The note the offer shows above its button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfferNote {
    None,
    /// The last attempt failed, with the reason.
    Failed(String),
    /// Another install runs (here or in another session), or an earlier
    /// attempt's setup still runs.
    AlreadyRunning,
}

/// What the missing-device block shows of the install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallState {
    /// The install button, with a note.
    Offer { note: OfferNote },
    /// Extracting and verifying the pack.
    Preparing,
    /// The elevation (UAC) prompt is up.
    AwaitingApproval,
    /// The setup program runs.
    Installing,
    /// The setup exited with 0; waiting for the device until `until`.
    WaitingForDevice { until: Instant },
    /// The device is there. `enable` is the result of turning the mic on
    /// afterwards, if the flow asked for it.
    Installed { enable: Option<Result<(), String>> },
    /// The setup exited with 0 but the device did not show up in time.
    RestartNeeded,
}

/// What the window shows of the install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallView {
    pub state: InstallState,
    /// Whether an attempt runs ([`InstallFlow::attempt_running`]): the
    /// install button is disabled.
    pub running: bool,
}

#[cfg(test)]
impl Default for InstallView {
    fn default() -> Self {
        InstallView {
            state: InstallState::Offer {
                note: OfferNote::None,
            },
            running: false,
        }
    }
}

/// What the shell does for the flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Start the runner for this attempt.
    Run(u64),
    /// Turn "Mic to call" on (a config edit), then report the result through
    /// [`InstallFlow::enable_result`].
    EnableMic,
    /// Persist the post-install note as pending.
    ArmNote,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Intent {
    attempt: u64,
    target: DeviceTarget,
}

/// The install flow. One per process, owned by the shell, so hiding the
/// window cancels nothing.
#[derive(Debug)]
pub struct InstallFlow {
    state: InstallState,
    /// The last attempt started (0: none, which is the startup cleanup's).
    attempt: u64,
    /// Whether the last attempt's runner has not sent its final step yet.
    runner_running: bool,
    intent: Option<Intent>,
    /// The target the last attempt was started for, while its result is
    /// tracked: `None` once the committed target moved away from it.
    attempt_target: Option<DeviceTarget>,
    /// The committed `[mic]` target and `enabled`, as last told.
    config: Option<(DeviceTarget, bool)>,
    presence: Presence,
}

impl Default for InstallFlow {
    fn default() -> Self {
        InstallFlow::new()
    }
}

impl InstallFlow {
    pub fn new() -> InstallFlow {
        InstallFlow {
            state: InstallState::Offer {
                note: OfferNote::None,
            },
            attempt: 0,
            runner_running: false,
            intent: None,
            attempt_target: None,
            config: None,
            presence: Presence::Unknown,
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
    pub fn enable_error(&self) -> Option<&str> {
        match &self.state {
            InstallState::Installed {
                enable: Some(Err(error)),
            } => Some(error),
            _ => None,
        }
    }

    /// Whether an attempt runs: its runner has not ended, or the flow still
    /// waits for its device. The install button is disabled meanwhile.
    pub fn attempt_running(&self) -> bool {
        self.runner_running || matches!(self.state, InstallState::WaitingForDevice { .. })
    }

    /// The install button. Refused (`None`, nothing changes) while an
    /// attempt runs, so a second click does nothing. Records the intent to
    /// turn the mic on for `target` once the device is there.
    pub fn start(&mut self, target: DeviceTarget, mic_enabled: bool) -> Option<Effect> {
        if self.attempt_running() {
            return None;
        }
        self.attempt += 1;
        self.runner_running = true;
        self.state = InstallState::Preparing;
        self.intent = Some(Intent {
            attempt: self.attempt,
            target: target.clone(),
        });
        self.attempt_target = Some(target.clone());
        self.config = Some((target, mic_enabled));
        Some(Effect::Run(self.attempt))
    }

    /// A runner's step. Steps of an older attempt (or the startup cleanup's,
    /// once an attempt started) are ignored.
    pub fn event(&mut self, event: InstallEvent, now: Instant) -> Vec<Effect> {
        if event.attempt != self.attempt {
            return Vec::new();
        }
        if event.step.ends_attempt() {
            self.runner_running = false;
        }
        match event.step {
            // The target moved away: the result is another target's.
            Step::Busy | Step::Failed(_) | Step::Exited(_) if self.untracked() => {
                self.offer(OfferNote::None)
            }
            Step::Busy => self.offer(OfferNote::AlreadyRunning),
            Step::Failed(reason) => self.offer(OfferNote::Failed(reason)),
            Step::Cancelled => self.offer(OfferNote::None),
            Step::AwaitingApproval => self.state = InstallState::AwaitingApproval,
            Step::Installing => self.state = InstallState::Installing,
            Step::Exited(0) => {
                self.state = InstallState::WaitingForDevice {
                    until: now + DEVICE_WAIT,
                };
                if self.presence == Presence::Present {
                    return self.found();
                }
            }
            Step::Exited(code) => {
                self.offer(OfferNote::Failed(format!(
                    "VB-CABLE setup exited with code {code}"
                )));
                if self.presence == Presence::Present {
                    self.state = InstallState::Offer {
                        note: OfferNote::None,
                    };
                }
            }
            Step::Finished => {}
        }
        Vec::new()
    }

    /// The device's presence changed (or is told again).
    pub fn presence(&mut self, presence: Presence) -> Vec<Effect> {
        self.presence = presence;
        match (&self.state, presence) {
            (
                InstallState::WaitingForDevice { .. } | InstallState::RestartNeeded,
                Presence::Present,
            ) => {
                return self.found();
            }
            // A device that appears on its own (or after a failed setup)
            // clears the note, so a later absence shows the plain offer.
            (InstallState::Offer { .. }, Presence::Present)
            | (InstallState::Installed { .. }, Presence::Absent) => {
                self.state = InstallState::Offer {
                    note: OfferNote::None,
                };
            }
            _ => {}
        }
        Vec::new()
    }

    /// Moves to [`InstallState::RestartNeeded`] once the device wait is over,
    /// the only change it makes. Then it returns [`Effect::ArmNote`]: the
    /// note shows once the device is there, which may be after a restart of
    /// Windows (a new process with no intent, so no `EnableMic`). Otherwise
    /// it returns nothing.
    pub fn tick(&mut self, now: Instant) -> Vec<Effect> {
        if let InstallState::WaitingForDevice { until } = self.state
            && now >= until
        {
            self.state = InstallState::RestartNeeded;
            return vec![Effect::ArmNote];
        }
        Vec::new()
    }

    /// The loop's deadline for [`tick`](Self::tick).
    pub fn next_due(&self) -> Option<Instant> {
        match self.state {
            InstallState::WaitingForDevice { until } => Some(until),
            _ => None,
        }
    }

    /// Whether the presence tracker should poll fast: while the setup runs
    /// and while the flow waits for the device.
    pub fn fast_presence(&self) -> bool {
        matches!(
            self.state,
            InstallState::Installing | InstallState::WaitingForDevice { .. }
        )
    }

    /// The committed `[mic]` target and `enabled` (after every edit, tray
    /// toggle and reload). A target change, or the mic turned off, withdraws
    /// the intent. A target change also stops tracking the attempt's result:
    /// the presence the flow is told from then on is another device's.
    pub fn config_changed(&mut self, target: DeviceTarget, enabled: bool) {
        let was_enabled = self.config.as_ref().is_some_and(|(_, on)| *on);
        let target_moved = self.intent.as_ref().is_some_and(|i| i.target != target);
        if target_moved || (was_enabled && !enabled) {
            self.intent = None;
        }
        if self.attempt_target.as_ref().is_some_and(|t| *t != target) {
            self.attempt_target = None;
            if matches!(
                self.state,
                InstallState::WaitingForDevice { .. } | InstallState::RestartNeeded
            ) {
                self.state = InstallState::Offer {
                    note: OfferNote::None,
                };
            }
        }
        self.config = Some((target, enabled));
    }

    /// The result of the [`Effect::EnableMic`] edit, shown apart from the
    /// install's own result.
    pub fn enable_result(&mut self, result: Result<(), String>) {
        if let InstallState::Installed { enable } = &mut self.state {
            *enable = Some(result);
        }
    }

    /// Whether the last attempt's result is no longer tracked: an attempt
    /// started, then the committed target moved away from its target.
    fn untracked(&self) -> bool {
        self.attempt != CLEANUP_ATTEMPT && self.attempt_target.is_none()
    }

    fn offer(&mut self, note: OfferNote) {
        self.state = InstallState::Offer { note };
        self.intent = None;
    }

    /// The installed device is there: turn the mic on if the intent still
    /// holds and it is off, and arm the note.
    fn found(&mut self) -> Vec<Effect> {
        self.state = InstallState::Installed { enable: None };
        let mut effects = Vec::new();
        if let Some(intent) = self.intent.take()
            && intent.attempt == self.attempt
            && let Some((target, enabled)) = &self.config
            && *target == intent.target
            && !enabled
        {
            effects.push(Effect::EnableMic);
        }
        effects.push(Effect::ArmNote);
        effects
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use super::*;
    use crate::install::InstallerOs;
    use crate::install::fake::{FakeOs, Launch, SETUP, clean_pack, pack_of, test_pin};
    use crate::install::runner::{self, CLEANUP_ATTEMPT};
    use crate::test_support::TempDir;

    fn target(pattern: &str) -> DeviceTarget {
        DeviceTarget {
            pattern: pattern.to_owned(),
            prefer: None,
            explicit: false,
        }
    }

    fn cable() -> DeviceTarget {
        target("CABLE Input")
    }

    fn offer(note: OfferNote) -> InstallState {
        InstallState::Offer { note }
    }

    fn event(attempt: u64, step: Step) -> InstallEvent {
        InstallEvent { attempt, step }
    }

    struct Rig {
        _tmp: TempDir,
        os: FakeOs,
        flow: InstallFlow,
        now: Instant,
    }

    impl Rig {
        fn new(tag: &str) -> Rig {
            let tmp = TempDir::new(tag);
            let os = FakeOs::new(tmp.path());
            let mut flow = InstallFlow::new();
            flow.config_changed(cable(), false);
            flow.presence(Presence::Absent);
            Rig {
                _tmp: tmp,
                os,
                flow,
                now: Instant::now(),
            }
        }

        /// Clicks install with the mic `enabled`, runs the attempt inline
        /// over `pack` and feeds every step to the flow.
        fn install(&mut self, pack: &[u8], enabled: bool) -> Vec<Effect> {
            let Some(Effect::Run(attempt)) = self.flow.start(cable(), enabled) else {
                panic!("the install did not start");
            };
            assert_eq!(self.flow.state(), &InstallState::Preparing);
            assert!(self.flow.attempt_running());
            let events = Mutex::new(Vec::new());
            runner::attempt(&self.os, pack, &test_pin(), attempt, &|e: InstallEvent| {
                events.lock().unwrap().push(e)
            });
            let mut effects = Vec::new();
            for e in events.into_inner().unwrap() {
                effects.extend(self.flow.event(e, self.now));
            }
            effects
        }

        fn attempt_dirs(&self) -> Vec<PathBuf> {
            std::fs::read_dir(self.os.work_root().unwrap())
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect()
        }

        fn assert_nothing_launched(&self) {
            assert!(self.os.launches().is_empty());
            assert!(self.attempt_dirs().is_empty(), "{:?}", self.attempt_dirs());
            assert!(!self.flow.attempt_running());
        }
    }

    fn failure(state: &InstallState) -> &str {
        match state {
            InstallState::Offer {
                note: OfferNote::Failed(reason),
            } => reason,
            other => panic!("not a failure: {other:?}"),
        }
    }

    #[test]
    fn the_happy_path_installs_and_turns_the_mic_on() {
        let mut rig = Rig::new("flow-happy");
        assert!(!rig.flow.fast_presence());
        assert!(rig.install(&clean_pack(), false).is_empty());
        let until = rig.now + DEVICE_WAIT;
        assert_eq!(rig.flow.state(), &InstallState::WaitingForDevice { until });
        assert!(rig.flow.fast_presence());
        assert!(rig.flow.attempt_running());
        assert_eq!(rig.flow.next_due(), Some(until));
        assert_eq!(rig.os.launches().len(), 1);
        assert!(rig.attempt_dirs().is_empty());

        assert_eq!(
            rig.flow.presence(Presence::Present),
            [Effect::EnableMic, Effect::ArmNote]
        );
        assert_eq!(rig.flow.state(), &InstallState::Installed { enable: None });
        assert!(!rig.flow.fast_presence());
        assert!(!rig.flow.attempt_running());
        assert_eq!(rig.flow.next_due(), None);

        rig.flow.enable_result(Ok(()));
        assert_eq!(
            rig.flow.state(),
            &InstallState::Installed {
                enable: Some(Ok(()))
            }
        );
        // Told again, the presence changes nothing.
        assert!(rig.flow.presence(Presence::Present).is_empty());
    }

    #[test]
    fn the_intermediate_states_follow_the_runner() {
        let mut flow = InstallFlow::new();
        let now = Instant::now();
        assert_eq!(flow.start(cable(), false), Some(Effect::Run(1)));
        flow.event(event(1, Step::AwaitingApproval), now);
        assert_eq!(flow.state(), &InstallState::AwaitingApproval);
        assert!(!flow.fast_presence());
        flow.event(event(1, Step::Installing), now);
        assert_eq!(flow.state(), &InstallState::Installing);
        assert!(flow.fast_presence());
        flow.event(event(1, Step::Exited(0)), now);
        assert!(flow.attempt_running());
        flow.event(event(1, Step::Finished), now);
        assert!(flow.attempt_running(), "still waiting for the device");
    }

    #[test]
    fn a_device_already_there_when_the_setup_exits_counts_at_once() {
        let mut flow = InstallFlow::new();
        let now = Instant::now();
        flow.config_changed(cable(), false);
        flow.start(cable(), false);
        flow.event(event(1, Step::Installing), now);
        flow.presence(Presence::Present);
        assert_eq!(
            flow.event(event(1, Step::Exited(0)), now),
            [Effect::EnableMic, Effect::ArmNote]
        );
        assert_eq!(flow.state(), &InstallState::Installed { enable: None });
    }

    #[test]
    fn a_busy_machine_lock_says_an_install_is_running() {
        let mut rig = Rig::new("flow-busy");
        rig.os.set_machine_busy(true);
        assert!(rig.install(&clean_pack(), false).is_empty());
        assert_eq!(rig.flow.state(), &offer(OfferNote::AlreadyRunning));
        rig.assert_nothing_launched();
    }

    #[test]
    fn a_leftover_in_use_says_an_install_is_running() {
        let mut rig = Rig::new("flow-leftover");
        let leftover = rig.os.work_root().unwrap().join("attempt-00000000000000ff");
        std::fs::create_dir(&leftover).unwrap();
        rig.os.set_in_use(&leftover, true);
        rig.install(&clean_pack(), false);
        assert_eq!(rig.flow.state(), &offer(OfferNote::AlreadyRunning));
        assert!(rig.os.launches().is_empty());
        assert_eq!(rig.attempt_dirs(), [leftover]);
        assert!(!rig.flow.attempt_running());
    }

    #[test]
    fn an_extraction_failure_shows_the_reason() {
        let mut rig = Rig::new("flow-extract");
        let pack = pack_of(&[(SETUP, b"MZ"), ("/abs.txt", b"x")]);
        rig.install(&pack, false);
        assert!(failure(rig.flow.state()).contains("abs.txt"));
        rig.assert_nothing_launched();
    }

    #[test]
    fn a_verification_failure_shows_the_reason() {
        let mut rig = Rig::new("flow-verify");
        rig.os.before_lock(|dir| {
            let setup = dir.join(SETUP);
            if setup.exists() {
                std::fs::write(setup, b"MZ evil").unwrap();
            }
        });
        rig.install(&clean_pack(), false);
        assert!(failure(rig.flow.state()).contains("differs"));
        rig.assert_nothing_launched();
    }

    #[test]
    fn a_missing_setup_program_shows_the_reason() {
        let mut rig = Rig::new("flow-nosetup");
        rig.install(&pack_of(&[("readme.txt", b"hi")]), false);
        assert!(failure(rig.flow.state()).contains(SETUP));
        rig.assert_nothing_launched();
    }

    #[test]
    fn a_dismissed_prompt_returns_to_the_plain_offer() {
        let mut rig = Rig::new("flow-cancel");
        rig.os.set_launch(Launch::Cancelled);
        assert!(rig.install(&clean_pack(), false).is_empty());
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));
        assert!(rig.attempt_dirs().is_empty());
        assert!(!rig.flow.attempt_running());
        // The device appearing later is not this install's: no effects.
        assert!(rig.flow.presence(Presence::Present).is_empty());
    }

    #[test]
    fn a_non_zero_exit_is_a_failure() {
        let mut rig = Rig::new("flow-exit");
        rig.os.set_launch(Launch::Exits(3));
        assert!(rig.install(&clean_pack(), false).is_empty());
        assert_eq!(
            rig.flow.state(),
            &offer(OfferNote::Failed(
                "VB-CABLE setup exited with code 3".to_owned()
            ))
        );
        assert!(!rig.flow.attempt_running());
        assert!(!rig.flow.fast_presence());
    }

    #[test]
    fn a_device_after_a_non_zero_exit_clears_the_failure_without_effects() {
        let mut rig = Rig::new("flow-exit-present");
        rig.os.set_launch(Launch::Exits(1));
        rig.install(&clean_pack(), false);
        failure(rig.flow.state());
        assert!(rig.flow.presence(Presence::Present).is_empty());
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));
        assert!(rig.flow.presence(Presence::Absent).is_empty());
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));
    }

    #[test]
    fn a_device_already_there_at_a_non_zero_exit_shows_no_failure() {
        let mut flow = InstallFlow::new();
        let now = Instant::now();
        flow.start(cable(), false);
        flow.presence(Presence::Present);
        assert!(flow.event(event(1, Step::Exited(2)), now).is_empty());
        assert_eq!(flow.state(), &offer(OfferNote::None));
    }

    #[test]
    fn no_device_within_the_wait_needs_a_restart() {
        let mut rig = Rig::new("flow-restart");
        rig.install(&clean_pack(), false);
        let until = rig.now + DEVICE_WAIT;
        rig.flow.presence(Presence::Absent);
        assert!(rig.flow.tick(until - Duration::from_millis(1)).is_empty());
        assert_eq!(rig.flow.state(), &InstallState::WaitingForDevice { until });
        // The note is armed for the device a restart may bring.
        assert_eq!(rig.flow.tick(until), [Effect::ArmNote]);
        assert_eq!(rig.flow.state(), &InstallState::RestartNeeded);
        assert!(rig.flow.tick(until).is_empty(), "armed once");
        assert_eq!(rig.flow.next_due(), None);
        assert!(!rig.flow.fast_presence());
        assert!(!rig.flow.attempt_running());
        rig.flow.presence(Presence::Absent);
        assert_eq!(rig.flow.state(), &InstallState::RestartNeeded);

        // The device showing up later still counts as installed.
        assert_eq!(
            rig.flow.presence(Presence::Present),
            [Effect::EnableMic, Effect::ArmNote]
        );
    }

    #[test]
    fn a_second_click_while_an_attempt_runs_does_nothing() {
        let mut flow = InstallFlow::new();
        let now = Instant::now();
        assert_eq!(flow.start(cable(), false), Some(Effect::Run(1)));
        assert_eq!(flow.start(cable(), false), None);
        assert_eq!(flow.state(), &InstallState::Preparing);
        flow.event(event(1, Step::Installing), now);
        assert_eq!(flow.start(cable(), false), None);
        flow.event(event(1, Step::Exited(0)), now);
        flow.event(event(1, Step::Finished), now);
        assert_eq!(flow.start(cable(), false), None, "waiting for the device");
        flow.tick(now + DEVICE_WAIT);
        assert_eq!(flow.start(cable(), false), Some(Effect::Run(2)));

        // A failure ends an attempt, so the next click starts another.
        flow.event(event(2, Step::Failed("no".to_owned())), now);
        assert_eq!(flow.start(cable(), false), Some(Effect::Run(3)));
    }

    #[test]
    fn steps_of_an_older_attempt_are_ignored() {
        let mut flow = InstallFlow::new();
        let now = Instant::now();
        flow.start(cable(), false);
        flow.event(event(1, Step::Failed("x".to_owned())), now);
        flow.start(cable(), false);
        assert!(flow.event(event(1, Step::Exited(0)), now).is_empty());
        flow.event(event(1, Step::Finished), now);
        assert_eq!(flow.state(), &InstallState::Preparing);
        assert!(flow.attempt_running());
        // The startup cleanup's report too, once an attempt started.
        flow.event(event(CLEANUP_ATTEMPT, Step::Busy), now);
        assert_eq!(flow.state(), &InstallState::Preparing);
    }

    #[test]
    fn the_startup_cleanup_finding_a_running_setup_says_so() {
        let mut flow = InstallFlow::new();
        let now = Instant::now();
        flow.event(event(CLEANUP_ATTEMPT, Step::Busy), now);
        assert_eq!(flow.state(), &offer(OfferNote::AlreadyRunning));
        assert!(!flow.attempt_running());
        assert_eq!(flow.start(cable(), false), Some(Effect::Run(1)));
    }

    #[test]
    fn the_intent_is_kept_through_unrelated_config_changes() {
        let mut rig = Rig::new("flow-intent-kept");
        rig.install(&clean_pack(), false);
        rig.flow.config_changed(cable(), false);
        assert_eq!(
            rig.flow.presence(Presence::Present),
            [Effect::EnableMic, Effect::ArmNote]
        );
    }

    #[test]
    fn turning_the_mic_off_withdraws_the_intent() {
        let mut rig = Rig::new("flow-intent-off");
        rig.flow.config_changed(cable(), true);
        rig.install(&clean_pack(), true);
        rig.flow.config_changed(cable(), false);
        assert_eq!(rig.flow.presence(Presence::Present), [Effect::ArmNote]);
    }

    #[test]
    fn a_target_change_ends_the_device_wait() {
        let mut rig = Rig::new("flow-intent-target");
        rig.install(&clean_pack(), false);
        rig.flow.config_changed(target("Other Cable"), false);
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));
        assert!(!rig.flow.attempt_running());
        assert!(!rig.flow.fast_presence());
        // Even back on the old target, nothing is tracked or turned on.
        rig.flow.config_changed(cable(), false);
        assert!(rig.flow.presence(Presence::Present).is_empty());
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));
        assert!(rig.flow.tick(rig.now + DEVICE_WAIT).is_empty());
    }

    #[test]
    fn a_target_change_clears_the_restart_note() {
        let mut rig = Rig::new("flow-target-restart");
        rig.install(&clean_pack(), false);
        assert_eq!(rig.flow.tick(rig.now + DEVICE_WAIT), [Effect::ArmNote]);
        assert_eq!(rig.flow.state(), &InstallState::RestartNeeded);
        rig.flow.config_changed(target("Other Cable"), false);
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));
        assert!(rig.flow.presence(Presence::Present).is_empty());
    }

    #[test]
    fn another_targets_presence_never_decides_a_running_attempt() {
        let now = Instant::now();
        let other = DeviceTarget {
            pattern: "Speakers".to_owned(),
            prefer: None,
            explicit: true,
        };
        // A zero exit after the target moved: the other device's presence
        // neither counts as installed nor starts a wait.
        for presence in [Presence::Present, Presence::Absent, Presence::Unknown] {
            let mut flow = InstallFlow::new();
            flow.config_changed(cable(), false);
            flow.presence(Presence::Absent);
            assert_eq!(flow.start(cable(), false), Some(Effect::Run(1)));
            flow.event(event(1, Step::AwaitingApproval), now);
            flow.event(event(1, Step::Installing), now);
            flow.config_changed(other.clone(), false);
            // The setup still runs, and the window still shows it.
            assert_eq!(flow.state(), &InstallState::Installing);
            assert!(flow.attempt_running());
            assert!(flow.presence(presence).is_empty());
            assert!(flow.event(event(1, Step::Exited(0)), now).is_empty());
            assert_eq!(flow.state(), &offer(OfferNote::None), "{presence:?}");
            assert!(flow.event(event(1, Step::Finished), now).is_empty());
            assert!(!flow.attempt_running());
            assert!(flow.tick(now + DEVICE_WAIT).is_empty());
            assert!(flow.presence(Presence::Present).is_empty());
            assert_eq!(flow.state(), &offer(OfferNote::None));
        }
        // Any other result after the target moved goes to the plain offer
        // too, whichever order the other device's presence comes in, so no
        // failure of this attempt is shown under, or cleared by, another
        // device's block.
        for step in [
            Step::Exited(3),
            Step::Failed("no pack".to_owned()),
            Step::Busy,
        ] {
            for presence_first in [true, false] {
                let mut flow = InstallFlow::new();
                flow.config_changed(cable(), false);
                flow.presence(Presence::Absent);
                flow.start(cable(), false);
                flow.config_changed(other.clone(), false);
                if presence_first {
                    flow.presence(Presence::Present);
                }
                assert!(flow.event(event(1, step.clone()), now).is_empty());
                if !presence_first {
                    assert!(flow.presence(Presence::Present).is_empty());
                }
                assert!(flow.event(event(1, Step::Finished), now).is_empty());
                assert_eq!(flow.state(), &offer(OfferNote::None), "{step:?}");
                assert!(!flow.attempt_running());
            }
        }
    }

    #[test]
    fn no_enable_when_the_mic_is_already_on() {
        let mut rig = Rig::new("flow-intent-on");
        rig.flow.config_changed(cable(), true);
        rig.install(&clean_pack(), true);
        assert_eq!(rig.flow.presence(Presence::Present), [Effect::ArmNote]);
        assert_eq!(rig.flow.state(), &InstallState::Installed { enable: None });
    }

    #[test]
    fn the_intent_of_a_failed_attempt_is_dropped() {
        let mut flow = InstallFlow::new();
        let now = Instant::now();
        flow.config_changed(cable(), false);
        flow.start(cable(), false);
        flow.event(event(1, Step::Cancelled), now);
        flow.presence(Presence::Present);
        assert_eq!(flow.state(), &offer(OfferNote::None));
    }

    #[test]
    fn a_failed_enable_is_recorded_while_the_install_reads_installed() {
        let mut rig = Rig::new("flow-enable-failed");
        rig.install(&clean_pack(), false);
        rig.flow.presence(Presence::Present);
        rig.flow
            .enable_result(Err("the config is read-only".to_owned()));
        assert_eq!(
            rig.flow.state(),
            &InstallState::Installed {
                enable: Some(Err("the config is read-only".to_owned()))
            }
        );
        // Outside `Installed`, a result is dropped.
        let mut flow = InstallFlow::new();
        flow.enable_result(Ok(()));
        assert_eq!(flow.state(), &offer(OfferNote::None));
    }

    #[test]
    fn a_device_gone_after_the_install_shows_the_offer_again() {
        let mut rig = Rig::new("flow-gone");
        rig.install(&clean_pack(), false);
        rig.flow.presence(Presence::Present);
        rig.flow.presence(Presence::Unknown);
        assert!(matches!(rig.flow.state(), InstallState::Installed { .. }));
        rig.flow.presence(Presence::Absent);
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));
    }
}
