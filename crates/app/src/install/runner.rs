//! One install attempt, over [`InstallerOs`], on its own thread.
//!
//! [`run_attempt`] runs [`attempt`] on a detached thread: take the machine
//! lock, remove the directories earlier attempts left behind, extract the
//! pack into a fresh private directory with a random name, lock and verify
//! it, start the pinned setup program elevated (the prompt owned by the
//! window the [`ElevationOwner`] names right then), wait for it, then clean
//! up.
//! Each step is reported as an [`InstallEvent`] for the pure
//! [`InstallFlow`](super::flow::InstallFlow). Nothing is launched unless the
//! extraction verified, and a failure before the launch always removes the
//! directory.
//!
//! The thread is never joined: quitting the app while the setup runs leaves
//! the thread waiting, and the handles and the machine lock go with the
//! process. [`cleanup_leftovers`], run once at startup, removes what such an
//! attempt left, or reports [`Step::Busy`] while its setup still runs.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::archive::{self, ExtractError, Limits};
use super::fail::FailReason;
use super::os_error::OsError;
use super::pin::Pin;
use super::{ElevationOwner, InstallerOs, LaunchError, RemoveOutcome};

/// The attempt number [`cleanup_leftovers`] reports under; the flow numbers
/// its attempts from 1.
pub const CLEANUP_ATTEMPT: u64 = 0;

/// The prefix of every attempt directory's name under the work root.
pub const ATTEMPT_PREFIX: &str = "attempt-";

/// One step of an attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Another install holds the machine lock, or an earlier attempt's
    /// directory is still in use (its setup still runs). Ends the attempt.
    Busy,
    /// The attempt failed, with the reason. Ends the attempt; nothing was
    /// launched unless it came after [`Step::Installing`].
    Failed(FailReason),
    /// The pack verified; the elevation (UAC) prompt is about to show.
    AwaitingApproval,
    /// The user dismissed the elevation prompt. Ends the attempt.
    Cancelled,
    /// The setup program runs.
    Installing,
    /// The setup program exited with this code.
    Exited(u32),
    /// The attempt cleaned up and released the machine lock. Ends the
    /// attempt after [`Step::Exited`].
    Finished,
}

impl Step {
    /// Whether this step ends the attempt (nothing follows it).
    pub fn ends_attempt(&self) -> bool {
        matches!(
            self,
            Step::Busy | Step::Failed(_) | Step::Cancelled | Step::Finished
        )
    }
}

/// A step of attempt `attempt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallEvent {
    pub attempt: u64,
    pub step: Step,
}

/// Runs [`attempt`] on a new, detached thread. An error means the thread
/// could not be spawned (nothing ran, nothing was sent): the caller reports
/// the attempt as failed.
pub fn run_attempt<P, F>(
    os: Box<dyn InstallerOs>,
    pack: P,
    pin: Pin,
    owner: ElevationOwner,
    attempt_number: u64,
    send: F,
) -> std::io::Result<()>
where
    P: AsRef<[u8]> + Send + 'static,
    F: Fn(InstallEvent) + Send + 'static,
{
    std::thread::Builder::new()
        .name("vbcable-install".to_owned())
        .spawn(move || {
            attempt(
                os.as_ref(),
                pack.as_ref(),
                &pin,
                &owner,
                attempt_number,
                &send,
            )
        })
        .map(drop)
}

/// Runs [`cleanup`] on a new, detached thread (once, at startup).
pub fn cleanup_leftovers<F>(os: Box<dyn InstallerOs>, send: F) -> std::io::Result<()>
where
    F: Fn(InstallEvent) + Send + 'static,
{
    std::thread::Builder::new()
        .name("vbcable-cleanup".to_owned())
        .spawn(move || cleanup(os.as_ref(), &send))
        .map(drop)
}

