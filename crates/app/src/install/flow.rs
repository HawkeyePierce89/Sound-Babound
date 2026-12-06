//! The install's state, pure: no threads, the clock passed in.
//!
//! [`InstallFlow`] turns the install button, the runner's [`InstallEvent`]s,
//! the device's [`Presence`] and the committed config into the state the
//! missing-device block shows, and into [`Effect`]s for the shell: start a
//! runner, turn "Mic to call" on, arm the post-install note.
//!
//! The vendor's exit codes are not documented, so presence stays the source
//! of truth once the setup has exited. A zero exit arms the post-install
//! note at once (so it survives the restart of Windows the pack's own readme
//! says may finalize the install), then waits up to [`DEVICE_WAIT`] for the
//! device; without it, a restart is needed. A non-zero exit opens an
//! observation window of the same length: a device that shows up strictly
//! before its end (or was already there at the exit) is credited to the
//! attempt like a zero exit's, and once it is over the exit code is shown
//! until a device, a retry or a target change clears it. The attribution
//! does not depend on the order of the events: a presence processed at or
//! after the window's end expires the window first, even if
//! [`tick`](InstallFlow::tick) has not run yet.
//!
//! The note is armed at most once per attempt, so no later event of that
//! attempt undoes a dismissal.
//!
//! A setup still running [`SETUP_SLOW_AFTER`] after it started is shown as
//! taking unusually long ([`InstallState::SetupSlow`]). That is only a
//! warning: nothing is killed or abandoned (the runner keeps waiting for the
//! elevated process, holding its locks and verified files), and the setup's
//! real result replaces it.
//!
//! Turning the mic on after the install is the user's intent when they
//! clicked install: it is recorded with the attempt and the device target,
//! withdrawn when the target changes or the mic is turned off meanwhile,
//! and never outlives the process.
//!
//! The presence the flow is told is the committed target's, so the attempt's
//! result is tracked only while that target is the one the button was
//! clicked for. A target change stops the tracking for good: a device wait,
//! an exit window or a restart note goes back to the plain offer, and a
//! setup still running is shown until it exits, but its result (any exit
//! code, a failure or a busy machine) then goes to the plain offer and only
//! to the log: the block shown is another device's, and its presence would
//! decide nothing about this attempt.

use std::time::{Duration, Instant};

use super::intent::IntentTracker;
use super::runner::{InstallEvent, Step};
use crate::config::DeviceTarget;
use crate::presence::Presence;

/// How long the flow waits for the device after the setup exited: with 0,
/// before it says a restart is needed; otherwise, the window in which a
/// device that shows up is credited to the attempt.
pub const DEVICE_WAIT: Duration = Duration::from_secs(30);

/// How long the setup may run, from the processing of
/// [`Step::Installing`], before the block warns that it takes unusually
/// long ([`InstallState::SetupSlow`]).
pub const SETUP_SLOW_AFTER: Duration = Duration::from_secs(5 * 60);

/// The note the offer shows above its button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfferNote {
    None,
    /// The last attempt failed, with the reason.
    Failed(String),
    /// The last attempt's setup exited with this non-zero code and no device
    /// showed up within its window.
    Exited(u32),
    /// Another install runs (here or in another session), or an earlier
    /// attempt's setup still runs.
    AlreadyRunning,
    /// macOS: the administrator authorization was denied.
    // Constructed by the driver flow, which Task 5 wires into the shell.
    #[cfg_attr(not(test), allow(dead_code))]
    Denied,
    /// macOS: the installer's result is unknown (whether the driver files
    /// were copied is not known), with a one-line diagnostic.
    #[cfg_attr(not(test), allow(dead_code))]
    Unknown(String),
    /// macOS: the transaction stopped before the commit at this step; an
    /// installed driver was left as it was.
    #[cfg_attr(not(test), allow(dead_code))]
    NotCommitted(String),
    /// macOS: the transaction did not get administrator rights; nothing was
    /// installed.
    #[cfg_attr(not(test), allow(dead_code))]
    NoPrivileges,
    /// macOS: a reinstall's rollback failed, and no driver is in place.
    #[cfg_attr(not(test), allow(dead_code))]
    NothingInPlace,
}