/// Removes the attempt directories an earlier run left behind, under the
/// machine lock. Sends [`Step::Busy`] (as [`CLEANUP_ATTEMPT`]) when another
/// install holds the lock or a directory is still in use; otherwise sends
/// nothing.
pub fn cleanup(os: &dyn InstallerOs, send: &dyn Fn(InstallEvent)) {
    let report = |step| {
        send(InstallEvent {
            attempt: CLEANUP_ATTEMPT,
            step,
        })
    };
    let _lock = match os.lock_machine() {
        Ok(Some(lock)) => lock,
        Ok(None) => return report(Step::Busy),
        Err(e) => {
            tracing::warn!("cannot take the VB-CABLE install lock: {e}");
            return;
        }
    };
    match remove_leftovers(os) {
        Ok(Leftovers::Removed) => {}
        Ok(Leftovers::InUse) => report(Step::Busy),
        Err(e) => tracing::warn!("cannot clean up earlier VB-CABLE install attempts: {e}"),
    }
}

/// One whole attempt, inline. Every attempt sends exactly one step that
/// [ends](Step::ends_attempt) it, last. The prompt's owner is read from
/// `owner` after [`Step::AwaitingApproval`] is reported, right before the
/// launch: the window may have been hidden or recreated since the click.
pub fn attempt(
    os: &dyn InstallerOs,
    pack: &[u8],
    pin: &Pin,
    owner: &ElevationOwner,
    attempt: u64,
    send: &dyn Fn(InstallEvent),
) {
    let report = |step| send(InstallEvent { attempt, step });

    let lock = match os.lock_machine() {
        Ok(Some(lock)) => lock,
        Ok(None) => return report(Step::Busy),
        Err(e) => return report(Step::Failed(FailReason::Lock(e))),
    };
    match remove_leftovers(os) {
        Ok(Leftovers::Removed) => {}
        Ok(Leftovers::InUse) => return report(Step::Busy),
        Err(e) => return report(Step::Failed(FailReason::Cleanup(e))),
    }

    let dir = match os.work_root() {
        Ok(root) => root.join(attempt_dir_name()),
        Err(e) => return report(Step::Failed(FailReason::NoFolder(e))),
    };
    if let Err(e) = os.create_private_dir(&dir) {
        // Not ours: never remove it.
        return report(Step::Failed(FailReason::CreateFolder(e)));
    }
    let verified = archive::extract(os, pack, &dir, Limits::PACK)
        .and_then(|entries| archive::lock_and_verify(os, pack, &dir, &entries, &pin.setup_x64));
    let verified = match verified {
        Ok(verified) => verified,
        Err(e) => {
            remove_attempt_dir(os, &dir);
            return report(Step::Failed(pack_failure(e)));
        }
    };

    report(Step::AwaitingApproval);
    let running =
        match os.launch_elevated(&verified.setup, &pin.install_args, &dir, owner.current()) {
            Ok(running) => running,
            Err(error) => {
                drop(verified);
                remove_attempt_dir(os, &dir);
                return report(match error {
                    LaunchError::Cancelled => Step::Cancelled,
                    LaunchError::Other(reason) => Step::Failed(FailReason::Launch(reason)),
                });
            }
        };
    report(Step::Installing);
    let exited = running.wait();
    if let Ok(code) = exited {
        report(Step::Exited(code));
    }
    drop(verified);
    remove_attempt_dir(os, &dir);
    drop(lock);
    report(match exited {
        Ok(_) => Step::Finished,
        Err(e) => Step::Failed(FailReason::LostTrack(e)),
    });
}

/// Why the extraction or the verification failed: the pack's own error,
/// or the OS's.
fn pack_failure(error: ExtractError) -> FailReason {
    match error {
        ExtractError::Pack(pack) => FailReason::Pack(pack),
        ExtractError::Os(os) => FailReason::Extract(os),
    }
}

enum Leftovers {
    Removed,
    InUse,
}