/// Which step after a committed driver install could not be confirmed
/// (macOS).
// Constructed by the driver flow, which Task 5 wires into the shell.
#[cfg_attr(not(test), allow(dead_code))]
// `ReplacementUnconfirmed` is the plan's name, matching its block text.
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unconfirmed {
    /// Both restart commands of the audio server failed.
    RestartFailed,
    /// The audio server's replacement was not seen in time (or its pid was
    /// not known).
    ReplacementUnconfirmed,
    /// The server was replaced, but the device did not show up in time.
    DeviceNotDetected,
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
    /// The setup program runs; it counts as slow from `slow_at` on.
    Installing { slow_at: Instant },
    /// The setup program still runs [`SETUP_SLOW_AFTER`] after it started.
    /// Only a warning: the runner keeps waiting for it, and its result
    /// replaces this state.
    SetupSlow,
    /// The setup exited with 0; waiting for the device until `until`.
    WaitingForDevice { until: Instant },
    /// The setup exited with `code` (not 0) and the device was not there: a
    /// device that shows up before `until` still counts as installed.
    Exited { code: u32, until: Instant },
    /// The device is there. `enable` is the result of turning the mic on
    /// afterwards, if the flow asked for it.
    Installed { enable: Option<Result<(), String>> },
    /// The setup exited with 0 but the device did not show up in time.
    RestartNeeded,
    /// macOS: the authorization prompt is up, or the privileged
    /// transaction runs.
    // The variants below are constructed by the driver flow, which Task 5
    // wires into the shell.
    #[cfg_attr(not(test), allow(dead_code))]
    Authorizing,
    /// macOS: the driver was committed; waiting until `until` for the audio
    /// server's replacement.
    #[cfg_attr(not(test), allow(dead_code))]
    ConfirmingRestart { until: Instant },
    /// macOS: the audio server was replaced; waiting until `until` for the
    /// device.
    #[cfg_attr(not(test), allow(dead_code))]
    DetectingDriver { until: Instant },
    /// macOS: the driver files were copied, but this step was not
    /// confirmed; a restart of the Mac is advised.
    #[cfg_attr(not(test), allow(dead_code))]
    DriverNotConfirmed(Unconfirmed),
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
    /// Start a fresh presence epoch: answers in flight are dropped, the
    /// presence is unknown and a lookup is due at once (the driver flow,
    /// once the audio server was replaced).
    // Constructed by the driver flow, which Task 5 wires into the shell.
    #[cfg_attr(not(test), allow(dead_code))]
    FreshPresence,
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
    /// The intent, the tracking and the note-once logic.
    intent: IntentTracker,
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
            intent: IntentTracker::new(),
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
    /// waits for its device (after a zero exit, or within a non-zero exit's
    /// window). The install button is disabled meanwhile.
    pub fn attempt_running(&self) -> bool {
        self.runner_running
            || matches!(
                self.state,
                InstallState::WaitingForDevice { .. } | InstallState::Exited { .. }
            )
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
        self.intent.started(self.attempt, target, mic_enabled);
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
            Step::Installing => {
                self.state = InstallState::Installing {
                    slow_at: now + SETUP_SLOW_AFTER,
                }
            }
            // A device already there counts at once (the code stays in the
            // log only); otherwise the device is waited for.
            Step::Exited(_) if self.presence == Presence::Present => return self.found(),
            Step::Exited(0) => {
                self.state = InstallState::WaitingForDevice {
                    until: now + DEVICE_WAIT,
                };
                // Armed now, before the wait: a restart of Windows may be
                // what brings the device, and the note must survive it.
                return self.arm_note().into_iter().collect();
            }
            Step::Exited(code) => {
                self.state = InstallState::Exited {
                    code,
                    until: now + DEVICE_WAIT,
                };
            }
            Step::Finished => {}
        }
        Vec::new()
    }

    /// The device's presence changed (or is told again) at `now`. A window
    /// that is over by `now` expires first, whether or not
    /// [`tick`](Self::tick) has run, so only a presence processed strictly
    /// before a non-zero exit's window ends is credited to the attempt.
    pub fn presence(&mut self, presence: Presence, now: Instant) -> Vec<Effect> {
        self.tick(now);
        self.presence = presence;
        match (&self.state, presence) {
            (
                InstallState::WaitingForDevice { .. }
                | InstallState::Exited { .. }
                | InstallState::RestartNeeded,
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

    /// Ends a window that is over by `now`: a setup running since
    /// [`SETUP_SLOW_AFTER`] moves to [`InstallState::SetupSlow`], a zero
    /// exit's device wait to [`InstallState::RestartNeeded`], a non-zero
    /// exit's window to the offer with its exit code (and the intent is
    /// dropped). Returns whether the state changed, so the shell redraws and
    /// refreshes the tray; an expiry has no effects (a zero exit armed the
    /// note already).
    pub fn tick(&mut self, now: Instant) -> bool {
        match self.state {
            InstallState::Installing { slow_at } if now >= slow_at => {
                self.state = InstallState::SetupSlow;
                true
            }
            InstallState::WaitingForDevice { until } if now >= until => {
                self.state = InstallState::RestartNeeded;
                true
            }
            InstallState::Exited { code, until } if now >= until => {
                self.offer(OfferNote::Exited(code));
                true
            }
            _ => false,
        }
    }

    /// The loop's deadline for [`tick`](Self::tick).
    pub fn next_due(&self) -> Option<Instant> {
        match self.state {
            InstallState::Installing { slow_at: until }
            | InstallState::WaitingForDevice { until }
            | InstallState::Exited { until, .. } => Some(until),
            _ => None,
        }
    }

    /// Whether the presence tracker should poll fast: while the setup runs
    /// (slow or not), while the flow waits for the device after a zero exit
    /// and during a non-zero exit's observation window.
    pub fn fast_presence(&self) -> bool {
        matches!(
            self.state,
            InstallState::Installing { .. }
                | InstallState::SetupSlow
                | InstallState::WaitingForDevice { .. }
                | InstallState::Exited { .. }
        )
    }

    /// The committed `[mic]` target and `enabled` (after every edit, tray
    /// toggle and reload). A target change, or the mic turned off, withdraws
    /// the intent. A target change also stops tracking the attempt's result
    /// and clears a shown exit code, failure or busy note: the block shown
    /// from then on is another device's.
    pub fn config_changed(&mut self, target: DeviceTarget, enabled: bool) {
        let change = self.intent.config_changed(target, enabled);
        let (tracking_lost, committed_moved) = (change.tracking_lost, change.committed_moved);
        let reset = match &self.state {
            InstallState::WaitingForDevice { .. }
            | InstallState::Exited { .. }
            | InstallState::RestartNeeded => tracking_lost,
            InstallState::Offer {
                note: OfferNote::Exited(_) | OfferNote::Failed(_) | OfferNote::AlreadyRunning,
            } => tracking_lost || committed_moved,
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
    pub fn enable_result(&mut self, result: Result<(), String>) {
        if let InstallState::Installed { enable } = &mut self.state {
            *enable = Some(result);
        }
    }

    /// Whether the last attempt's result is no longer tracked: an attempt
    /// started, then the committed target moved away from its target.
    fn untracked(&self) -> bool {
        self.intent.untracked(self.attempt)
    }

    fn offer(&mut self, note: OfferNote) {
        self.state = InstallState::Offer { note };
        self.intent.drop_intent();
    }

    /// [`Effect::ArmNote`] for the tracked attempt, once per attempt.
    fn arm_note(&mut self) -> Option<Effect> {
        self.intent
            .arm_note_once(self.attempt)
            .then_some(Effect::ArmNote)
    }

    /// The installed device is there: turn the mic on if the intent still
    /// holds and it is off, and arm the note unless this attempt already
    /// did.
    fn found(&mut self) -> Vec<Effect> {
        self.state = InstallState::Installed { enable: None };
        let mut effects = Vec::new();
        if self.intent.take_enable(self.attempt) {
            effects.push(Effect::EnableMic);
        }
        effects.extend(self.arm_note());
        effects
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use super::*;
    use crate::install::fake::{FakeOs, Launch, SETUP, clean_pack, pack_of, test_pin};
    use crate::install::runner::{self, CLEANUP_ATTEMPT};
    use crate::install::{ElevationOwner, InstallerOs};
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
            let now = Instant::now();
            let mut flow = InstallFlow::new();
            flow.config_changed(cable(), false);
            flow.presence(Presence::Absent, now);
            Rig {
                _tmp: tmp,
                os,
                flow,
                now,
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
            runner::attempt(
                &self.os,
                pack,
                &test_pin(),
                &ElevationOwner::new(),
                attempt,
                &|e: InstallEvent| events.lock().unwrap().push(e),
            );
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

        /// The presence at the rig's clock.
        fn presence(&mut self, presence: Presence) -> Vec<Effect> {
            self.flow.presence(presence, self.now)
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
        // The note is armed at the exit, before the device wait.
        assert_eq!(rig.install(&clean_pack(), false), [Effect::ArmNote]);
        let until = rig.now + DEVICE_WAIT;
        assert_eq!(rig.flow.state(), &InstallState::WaitingForDevice { until });
        assert!(rig.flow.fast_presence());
        assert!(rig.flow.attempt_running());
        assert_eq!(rig.flow.next_due(), Some(until));
        assert_eq!(rig.os.launches().len(), 1);
        assert!(rig.attempt_dirs().is_empty());

        assert_eq!(rig.presence(Presence::Present), [Effect::EnableMic]);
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
        assert!(rig.presence(Presence::Present).is_empty());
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
        assert_eq!(
            flow.state(),
            &InstallState::Installing {
                slow_at: now + SETUP_SLOW_AFTER
            }
        );
        assert!(flow.fast_presence());
        flow.event(event(1, Step::Exited(0)), now);
        assert!(flow.attempt_running());
        flow.event(event(1, Step::Finished), now);
        assert!(flow.attempt_running(), "still waiting for the device");
    }

    #[test]
    fn a_setup_running_long_is_shown_as_slow() {
        let now = Instant::now();
        let slow_at = now + SETUP_SLOW_AFTER;
        let mut flow = installing(now);
        assert_eq!(flow.next_due(), Some(slow_at));

        // Just before the warning nothing changes.
        assert!(!flow.tick(slow_at - Duration::from_nanos(1)));
        assert_eq!(flow.state(), &InstallState::Installing { slow_at });

        // At it, the setup is shown as slow: still running, the button
        // disabled, the presence still polled fast, nothing more due.
        assert!(flow.tick(slow_at));
        assert_eq!(flow.state(), &InstallState::SetupSlow);
        assert!(flow.view().running);
        assert!(flow.fast_presence());
        assert_eq!(flow.next_due(), None);
        assert!(flow.start(cable(), false).is_none());
        assert!(!flow.tick(slow_at + DEVICE_WAIT));
        // A presence change while it runs decides nothing yet.
        assert!(flow.presence(Presence::Unknown, slow_at).is_empty());
        assert_eq!(flow.state(), &InstallState::SetupSlow);
    }

    #[test]
    fn the_setups_result_replaces_the_slow_warning() {
        let now = Instant::now();
        let later = now + SETUP_SLOW_AFTER + Duration::from_secs(60);
        let slow = || {
            let mut flow = installing(now);
            assert!(flow.tick(now + SETUP_SLOW_AFTER));
            flow
        };

        let mut flow = slow();
        assert_eq!(
            flow.event(event(1, Step::Exited(0)), later),
            [Effect::ArmNote]
        );
        assert_eq!(
            flow.state(),
            &InstallState::WaitingForDevice {
                until: later + DEVICE_WAIT
            }
        );

        let mut flow = slow();
        assert!(flow.event(event(1, Step::Exited(4)), later).is_empty());
        assert_eq!(
            flow.state(),
            &InstallState::Exited {
                code: 4,
                until: later + DEVICE_WAIT
            }
        );

        let mut flow = slow();
        flow.event(event(1, Step::Failed("lost".to_owned())), later);
        assert_eq!(failure(flow.state()), "lost");
        assert!(!flow.attempt_running());
    }

    #[test]
    fn the_slow_warning_survives_a_target_change_until_the_exit() {
        let now = Instant::now();
        let mut flow = installing(now);
        assert!(flow.tick(now + SETUP_SLOW_AFTER));
        flow.config_changed(target("Speakers"), false);
        assert_eq!(flow.state(), &InstallState::SetupSlow);
        assert!(flow.attempt_running());
        assert!(flow.event(event(1, Step::Exited(0)), now).is_empty());
        assert_eq!(flow.state(), &offer(OfferNote::None));
    }

    #[test]
    fn a_device_already_there_when_the_setup_exits_counts_at_once() {
        let mut flow = InstallFlow::new();
        let now = Instant::now();
        flow.config_changed(cable(), false);
        flow.start(cable(), false);
        flow.event(event(1, Step::Installing), now);
        flow.presence(Presence::Present, now);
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
        assert!(rig.presence(Presence::Present).is_empty());
    }

    /// A flow whose attempt 1 runs its setup for `cable()`, mic off, the
    /// device absent.
    fn installing(now: Instant) -> InstallFlow {
        let mut flow = InstallFlow::new();
        flow.config_changed(cable(), false);
        flow.presence(Presence::Absent, now);
        assert_eq!(flow.start(cable(), false), Some(Effect::Run(1)));
        flow.event(event(1, Step::AwaitingApproval), now);
        flow.event(event(1, Step::Installing), now);
        flow
    }

    fn exited(code: u32) -> InstallState {
        offer(OfferNote::Exited(code))
    }

    #[test]
    fn a_non_zero_exit_opens_an_observation_window() {
        for presence in [Presence::Absent, Presence::Unknown] {
            let mut rig = Rig::new("flow-exit");
            rig.presence(presence);
            rig.os.set_launch(Launch::Exits(3));
            assert!(rig.install(&clean_pack(), false).is_empty());
            let until = rig.now + DEVICE_WAIT;
            assert_eq!(
                rig.flow.state(),
                &InstallState::Exited { code: 3, until },
                "{presence:?}"
            );
            // The runner finished, but the window blocks a retry.
            assert!(rig.flow.attempt_running());
            assert!(rig.flow.fast_presence());
            assert_eq!(rig.flow.next_due(), Some(until));
            assert_eq!(rig.flow.start(cable(), false), None);
            assert!(rig.attempt_dirs().is_empty());

            assert!(!rig.flow.tick(until - Duration::from_nanos(1)));
            assert!(rig.flow.tick(until));
            assert_eq!(rig.flow.state(), &exited(3));
            assert!(!rig.flow.attempt_running());
            assert!(!rig.flow.fast_presence());
            assert_eq!(rig.flow.next_due(), None);
            assert!(!rig.flow.tick(until), "expires once");
        }
    }

    #[test]
    fn a_device_present_at_a_non_zero_exit_counts_as_installed() {
        let now = Instant::now();
        let mut flow = installing(now);
        assert!(flow.presence(Presence::Present, now).is_empty());
        assert_eq!(
            flow.event(event(1, Step::Exited(2)), now),
            [Effect::EnableMic, Effect::ArmNote]
        );
        // The code stays in the log only.
        assert_eq!(flow.state(), &InstallState::Installed { enable: None });
        assert!(flow.event(event(1, Step::Finished), now).is_empty());
        assert!(!flow.attempt_running());
        assert_eq!(flow.next_due(), None);
    }

    #[test]
    fn a_device_just_before_the_window_ends_is_credited_to_the_attempt() {
        let now = Instant::now();
        let mut flow = installing(now);
        flow.event(event(1, Step::Exited(4)), now);
        flow.event(event(1, Step::Finished), now);
        let until = now + DEVICE_WAIT;
        assert!(
            flow.presence(Presence::Unknown, until - Duration::from_nanos(1))
                .is_empty()
        );
        assert_eq!(
            flow.presence(Presence::Present, until - Duration::from_nanos(1)),
            [Effect::EnableMic, Effect::ArmNote]
        );
        assert_eq!(flow.state(), &InstallState::Installed { enable: None });
        assert!(!flow.attempt_running());
        assert!(!flow.tick(until));
    }

    #[test]
    fn a_device_at_the_window_end_is_not_credited_whatever_the_order() {
        let now = Instant::now();
        let until = now + DEVICE_WAIT;
        for tick_first in [true, false] {
            let mut flow = installing(now);
            flow.event(event(1, Step::Exited(4)), now);
            flow.event(event(1, Step::Finished), now);
            if tick_first {
                assert!(flow.tick(until));
                assert_eq!(flow.state(), &exited(4));
            }
            assert!(flow.presence(Presence::Present, until).is_empty());
            assert!(!flow.tick(until));
            // The failure is cleared by the device, with no install effects.
            assert_eq!(flow.state(), &offer(OfferNote::None), "{tick_first}");
            assert!(!flow.attempt_running());
            // The intent went with the window: a later device does nothing.
            assert!(flow.presence(Presence::Absent, until).is_empty());
            assert!(flow.presence(Presence::Present, until).is_empty());
            assert_eq!(flow.state(), &offer(OfferNote::None));
        }
    }

    #[test]
    fn an_expired_exit_code_shows_until_a_device_a_retry_or_a_target_change() {
        let now = Instant::now();
        let until = now + DEVICE_WAIT;
        let expired = || {
            let mut flow = installing(now);
            flow.event(event(1, Step::Exited(7)), now);
            flow.event(event(1, Step::Finished), now);
            assert!(flow.tick(until));
            flow
        };

        // An absent or unknown device and an unrelated config change keep it.
        let mut flow = expired();
        assert!(flow.presence(Presence::Unknown, until).is_empty());
        assert!(flow.presence(Presence::Absent, until).is_empty());
        flow.config_changed(cable(), true);
        assert!(!flow.tick(until + DEVICE_WAIT));
        assert_eq!(flow.state(), &exited(7));
        // A device clears it.
        assert!(flow.presence(Presence::Present, until).is_empty());
        assert_eq!(flow.state(), &offer(OfferNote::None));

        // A retry clears it.
        let mut flow = expired();
        assert_eq!(flow.start(cable(), false), Some(Effect::Run(2)));
        assert_eq!(flow.state(), &InstallState::Preparing);

        // A target change clears it.
        let mut flow = expired();
        flow.config_changed(target("Other Cable"), false);
        assert_eq!(flow.state(), &offer(OfferNote::None));
    }

    #[test]
    fn a_target_change_during_the_exit_window_drops_the_tracking() {
        let now = Instant::now();
        let mut flow = installing(now);
        flow.event(event(1, Step::Exited(7)), now);
        flow.config_changed(target("Other Cable"), false);
        assert_eq!(flow.state(), &offer(OfferNote::None));
        assert!(flow.attempt_running(), "the runner has not finished");
        flow.event(event(1, Step::Finished), now);
        assert!(!flow.attempt_running());
        assert!(!flow.fast_presence());
        assert_eq!(flow.next_due(), None);
        // Even back on the old target, within the old window, nothing counts.
        flow.config_changed(cable(), false);
        assert!(flow.presence(Presence::Present, now).is_empty());
        assert_eq!(flow.state(), &offer(OfferNote::None));
    }

    #[test]
    fn a_retry_waits_for_both_the_window_and_the_cleanup() {
        let now = Instant::now();
        let until = now + DEVICE_WAIT;
        // The cleanup ends first: the window still blocks.
        let mut flow = installing(now);
        flow.event(event(1, Step::Exited(1)), now);
        assert_eq!(flow.start(cable(), false), None);
        flow.event(event(1, Step::Finished), now);
        assert_eq!(flow.start(cable(), false), None);
        flow.tick(until);
        assert_eq!(flow.start(cable(), false), Some(Effect::Run(2)));

        // The window ends first: the cleanup still blocks.
        let mut flow = installing(now);
        flow.event(event(1, Step::Exited(1)), now);
        assert!(flow.tick(until));
        assert_eq!(flow.state(), &exited(1));
        assert_eq!(flow.start(cable(), false), None);
        flow.event(event(1, Step::Finished), now);
        assert_eq!(flow.start(cable(), false), Some(Effect::Run(2)));
    }

    #[test]
    fn a_zero_exit_arms_the_note_once() {
        let now = Instant::now();
        let mut flow = installing(now);
        assert_eq!(
            flow.event(event(1, Step::Exited(0)), now),
            [Effect::ArmNote]
        );
        assert!(flow.event(event(1, Step::Finished), now).is_empty());
        // The user dismisses the note (the shell's store); the device found
        // afterwards turns the mic on but does not arm it again.
        assert_eq!(flow.presence(Presence::Present, now), [Effect::EnableMic]);
        assert!(flow.presence(Presence::Absent, now).is_empty());
        assert!(flow.presence(Presence::Present, now).is_empty());

        // Through a restart note too.
        let mut flow = installing(now);
        assert_eq!(
            flow.event(event(1, Step::Exited(0)), now),
            [Effect::ArmNote]
        );
        flow.event(event(1, Step::Finished), now);
        assert!(flow.tick(now + DEVICE_WAIT));
        assert_eq!(flow.state(), &InstallState::RestartNeeded);
        assert_eq!(flow.presence(Presence::Present, now), [Effect::EnableMic]);

        // A later attempt arms it again.
        flow.presence(Presence::Absent, now);
        assert_eq!(flow.start(cable(), false), Some(Effect::Run(2)));
        assert_eq!(
            flow.event(event(2, Step::Exited(0)), now),
            [Effect::ArmNote]
        );
    }

    #[test]
    fn a_device_reached_while_untracked_arms_nothing() {
        let now = Instant::now();
        let mut flow = installing(now);
        flow.config_changed(target("Other Cable"), false);
        assert!(flow.presence(Presence::Present, now).is_empty());
        assert!(flow.event(event(1, Step::Exited(0)), now).is_empty());
        assert!(flow.event(event(1, Step::Finished), now).is_empty());
        flow.config_changed(cable(), false);
        assert!(flow.presence(Presence::Absent, now).is_empty());
        assert!(flow.presence(Presence::Present, now).is_empty());
        assert!(!flow.tick(now + DEVICE_WAIT));
        assert_eq!(flow.state(), &offer(OfferNote::None));
    }

    #[test]
    fn no_device_within_the_wait_needs_a_restart() {
        let mut rig = Rig::new("flow-restart");
        rig.install(&clean_pack(), false);
        let until = rig.now + DEVICE_WAIT;
        rig.presence(Presence::Absent);
        assert!(!rig.flow.tick(until - Duration::from_millis(1)));
        assert_eq!(rig.flow.state(), &InstallState::WaitingForDevice { until });
        // The expiry has no effects: the note was armed at the exit.
        assert!(rig.flow.tick(until));
        assert_eq!(rig.flow.state(), &InstallState::RestartNeeded);
        assert!(!rig.flow.tick(until), "expires once");
        assert_eq!(rig.flow.next_due(), None);
        assert!(!rig.flow.fast_presence());
        assert!(!rig.flow.attempt_running());
        rig.presence(Presence::Absent);
        assert_eq!(rig.flow.state(), &InstallState::RestartNeeded);

        // The device showing up later still counts as installed, and the
        // intent still turns the mic on in this process.
        assert_eq!(rig.presence(Presence::Present), [Effect::EnableMic]);
        assert_eq!(rig.flow.state(), &InstallState::Installed { enable: None });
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
        assert_eq!(rig.presence(Presence::Present), [Effect::EnableMic]);
    }

    #[test]
    fn turning_the_mic_off_withdraws_the_intent() {
        let mut rig = Rig::new("flow-intent-off");
        rig.flow.config_changed(cable(), true);
        assert_eq!(rig.install(&clean_pack(), true), [Effect::ArmNote]);
        rig.flow.config_changed(cable(), false);
        assert!(rig.presence(Presence::Present).is_empty());
        assert_eq!(rig.flow.state(), &InstallState::Installed { enable: None });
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
        assert!(rig.presence(Presence::Present).is_empty());
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));
        assert!(!rig.flow.tick(rig.now + DEVICE_WAIT));
    }

    #[test]
    fn a_target_change_clears_a_failure_or_busy_note() {
        let now = Instant::now();
        let failed = |step: Step| {
            let mut flow = installing(now);
            flow.event(event(1, step), now);
            flow
        };
        for (step, note) in [
            (
                Step::Failed("no".to_owned()),
                OfferNote::Failed("no".to_owned()),
            ),
            (Step::Busy, OfferNote::AlreadyRunning),
        ] {
            // An unrelated config change keeps it.
            let mut flow = failed(step.clone());
            flow.config_changed(cable(), true);
            assert_eq!(flow.state(), &offer(note.clone()));
            // A target change clears it.
            let mut flow = failed(step);
            flow.config_changed(target("Other Cable"), false);
            assert_eq!(flow.state(), &offer(OfferNote::None), "{note:?}");
        }
        // The startup cleanup's busy note too.
        let mut flow = InstallFlow::new();
        flow.config_changed(cable(), false);
        flow.event(event(CLEANUP_ATTEMPT, Step::Busy), now);
        flow.config_changed(target("Other Cable"), false);
        assert_eq!(flow.state(), &offer(OfferNote::None));
    }

    #[test]
    fn a_target_change_clears_the_restart_note() {
        let mut rig = Rig::new("flow-target-restart");
        rig.install(&clean_pack(), false);
        assert!(rig.flow.tick(rig.now + DEVICE_WAIT));
        assert_eq!(rig.flow.state(), &InstallState::RestartNeeded);
        rig.flow.config_changed(target("Other Cable"), false);
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));
        assert!(rig.presence(Presence::Present).is_empty());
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
            flow.presence(Presence::Absent, now);
            assert_eq!(flow.start(cable(), false), Some(Effect::Run(1)));
            flow.event(event(1, Step::AwaitingApproval), now);
            flow.event(event(1, Step::Installing), now);
            flow.config_changed(other.clone(), false);
            // The setup still runs, and the window still shows it.
            assert_eq!(
                flow.state(),
                &InstallState::Installing {
                    slow_at: now + SETUP_SLOW_AFTER
                }
            );
            assert!(flow.attempt_running());
            assert!(flow.presence(presence, now).is_empty());
            assert!(flow.event(event(1, Step::Exited(0)), now).is_empty());
            assert_eq!(flow.state(), &offer(OfferNote::None), "{presence:?}");
            assert!(flow.event(event(1, Step::Finished), now).is_empty());
            assert!(!flow.attempt_running());
            assert!(!flow.tick(now + DEVICE_WAIT));
            assert!(flow.presence(Presence::Present, now).is_empty());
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
                flow.presence(Presence::Absent, now);
                flow.start(cable(), false);
                flow.config_changed(other.clone(), false);
                if presence_first {
                    flow.presence(Presence::Present, now);
                }
                assert!(flow.event(event(1, step.clone()), now).is_empty());
                if !presence_first {
                    assert!(flow.presence(Presence::Present, now).is_empty());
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
        assert_eq!(rig.install(&clean_pack(), true), [Effect::ArmNote]);
        assert!(rig.presence(Presence::Present).is_empty());
        assert_eq!(rig.flow.state(), &InstallState::Installed { enable: None });
    }

    #[test]
    fn the_intent_of_a_failed_attempt_is_dropped() {
        let mut flow = InstallFlow::new();
        let now = Instant::now();
        flow.config_changed(cable(), false);
        flow.start(cable(), false);
        flow.event(event(1, Step::Cancelled), now);
        flow.presence(Presence::Present, now);
        assert_eq!(flow.state(), &offer(OfferNote::None));
    }

    #[test]
    fn a_failed_enable_is_recorded_while_the_install_reads_installed() {
        let mut rig = Rig::new("flow-enable-failed");
        rig.install(&clean_pack(), false);
        rig.presence(Presence::Present);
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
        rig.presence(Presence::Present);
        rig.presence(Presence::Unknown);
        assert!(matches!(rig.flow.state(), InstallState::Installed { .. }));
        rig.presence(Presence::Absent);
        assert_eq!(rig.flow.state(), &offer(OfferNote::None));
    }
}