/// Removes every attempt directory under the work root. A directory that
/// cannot be removed for another reason is logged and skipped: the next
/// attempt uses a fresh name anyway.
fn remove_leftovers(os: &dyn InstallerOs) -> Result<Leftovers, OsError> {
    let mut outcome = Leftovers::Removed;
    for dir in attempt_dirs(&os.work_root()?)? {
        match os.remove_dir(&dir) {
            RemoveOutcome::Removed => {}
            RemoveOutcome::InUse => outcome = Leftovers::InUse,
            RemoveOutcome::Failed(reason) => tracing::warn!(
                "cannot remove the earlier install folder {}: {reason}",
                dir.display()
            ),
        }
    }
    Ok(outcome)
}

/// The attempt directories under `root` (none if `root` does not exist),
/// sorted. A link is never one. Its failures are bare OS errors.
fn attempt_dirs(root: &Path) -> Result<Vec<PathBuf>, OsError> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(OsError::os(e)),
    };
    let mut dirs = Vec::new();
    for entry in entries {
        let entry = entry.map_err(OsError::os)?;
        let is_attempt = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(ATTEMPT_PREFIX));
        if is_attempt && entry.file_type().map_err(OsError::os)?.is_dir() {
            dirs.push(entry.path());
        }
    }
    dirs.sort();
    Ok(dirs)
}

fn remove_attempt_dir(os: &dyn InstallerOs, dir: &Path) {
    match os.remove_dir(dir) {
        RemoveOutcome::Removed => {}
        RemoveOutcome::InUse => tracing::warn!(
            "the install folder {} is still in use; the next start removes it",
            dir.display()
        ),
        RemoveOutcome::Failed(reason) => tracing::warn!(
            "cannot remove the install folder {}: {reason}",
            dir.display()
        ),
    }
}

/// A fresh attempt directory name: the prefix and 64 random bits (from the
/// standard library's randomly keyed hasher, over the time and the pid), so
/// nobody can create it in advance.
fn attempt_dir_name() -> String {
    let mut hasher = RandomState::new().build_hasher();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    hasher.write_u128(nanos);
    hasher.write_u32(std::process::id());
    format!("{ATTEMPT_PREFIX}{:016x}", hasher.finish())
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::*;
    use crate::install::fake::{FakeOs, Launch, SETUP, clean_pack, pack_of, test_pin, wait_until};
    use crate::test_support::TempDir;

    /// Runs one attempt inline and gives its steps.
    fn steps(os: &FakeOs, pack: &[u8], number: u64) -> Vec<Step> {
        let events = Mutex::new(Vec::new());
        attempt(
            os,
            pack,
            &test_pin(),
            &ElevationOwner::new(),
            number,
            &|e: InstallEvent| {
                assert_eq!(e.attempt, number);
                events.lock().unwrap().push(e.step);
            },
        );
        events.into_inner().unwrap()
    }

    fn attempt_dirs_of(os: &FakeOs) -> Vec<PathBuf> {
        attempt_dirs(&os.work_root().unwrap()).unwrap()
    }

    fn failed(steps: &[Step]) -> String {
        match steps {
            [Step::Failed(reason)] => reason.to_string(),
            other => panic!("not a single failure: {other:?}"),
        }
    }

    /// A work root that cannot be listed fails the attempt with the bare
    /// OS error, before anything is created or launched; the startup
    /// cleanup only logs it.
    #[test]
    fn an_unreadable_work_root_fails_the_cleanup_with_the_bare_os_error() {
        use crate::install::os_error::OsStep;
        use crate::lang::Lang;

        let tmp = TempDir::new("runner-root-file");
        let os = FakeOs::new(tmp.path());
        let root = os.work_root().unwrap();
        std::fs::remove_dir(&root).unwrap();
        std::fs::write(&root, b"not a directory").unwrap();

        let steps = steps(&os, &clean_pack(), 1);
        let [Step::Failed(FailReason::Cleanup(error))] = steps.as_slice() else {
            panic!("not a cleanup failure: {steps:?}");
        };
        assert_eq!(error.what, OsStep::Os);
        let os_text = error.os.clone().expect("the OS's text");
        assert!(!os_text.is_empty());
        let reason = FailReason::Cleanup(error.clone());
        assert_eq!(
            reason.to_string(),
            format!("cannot clean up an earlier attempt: {os_text}")
        );
        assert_eq!(
            reason.text().render(Lang::Ru),
            format!("не удалось убрать следы прошлой попытки: {os_text}")
        );
        assert!(os.launches().is_empty());
        assert!(!os.machine_locked());

        let events = Mutex::new(Vec::new());
        let logs = crate::test_support::capture_logs(|| {
            cleanup(&os, &|e: InstallEvent| events.lock().unwrap().push(e.step));
        });
        assert!(events.into_inner().unwrap().is_empty());
        assert_eq!(
            logs,
            [format!(
                "WARN cannot clean up earlier VB-CABLE install attempts: {os_text}"
            )]
        );
    }

    #[test]
    fn a_clean_attempt_launches_the_pinned_setup_and_cleans_up() {
        let tmp = TempDir::new("runner-happy");
        let os = FakeOs::new(tmp.path());
        os.set_launch(Launch::Exits(0));
        let steps = steps(&os, &clean_pack(), 1);
        assert_eq!(
            steps,
            [
                Step::AwaitingApproval,
                Step::Installing,
                Step::Exited(0),
                Step::Finished
            ]
        );
        let launches = os.launches();
        assert_eq!(launches.len(), 1);
        let (exe, args, dir) = &launches[0];
        assert_eq!(exe, &dir.join(SETUP));
        assert_eq!(args, "-i -h");
        assert_eq!(dir.parent().unwrap(), os.work_root().unwrap());
        let name = dir.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with(ATTEMPT_PREFIX), "{name}");
        assert_eq!(name.len(), ATTEMPT_PREFIX.len() + 16);
        assert!(!dir.exists());
        assert_eq!(os.removed(), std::slice::from_ref(dir));
        assert!(!os.machine_locked());
        assert_eq!(os.locked_dirs()[0], *dir);
    }

    #[test]
    fn a_non_zero_exit_is_reported_then_cleaned_up() {
        let tmp = TempDir::new("runner-exit");
        let os = FakeOs::new(tmp.path());
        os.set_launch(Launch::Exits(5));
        assert_eq!(
            steps(&os, &clean_pack(), 2),
            [
                Step::AwaitingApproval,
                Step::Installing,
                Step::Exited(5),
                Step::Finished
            ]
        );
        assert!(attempt_dirs_of(&os).is_empty());
        assert!(!os.machine_locked());
    }

    #[test]
    fn a_busy_machine_lock_launches_nothing() {
        let tmp = TempDir::new("runner-busy");
        let os = FakeOs::new(tmp.path());
        os.set_machine_busy(true);
        assert_eq!(steps(&os, &clean_pack(), 1), [Step::Busy]);
        assert!(os.launches().is_empty());
        assert!(attempt_dirs_of(&os).is_empty());
    }

    #[test]
    fn a_folder_that_is_not_ours_is_never_removed() {
        let tmp = TempDir::new("runner-taken");
        let os = FakeOs::new(tmp.path());
        os.set_dir_taken(true);
        let steps = steps(&os, &clean_pack(), 1);
        assert!(
            matches!(steps.as_slice(), [Step::Failed(reason)] if reason.to_string().contains("cannot create")),
            "{steps:?}"
        );
        assert!(os.launches().is_empty());
        assert!(os.removed().is_empty());
        let dirs = attempt_dirs_of(&os);
        assert_eq!(dirs.len(), 1);
        assert!(dirs[0].join("theirs").exists());
        assert!(!os.machine_locked());
    }

    #[test]
    fn a_leftover_in_use_launches_nothing() {
        let tmp = TempDir::new("runner-leftover");
        let os = FakeOs::new(tmp.path());
        let leftover = os.work_root().unwrap().join("attempt-0000000000000001");
        std::fs::create_dir(&leftover).unwrap();
        os.set_in_use(&leftover, true);
        assert_eq!(steps(&os, &clean_pack(), 1), [Step::Busy]);
        assert!(os.launches().is_empty());
        assert_eq!(attempt_dirs_of(&os), std::slice::from_ref(&leftover));
        assert!(!os.machine_locked());

        // Once it is free, the next attempt removes it and goes on.
        os.set_in_use(&leftover, false);
        assert_eq!(steps(&os, &clean_pack(), 2).last(), Some(&Step::Finished));
        assert!(!leftover.exists());
        assert_eq!(os.launches().len(), 1);
    }

    #[test]
    fn leftovers_are_removed_but_other_entries_are_kept() {
        let tmp = TempDir::new("runner-leftovers");
        let os = FakeOs::new(tmp.path());
        let root = os.work_root().unwrap();
        let leftover = root.join("attempt-00000000000000aa");
        std::fs::create_dir(&leftover).unwrap();
        std::fs::write(leftover.join("x"), b"1").unwrap();
        let other = root.join("keep");
        std::fs::create_dir(&other).unwrap();
        let file = root.join("attempt-file");
        std::fs::write(&file, b"1").unwrap();
        assert_eq!(steps(&os, &clean_pack(), 1).last(), Some(&Step::Finished));
        assert!(!leftover.exists());
        assert!(other.exists());
        assert!(file.exists());
    }

    #[test]
    fn an_extraction_failure_launches_nothing_and_removes_the_directory() {
        let tmp = TempDir::new("runner-extract");
        let os = FakeOs::new(tmp.path());
        let pack = pack_of(&[(SETUP, b"MZ"), ("../escape.txt", b"x")]);
        let steps = steps(&os, &pack, 1);
        assert!(failed(&steps).contains("escape.txt"), "{steps:?}");
        assert!(os.launches().is_empty());
        assert!(attempt_dirs_of(&os).is_empty());
        assert_eq!(os.removed().len(), 1);
        assert!(!os.machine_locked());
        assert!(!tmp.path().join("escape.txt").exists());
    }

    #[test]
    fn a_pack_that_is_not_a_zip_launches_nothing() {
        let tmp = TempDir::new("runner-notzip");
        let os = FakeOs::new(tmp.path());
        let steps = steps(&os, b"not a zip", 1);
        failed(&steps);
        assert!(os.launches().is_empty());
        assert!(attempt_dirs_of(&os).is_empty());
    }

    #[test]
    fn a_verification_failure_launches_nothing_and_removes_the_directory() {
        let tmp = TempDir::new("runner-verify");
        let os = FakeOs::new(tmp.path());
        os.before_lock(|dir| {
            let inf = dir.join("vbMmeCable64_win10.inf");
            if inf.exists() {
                std::fs::write(inf, b"[Swapped]").unwrap();
            }
        });
        let steps = steps(&os, &clean_pack(), 1);
        assert!(failed(&steps).contains("differs"), "{steps:?}");
        assert!(os.launches().is_empty());
        assert!(attempt_dirs_of(&os).is_empty());
        assert!(!os.machine_locked());
    }

    #[test]
    fn a_missing_setup_program_launches_nothing_and_removes_the_directory() {
        let tmp = TempDir::new("runner-nosetup");
        let os = FakeOs::new(tmp.path());
        let pack = pack_of(&[("VBCABLE_Setup.exe", b"MZ x86")]);
        let steps = steps(&os, &pack, 1);
        assert!(failed(&steps).contains(SETUP), "{steps:?}");
        assert!(os.launches().is_empty());
        assert!(attempt_dirs_of(&os).is_empty());
    }

    #[test]
    fn a_dismissed_prompt_is_cancelled_and_cleaned_up() {
        let tmp = TempDir::new("runner-cancel");
        let os = FakeOs::new(tmp.path());
        os.set_launch(Launch::Cancelled);
        assert_eq!(
            steps(&os, &clean_pack(), 1),
            [Step::AwaitingApproval, Step::Cancelled]
        );
        assert_eq!(os.launches().len(), 1);
        assert!(attempt_dirs_of(&os).is_empty());
        assert!(!os.machine_locked());
    }

    /// Runs one attempt inline with `owner` as the prompt's owner slot;
    /// `on_step` runs as each step is reported (as the shell would react to
    /// it), and the steps are given back.
    fn steps_with_owner(os: &FakeOs, owner: &ElevationOwner, on_step: impl Fn(&Step)) -> Vec<Step> {
        let events = Mutex::new(Vec::new());
        attempt(
            os,
            &clean_pack(),
            &test_pin(),
            owner,
            1,
            &|e: InstallEvent| {
                on_step(&e.step);
                events.lock().unwrap().push(e.step);
            },
        );
        events.into_inner().unwrap()
    }

    #[test]
    fn the_prompt_owner_is_read_at_the_elevation_not_at_the_start() {
        let tmp = TempDir::new("runner-owner");
        let os = FakeOs::new(tmp.path());
        // The window at the click.
        let owner = ElevationOwner::new();
        owner.set(Some(0x100));
        // The window is recreated while the pack is verified: the slot
        // holds the new one once the approval is awaited.
        let shell_side = owner.clone();
        let steps = steps_with_owner(&os, &owner, |step| {
            if *step == Step::AwaitingApproval {
                shell_side.set(Some(0x200));
            }
        });
        assert_eq!(steps.last(), Some(&Step::Finished), "{steps:?}");
        assert_eq!(os.launch_owners(), [Some(0x200)]);
    }

    #[test]
    fn a_cleared_owner_slot_launches_without_an_owner() {
        let tmp = TempDir::new("runner-owner-cleared");
        let os = FakeOs::new(tmp.path());
        // The window is hidden after the click, before the elevation.
        let owner = ElevationOwner::new();
        owner.set(Some(0x100));
        let shell_side = owner.clone();
        steps_with_owner(&os, &owner, |step| {
            if *step == Step::AwaitingApproval {
                shell_side.set(None);
            }
        });
        // A slot never set (no window since the start) gives none either.
        steps_with_owner(&os, &ElevationOwner::new(), |_| {});
        assert_eq!(os.launch_owners(), [None, None]);
    }

    #[test]
    fn a_dismissed_prompt_with_an_owner_returns_the_flow_to_the_plain_offer() {
        use crate::config::DeviceTarget;
        use crate::install::flow::{Effect, InstallFlow, InstallState, OfferNote};
        use crate::presence::Presence;

        let tmp = TempDir::new("runner-owner-cancel");
        let os = FakeOs::new(tmp.path());
        os.set_launch(Launch::Cancelled);
        let target = DeviceTarget {
            pattern: "CABLE Input".to_owned(),
            prefer: None,
            explicit: false,
        };
        let now = std::time::Instant::now();
        let mut flow = InstallFlow::new();
        flow.config_changed(target.clone(), false);
        flow.presence(Presence::Absent, now);
        assert_eq!(flow.start(target, false), Some(Effect::Run(1)));

        let owner = ElevationOwner::new();
        owner.set(Some(0x300));
        let steps = steps_with_owner(&os, &owner, |_| {});
        assert_eq!(steps, [Step::AwaitingApproval, Step::Cancelled]);
        assert_eq!(os.launch_owners(), [Some(0x300)]);
        assert!(attempt_dirs_of(&os).is_empty());
        assert!(!os.machine_locked());

        for step in steps {
            assert!(
                flow.event(InstallEvent { attempt: 1, step }, now)
                    .is_empty()
            );
        }
        assert_eq!(
            flow.state(),
            &InstallState::Offer {
                note: OfferNote::None
            }
        );
        assert!(!flow.attempt_running());
    }

    #[test]
    fn a_failed_launch_is_a_failure_and_cleaned_up() {
        let tmp = TempDir::new("runner-launchfail");
        let os = FakeOs::new(tmp.path());
        os.set_launch(Launch::Fails(OsError::os("access denied")));
        let steps = steps(&os, &clean_pack(), 1);
        assert_eq!(steps[0], Step::AwaitingApproval);
        assert!(failed(&steps[1..]).contains("access denied"), "{steps:?}");
        assert!(attempt_dirs_of(&os).is_empty());
        assert!(!os.machine_locked());
    }

    #[test]
    fn a_lost_setup_is_a_failure_and_cleaned_up() {
        let tmp = TempDir::new("runner-lost");
        let os = FakeOs::new(tmp.path());
        let (exit, recv) = mpsc::channel();
        drop(exit);
        os.set_launch(Launch::WaitsFor(recv));
        let steps = steps(&os, &clean_pack(), 1);
        assert_eq!(steps[..2], [Step::AwaitingApproval, Step::Installing]);
        failed(&steps[2..]);
        assert!(attempt_dirs_of(&os).is_empty());
        assert!(!os.machine_locked());
    }

    #[test]
    fn every_attempt_ends_with_exactly_one_final_step() {
        for launch in [
            Launch::Exits(0),
            Launch::Exits(1),
            Launch::Cancelled,
            Launch::Fails(OsError::os("no")),
        ] {
            let tmp = TempDir::new("runner-final");
            let os = FakeOs::new(tmp.path());
            os.set_launch(launch);
            let steps = steps(&os, &clean_pack(), 1);
            let ends: Vec<_> = steps.iter().filter(|s| s.ends_attempt()).collect();
            assert_eq!(ends.len(), 1, "{steps:?}");
            assert!(steps.last().unwrap().ends_attempt());
        }
    }

    #[test]
    fn attempt_names_differ() {
        let a = attempt_dir_name();
        let b = attempt_dir_name();
        assert_ne!(a, b);
    }

    #[test]
    fn quitting_during_an_install_leaves_the_runner_waiting() {
        let tmp = TempDir::new("runner-quit");
        let os = FakeOs::new(tmp.path());
        let (exit, recv) = mpsc::channel();
        os.set_launch(Launch::WaitsFor(recv));
        let (events, steps) = mpsc::channel();
        run_attempt(
            Box::new(os.clone()),
            clean_pack(),
            test_pin(),
            ElevationOwner::new(),
            1,
            move |e| {
                let _ = events.send(e.step);
            },
        )
        .unwrap();
        let timeout = Duration::from_secs(10);
        assert_eq!(steps.recv_timeout(timeout), Ok(Step::AwaitingApproval));
        assert_eq!(steps.recv_timeout(timeout), Ok(Step::Installing));
        // The app quits: nothing waits for the runner, which still holds the
        // machine lock and the directory while the setup runs.
        drop(steps);
        assert!(os.machine_locked());
        let dir = os.launches()[0].2.clone();
        assert!(dir.exists());

        // The next start is a new process: its machine lock is free (the old
        // one went with the old process), but the directory is in use.
        let next = FakeOs::new(tmp.path());
        next.set_in_use(&dir, true);
        let reported = Arc::new(Mutex::new(Vec::new()));
        let sink = reported.clone();
        cleanup(&next, &move |e: InstallEvent| sink.lock().unwrap().push(e));
        assert_eq!(
            *reported.lock().unwrap(),
            [InstallEvent {
                attempt: CLEANUP_ATTEMPT,
                step: Step::Busy
            }]
        );
        assert!(dir.exists());

        // Once the setup is gone, the cleanup removes the directory.
        next.set_in_use(&dir, false);
        reported.lock().unwrap().clear();
        cleanup(&next, &|e: InstallEvent| reported.lock().unwrap().push(e));
        assert!(reported.lock().unwrap().is_empty());
        assert!(!dir.exists());

        // Let the old runner end (its sends go nowhere).
        exit.send(0).unwrap();
        wait_until(|| !os.machine_locked());
    }

    /// A setup that runs for long is waited for without a timeout: until it
    /// exits, the runner sends no final step and keeps the machine lock,
    /// the directory lock and the verified files, and removes nothing.
    #[test]
    fn a_long_setup_is_waited_for_with_everything_held() {
        let tmp = TempDir::new("runner-long");
        let os = FakeOs::new(tmp.path());
        let (exit, recv) = mpsc::channel();
        os.set_launch(Launch::WaitsFor(recv));
        let (events, steps) = mpsc::channel();
        run_attempt(
            Box::new(os.clone()),
            clean_pack(),
            test_pin(),
            ElevationOwner::new(),
            1,
            move |e| {
                let _ = events.send(e.step);
            },
        )
        .unwrap();
        let timeout = Duration::from_secs(10);
        assert_eq!(steps.recv_timeout(timeout), Ok(Step::AwaitingApproval));
        assert_eq!(steps.recv_timeout(timeout), Ok(Step::Installing));

        // Held: nothing more is sent, and nothing is released or removed.
        assert_eq!(
            steps.recv_timeout(Duration::from_millis(200)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        let dir = os.launches()[0].2.clone();
        assert!(os.machine_locked());
        assert!(os.held().contains(&dir), "{:?}", os.held());
        assert!(os.held().contains(&dir.join(SETUP)), "{:?}", os.held());
        assert!(os.removed().is_empty());
        assert!(dir.join(SETUP).exists());

        // Released: the exit and the end arrive, and the directory goes.
        exit.send(5).unwrap();
        assert_eq!(steps.recv_timeout(timeout), Ok(Step::Exited(5)));
        assert_eq!(steps.recv_timeout(timeout), Ok(Step::Finished));
        wait_until(|| !os.machine_locked());
        assert!(os.held().is_empty(), "{:?}", os.held());
        assert_eq!(os.removed(), std::slice::from_ref(&dir));
        assert!(!dir.exists());
    }

    /// The startup cleanup's warnings keep their English, through the
    /// typed errors' `Display`.
    #[test]
    fn the_startup_cleanup_warns_in_english() {
        use crate::install::fake::{Call, FAKE_OS_TEXT};
        use crate::install::os_error::OsStep;
        use crate::test_support::capture_logs;

        let tmp = TempDir::new("runner-cleanup-warn");
        let os = FakeOs::new(tmp.path());
        os.fail(
            Call::LockMachine,
            0,
            OsError::new(OsStep::CreateMutex, FAKE_OS_TEXT),
        );
        os.fail(Call::WorkRoot, 0, OsError::app(OsStep::NoLocalAppData));
        let sent = Mutex::new(Vec::new());
        let send = |e: InstallEvent| sent.lock().unwrap().push(e);
        assert_eq!(
            capture_logs(|| cleanup(&os, &send)),
            [
                "WARN cannot take the VB-CABLE install lock: cannot create the install mutex: \
              Access is denied. (os error 5)"
            ]
        );
        assert_eq!(
            capture_logs(|| cleanup(&os, &send)),
            ["WARN cannot clean up earlier VB-CABLE install attempts: \
              found no local app data directory"]
        );
        assert!(sent.lock().unwrap().is_empty());
        assert!(!os.machine_locked());
    }

    #[test]
    fn the_startup_cleanup_reports_a_busy_machine_lock() {
        let tmp = TempDir::new("runner-cleanup-busy");
        let os = FakeOs::new(tmp.path());
        os.set_machine_busy(true);
        let (events, received) = mpsc::channel();
        cleanup_leftovers(Box::new(os), move |e| {
            let _ = events.send(e);
        })
        .unwrap();
        assert_eq!(
            received.recv_timeout(Duration::from_secs(10)),
            Ok(InstallEvent {
                attempt: CLEANUP_ATTEMPT,
                step: Step::Busy
            })
        );
    }
}
