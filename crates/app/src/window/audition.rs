//! Auditioning a row's sound from the main window.
//!
//! The sound plays in a child process, `sound-babound play --output-only`,
//! which uses the default output only and never the virtual mic, at the
//! committed master gain times the row's own gain ([`AuditionVolume`],
//! passed as `--master-gain` and `--gain`, fixed when it starts). The pure
//! [`Auditions`] controller keeps at most one audition running, keyed by
//! the row's [`SoundId`]; a [`AuditionSpawner`] starts the child
//! ([`ProcessAudition`] in production, a fake in tests). Removing the row,
//! reloading the config (every id is then stale) and Stop all (from the
//! tray or its hotkey) stop it, and the row's button reads Play again.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use crate::config::{ResolveError, SoundSource};
use crate::lang::Lang;
use crate::sound_list::SoundId;
use crate::text::Text;

/// How much of the child's stderr is kept for the failure message.
const STDERR_KEEP: usize = 8 * 1024;

/// How often the waiter thread checks whether the child has exited.
const WAIT_POLL: Duration = Duration::from_millis(10);

/// The argument for `play` that plays a resolved `source`: `builtin:<name>`
/// for a built-in, otherwise the file's (absolute) path.
pub fn source_target(source: &SoundSource) -> OsString {
    match source {
        SoundSource::Builtin(entry) => OsString::from(entry.path),
        SoundSource::File(path) => path.clone().into_os_string(),
    }
}

/// The volume an audition plays at: the engine plays it at
/// `master × gain`, as it does for the tray's and the hotkeys' plays.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AuditionVolume {
    /// The committed `master_gain` (the "Sounds" volume).
    pub master: f32,
    /// The row's own `gain`.
    pub gain: f32,
}

/// How an audition's child ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitReport {
    pub success: bool,
    /// The exit status as text, or why waiting for the child failed (the
    /// io error's text).
    pub status: Result<String, String>,
    /// The tail of the child's stderr.
    pub stderr: String,
}

/// Why an audition did not start. Each holds the io or OS error's text.
/// Its `Display` is the English text; the window renders
/// [`SpawnError::text`] in its language, with the detail as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnError {
    /// The app's own executable was not found.
    NoExecutable(String),
    /// The child process did not start.
    Start(String),
    /// The thread that waits for the child did not start.
    Waiter(String),
}

impl SpawnError {
    /// The error as a UI text.
    pub fn text(&self) -> Text {
        match self {
            SpawnError::NoExecutable(detail) => Text::AuditionNoExecutable {
                detail: detail.clone(),
            },
            SpawnError::Start(detail) => Text::AuditionStart {
                detail: detail.clone(),
            },
            SpawnError::Waiter(detail) => Text::AuditionWaiter {
                detail: detail.clone(),
            },
        }
    }
}

impl std::fmt::Display for SpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text().render(Lang::En))
    }
}

impl std::error::Error for SpawnError {}

/// Why the row's Play button played nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditionError {
    /// The row's path does not resolve.
    CannotPlay { name: String, reason: ResolveError },
    /// The audition did not start.
    Spawn(SpawnError),
}

impl AuditionError {
    /// The error as a UI text.
    pub fn text(&self) -> Text {
        match self {
            AuditionError::CannotPlay { name, reason } => Text::AuditionCannotPlay {
                name: name.clone(),
                reason: Box::new(reason.text()),
            },
            AuditionError::Spawn(err) => err.text(),
        }
    }
}

impl std::fmt::Display for AuditionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text().render(Lang::En))
    }
}

/// Why an audition that started failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditionFailure {
    /// The child's own message, extracted from its stderr: shown as it is.
    Child(String),
    /// The child said nothing: its exit status.
    NoOutput { status: String },
    /// Waiting for the child failed: the io error's text.
    Wait { detail: String },
}

impl AuditionFailure {
    /// The failure in `lang`: the child's message as it is, the app's own
    /// wording around a status or a detail translated.
    pub fn render(&self, lang: Lang) -> String {
        match self {
            AuditionFailure::Child(message) => message.clone(),
            AuditionFailure::NoOutput { status } => Text::AuditionNoOutput {
                status: status.clone(),
            }
            .render(lang),
            AuditionFailure::Wait { detail } => Text::AuditionWait {
                detail: detail.clone(),
            }
            .render(lang),
        }
    }
}

impl std::fmt::Display for AuditionFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.render(Lang::En))
    }
}

/// What to show for a failed audition: from the last `Error:` line to the
/// end, joined into one line; otherwise the last non-empty line; otherwise
/// the exit status, or why waiting for the child failed. The backtrace
/// hint a Rust panic ends with is skipped, so a panic shows its message.
/// The child is the CLI, whose messages are English whatever the window's
/// language, so the extraction does not depend on it.
pub fn failure_of(stderr: &str, status: &Result<String, String>) -> AuditionFailure {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("note: run with `RUST_BACKTRACE"))
        .collect();
    if let Some(start) = lines.iter().rposition(|line| line.starts_with("Error:")) {
        return AuditionFailure::Child(lines[start..].join(" "));
    }
    match (lines.last(), status) {
        (Some(line), _) => AuditionFailure::Child((*line).to_string()),
        (None, Ok(status)) => AuditionFailure::NoOutput {
            status: status.clone(),
        },
        (None, Err(detail)) => AuditionFailure::Wait {
            detail: detail.clone(),
        },
    }
}

/// A running audition's child.
pub trait RunningAudition {
    /// Kills the child and reaps it, before returning. Harmless once it has
    /// exited.
    fn kill(&mut self);
}

/// Starts auditions.
pub trait AuditionSpawner {
    /// Starts `play --output-only` for `target` at `volume`. Once the
    /// child has exited, the spawner reports `(id, ExitReport)` (in
    /// production on a channel the window drains); a failed spawn reports
    /// nothing.
    fn spawn(
        &mut self,
        id: u64,
        target: &OsStr,
        volume: AuditionVolume,
    ) -> Result<Box<dyn RunningAudition>, SpawnError>;
}

struct Current {
    id: u64,
    sound: SoundId,
    child: Box<dyn RunningAudition>,
}

/// At most one audition at a time. Pure: the child is started by `S`.
pub struct Auditions<S> {
    spawner: S,
    next_id: u64,
    current: Option<Current>,
}

impl<S: AuditionSpawner> Auditions<S> {
    pub fn new(spawner: S) -> Auditions<S> {
        Auditions {
            spawner,
            next_id: 0,
            current: None,
        }
    }

    /// The spawner, for the view's tests.
    #[cfg(test)]
    pub fn spawner(&self) -> &S {
        &self.spawner
    }

    /// The sound whose row's button reads "Stop".
    pub fn playing(&self) -> Option<SoundId> {
        self.current.as_ref().map(|current| current.sound)
    }

    /// Stops the current audition, then plays `target` for `sound` at
    /// `volume`. A failed spawn leaves nothing playing.
    pub fn play(
        &mut self,
        sound: SoundId,
        target: &OsStr,
        volume: AuditionVolume,
    ) -> Result<(), SpawnError> {
        self.stop();
        let id = self.next_id;
        self.next_id += 1;
        let child = self.spawner.spawn(id, target, volume)?;
        self.current = Some(Current { id, sound, child });
        Ok(())
    }

    /// The row's Play/Stop button: stops `sound` if it is playing,
    /// otherwise plays its resolved `source` at `volume` (stopping another
    /// row). Returns the message to show when the sound cannot be played;
    /// nothing is spawned for a source that did not resolve.
    pub fn toggle(
        &mut self,
        sound: SoundId,
        name: &str,
        source: &Result<SoundSource, ResolveError>,
        volume: AuditionVolume,
    ) -> Result<(), AuditionError> {
        if self.playing() == Some(sound) {
            self.stop();
            return Ok(());
        }
        let source = source
            .as_ref()
            .map_err(|reason| AuditionError::CannotPlay {
                name: name.to_owned(),
                reason: reason.clone(),
            })?;
        self.play(sound, &source_target(source), volume)
            .map_err(AuditionError::Spawn)
    }

    /// Kills the current audition, if any.
    pub fn stop(&mut self) {
        if let Some(mut current) = self.current.take() {
            current.child.kill();
        }
    }

    /// The child of audition `id` has exited. Clears the current audition
    /// when the id matches and returns the message for a failure; a stale
    /// id (an audition already killed or replaced) is ignored.
    pub fn exited(&mut self, id: u64, report: ExitReport) -> Option<AuditionFailure> {
        if self.current.as_ref().is_none_or(|current| current.id != id) {
            return None;
        }
        self.current = None;
        (!report.success).then(|| failure_of(&report.stderr, &report.status))
    }

    /// Stop all (from the tray or its hotkey) stops the audition too.
    pub fn stop_all(&mut self) {
        self.stop();
    }

    /// `sound`'s row was removed: stops its audition; another one keeps
    /// playing.
    pub fn sound_removed(&mut self, sound: SoundId) {
        if self.playing() == Some(sound) {
            self.stop();
        }
    }

    /// The config was reloaded: every id is stale, so the audition stops.
    pub fn invalidate(&mut self) {
        self.stop();
    }
}

/// Called on the waiter thread after it has sent an exit report, to wake
/// the window.
pub type Repaint = Arc<dyn Fn() + Send + Sync>;

/// Spawns `play --output-only` processes and a waiter thread per child.
pub struct ProcessAudition {
    /// Builds the command for a target and a volume (in production, this
    /// executable with `play --output-only --master-gain <m> --gain <g> --
    /// <target>`).
    command: fn(&OsStr, AuditionVolume) -> Result<Command, SpawnError>,
    exits: Sender<(u64, ExitReport)>,
    repaint: Repaint,
}

impl ProcessAudition {
    /// A spawner that sends `(id, report)` on `exits` when a child has
    /// exited and then calls `repaint`.
    pub fn new(exits: Sender<(u64, ExitReport)>, repaint: Repaint) -> ProcessAudition {
        ProcessAudition {
            command: audition_command,
            exits,
            repaint,
        }
    }
}

/// This executable with `play --output-only --master-gain <m> --gain <g>
/// -- <target>`, the gains in their shortest round-trip text.
fn audition_command(target: &OsStr, volume: AuditionVolume) -> Result<Command, SpawnError> {
    let exe = std::env::current_exe().map_err(|err| SpawnError::NoExecutable(err.to_string()))?;
    let mut command = Command::new(exe);
    command
        .args(["play", "--output-only", "--master-gain"])
        .arg(volume.master.to_string())
        .arg("--gain")
        .arg(volume.gain.to_string())
        .arg("--")
        .arg(target);
    Ok(command)
}

/// The shared child of one audition: the waiter thread polls it, `kill`
/// kills it, and neither holds the lock while it blocks.
struct ProcessHandle {
    child: Arc<Mutex<Child>>,
}

impl RunningAudition for ProcessHandle {
    fn kill(&mut self) {
        let mut child = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        // An already exited child is fine for `kill`; `wait` reaps it.
        if let Err(err) = child.kill() {
            tracing::debug!("cannot kill the audition: {err}");
        }
        let _ = child.wait();
    }
}

impl Drop for ProcessHandle {
    /// A backstop: a handle that is dropped never leaves a child playing.
    fn drop(&mut self) {
        self.kill();
    }
}

impl AuditionSpawner for ProcessAudition {
    fn spawn(
        &mut self,
        id: u64,
        target: &OsStr,
        volume: AuditionVolume,
    ) -> Result<Box<dyn RunningAudition>, SpawnError> {
        let mut command = (self.command)(target, volume)?;
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| SpawnError::Start(err.to_string()))?;
        let stderr = child.stderr.take();
        let child = Arc::new(Mutex::new(child));
        let mut handle = ProcessHandle {
            child: Arc::clone(&child),
        };
        let exits = self.exits.clone();
        let repaint = Arc::clone(&self.repaint);
        let waiter = thread::Builder::new()
            .name("audition-waiter".to_string())
            .spawn(move || {
                let tail = stderr.map(read_tail).unwrap_or_default();
                let report = wait_for_exit(&child, &tail);
                // The window may be gone already.
                if exits.send((id, report)).is_ok() {
                    repaint();
                }
            });
        if let Err(err) = waiter {
            handle.kill();
            return Err(SpawnError::Waiter(err.to_string()));
        }
        Ok(Box::new(handle))
    }
}

/// Reads `source` to the end and returns the last [`STDERR_KEEP`] bytes
/// as text.
fn read_tail(mut source: impl Read) -> String {
    let mut kept: Vec<u8> = Vec::new();
    let mut buffer = [0u8; 1024];
    loop {
        match source.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                kept.extend_from_slice(&buffer[..n]);
                if kept.len() > STDERR_KEEP {
                    kept.drain(..kept.len() - STDERR_KEEP);
                }
            }
        }
    }
    String::from_utf8_lossy(&kept).into_owned()
}

/// Waits for the child to exit without holding its lock while it runs,
/// so that `kill` can always take it.
fn wait_for_exit(child: &Mutex<Child>, stderr: &str) -> ExitReport {
    loop {
        let polled = child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .try_wait();
        match polled {
            Ok(Some(status)) => {
                return ExitReport {
                    success: status.success(),
                    status: Ok(status.to_string()),
                    stderr: stderr.to_string(),
                };
            }
            Ok(None) => thread::sleep(WAIT_POLL),
            Err(err) => {
                return ExitReport {
                    success: false,
                    status: Err(err.to_string()),
                    stderr: stderr.to_string(),
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::Path;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Instant;

    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Event {
        Spawn(u64, OsString),
        Kill(u64),
    }

    /// The volume most tests play at.
    const V: AuditionVolume = AuditionVolume {
        master: 1.0,
        gain: 1.0,
    };

    #[derive(Default, Clone)]
    struct FakeSpawner {
        events: Rc<RefCell<Vec<Event>>>,
        /// The volume of every spawn, in order.
        volumes: Rc<RefCell<Vec<AuditionVolume>>>,
        fail: Rc<RefCell<bool>>,
    }

    struct FakeChild {
        id: u64,
        events: Rc<RefCell<Vec<Event>>>,
    }

    impl RunningAudition for FakeChild {
        fn kill(&mut self) {
            self.events.borrow_mut().push(Event::Kill(self.id));
        }
    }

    impl AuditionSpawner for FakeSpawner {
        fn spawn(
            &mut self,
            id: u64,
            target: &OsStr,
            volume: AuditionVolume,
        ) -> Result<Box<dyn RunningAudition>, SpawnError> {
            if *self.fail.borrow() {
                return Err(SpawnError::Start("no such program".to_owned()));
            }
            self.volumes.borrow_mut().push(volume);
            self.events
                .borrow_mut()
                .push(Event::Spawn(id, target.to_os_string()));
            Ok(Box::new(FakeChild {
                id,
                events: Rc::clone(&self.events),
            }))
        }
    }

    fn auditions() -> (Auditions<FakeSpawner>, FakeSpawner) {
        let spawner = FakeSpawner::default();
        (Auditions::new(spawner.clone()), spawner)
    }

    fn ok() -> ExitReport {
        ExitReport {
            success: true,
            status: Ok("exit status: 0".into()),
            stderr: String::new(),
        }
    }

    fn failed(stderr: &str) -> ExitReport {
        ExitReport {
            success: false,
            status: Ok("exit status: 1".into()),
            stderr: stderr.into(),
        }
    }

    #[test]
    fn play_starts_the_row_with_the_target() {
        let (mut auditions, spawner) = auditions();
        assert_eq!(auditions.playing(), None);
        auditions
            .play(SoundId(2), OsStr::new("builtin:airhorn"), V)
            .unwrap();
        assert_eq!(auditions.playing(), Some(SoundId(2)));
        assert_eq!(
            *spawner.events.borrow(),
            [Event::Spawn(0, "builtin:airhorn".into())]
        );
    }

    #[test]
    fn stop_kills_the_child() {
        let (mut auditions, spawner) = auditions();
        auditions.play(SoundId(0), OsStr::new("a"), V).unwrap();
        auditions.stop();
        assert_eq!(auditions.playing(), None);
        assert_eq!(spawner.events.borrow().last(), Some(&Event::Kill(0)));
        // Nothing left to stop.
        auditions.stop();
        assert_eq!(spawner.events.borrow().len(), 2);
    }

    #[test]
    fn switching_rows_kills_the_first_before_spawning_the_second() {
        let (mut auditions, spawner) = auditions();
        auditions.play(SoundId(0), OsStr::new("a"), V).unwrap();
        auditions.play(SoundId(3), OsStr::new("b"), V).unwrap();
        assert_eq!(auditions.playing(), Some(SoundId(3)));
        assert_eq!(
            *spawner.events.borrow(),
            [
                Event::Spawn(0, "a".into()),
                Event::Kill(0),
                Event::Spawn(1, "b".into()),
            ]
        );
    }

    #[test]
    fn an_observed_exit_clears_playing_and_reports_failures() {
        let (mut auditions, _) = auditions();
        auditions.play(SoundId(1), OsStr::new("a"), V).unwrap();
        assert_eq!(auditions.exited(0, ok()), None);
        assert_eq!(auditions.playing(), None);

        auditions.play(SoundId(1), OsStr::new("a"), V).unwrap();
        let message = auditions
            .exited(1, failed("Error: cannot decode\nCaused by: bad\n"))
            .unwrap();
        assert_eq!(
            message,
            AuditionFailure::Child("Error: cannot decode Caused by: bad".to_owned())
        );
        assert_eq!(auditions.playing(), None);
    }

    #[test]
    fn a_stale_exit_after_a_kill_is_ignored() {
        let (mut auditions, _) = auditions();
        auditions.play(SoundId(0), OsStr::new("a"), V).unwrap();
        auditions.stop();
        assert_eq!(auditions.exited(0, failed("Error: killed")), None);
        // A stale exit does not clear a newer audition either.
        auditions.play(SoundId(1), OsStr::new("b"), V).unwrap();
        assert_eq!(auditions.exited(0, failed("Error: old")), None);
        assert_eq!(auditions.playing(), Some(SoundId(1)));
    }

    #[test]
    fn a_failed_spawn_leaves_nothing_playing() {
        let (mut auditions, spawner) = auditions();
        auditions.play(SoundId(0), OsStr::new("a"), V).unwrap();
        *spawner.fail.borrow_mut() = true;
        let err = auditions.play(SoundId(1), OsStr::new("b"), V).unwrap_err();
        assert_eq!(err, SpawnError::Start("no such program".to_owned()));
        assert_eq!(auditions.playing(), None);
        // The old child was killed before the spawn was tried.
        assert_eq!(spawner.events.borrow().last(), Some(&Event::Kill(0)));
    }

    #[test]
    fn removing_a_sound_stops_only_its_audition() {
        let (mut auditions, spawner) = auditions();
        auditions.play(SoundId(2), OsStr::new("a"), V).unwrap();
        // Another sound's removal leaves it playing, under the same id.
        auditions.sound_removed(SoundId(3));
        auditions.sound_removed(SoundId(0));
        assert_eq!(auditions.playing(), Some(SoundId(2)));
        auditions.sound_removed(SoundId(2));
        assert_eq!(auditions.playing(), None);
        assert_eq!(spawner.events.borrow().last(), Some(&Event::Kill(0)));
        // With nothing playing, a removal changes nothing.
        auditions.sound_removed(SoundId(2));
        assert_eq!(spawner.events.borrow().len(), 2);
        // A late exit of the stopped audition is stale.
        assert_eq!(auditions.exited(0, failed("Error: killed")), None);
    }

    #[test]
    fn stop_all_stops_the_audition_and_the_row_reads_play_again() {
        let (mut auditions, spawner) = auditions();
        auditions.play(SoundId(4), OsStr::new("a"), V).unwrap();
        auditions.stop_all();
        assert_eq!(auditions.playing(), None);
        assert_eq!(
            *spawner.events.borrow(),
            [Event::Spawn(0, "a".into()), Event::Kill(0)]
        );
        assert_eq!(auditions.exited(0, failed("Error: killed")), None);
        // Nothing playing: Stop all kills nothing more.
        auditions.stop_all();
        assert_eq!(spawner.events.borrow().len(), 2);
    }

    #[test]
    fn a_reload_invalidates_the_audition() {
        let (mut auditions, spawner) = auditions();
        auditions.play(SoundId(1), OsStr::new("a"), V).unwrap();
        auditions.invalidate();
        assert_eq!(auditions.playing(), None);
        assert_eq!(spawner.events.borrow().last(), Some(&Event::Kill(0)));
    }

    #[test]
    fn stop_kills_the_running_child() {
        let (mut auditions, spawner) = auditions();
        auditions.play(SoundId(0), OsStr::new("a"), V).unwrap();
        auditions.stop();
        assert_eq!(auditions.playing(), None);
        assert_eq!(spawner.events.borrow().last(), Some(&Event::Kill(0)));
        assert_eq!(spawner.events.borrow().len(), 2);
    }

    fn resolved(path: &str, dir: &Path) -> Result<SoundSource, ResolveError> {
        SoundSource::resolve(path, dir)
    }

    #[test]
    fn toggle_plays_a_row_and_stops_it_on_the_second_click() {
        let (mut auditions, spawner) = auditions();
        let dir = std::env::temp_dir().join("cfg");
        let source = resolved("sounds/a.wav", &dir);
        auditions.toggle(SoundId(1), "Mine", &source, V).unwrap();
        assert_eq!(auditions.playing(), Some(SoundId(1)));
        auditions.toggle(SoundId(1), "Mine", &source, V).unwrap();
        assert_eq!(auditions.playing(), None);
        assert_eq!(
            *spawner.events.borrow(),
            [
                Event::Spawn(0, dir.join("sounds/a.wav").into_os_string()),
                Event::Kill(0),
            ]
        );
    }

    #[test]
    fn toggle_on_another_row_switches_to_it() {
        let (mut auditions, spawner) = auditions();
        let dir = Path::new("/cfg");
        let airhorn = resolved("builtin:airhorn", dir);
        let ding = resolved("builtin:ding", dir);
        auditions.toggle(SoundId(0), "A", &airhorn, V).unwrap();
        auditions.toggle(SoundId(2), "B", &ding, V).unwrap();
        assert_eq!(auditions.playing(), Some(SoundId(2)));
        assert_eq!(
            *spawner.events.borrow(),
            [
                Event::Spawn(0, "builtin:airhorn".into()),
                Event::Kill(0),
                Event::Spawn(1, "builtin:ding".into()),
            ]
        );
    }

    #[test]
    fn toggle_spawns_at_the_master_and_the_row_gain() {
        let (mut auditions, spawner) = auditions();
        let source = resolved("builtin:airhorn", Path::new("/cfg"));
        let volume = AuditionVolume {
            master: 0.8,
            gain: 0.7,
        };
        auditions.toggle(SoundId(0), "A", &source, volume).unwrap();
        let quiet = AuditionVolume {
            master: 0.0,
            gain: 3.5,
        };
        auditions.toggle(SoundId(1), "B", &source, quiet).unwrap();
        assert_eq!(*spawner.volumes.borrow(), [volume, quiet]);
    }

    #[test]
    fn toggle_names_the_row_when_its_path_does_not_resolve() {
        let (mut auditions, spawner) = auditions();
        let source = resolved("builtin:nope", Path::new("/cfg"));
        let err = auditions
            .toggle(SoundId(0), "Horn", &source, V)
            .unwrap_err();
        assert_eq!(
            err,
            AuditionError::CannotPlay {
                name: "Horn".to_owned(),
                reason: ResolveError::UnknownBuiltin {
                    raw: "builtin:nope".to_owned()
                },
            }
        );
        let english = "cannot play \"Horn\": unknown built-in sound \"builtin:nope\"; available: \
             builtin:demo, builtin:rimshot, builtin:airhorn, builtin:drumroll, builtin:crickets, \
             builtin:applause, builtin:sad-trombone, builtin:bell, builtin:buzzer, builtin:ding, \
             builtin:boing, builtin:laugh, builtin:slide-whistle";
        assert_eq!(err.to_string(), english);
        assert_eq!(err.text().render(Lang::En), english);
        assert_eq!(
            err.text().render(Lang::Ru),
            "не удалось воспроизвести «Horn»: неизвестный встроенный звук \"builtin:nope\"; \
             доступны: builtin:demo, builtin:rimshot, builtin:airhorn, builtin:drumroll, \
             builtin:crickets, builtin:applause, builtin:sad-trombone, builtin:bell, \
             builtin:buzzer, builtin:ding, builtin:boing, builtin:laugh, builtin:slide-whistle"
        );
        let empty = AuditionError::CannotPlay {
            name: "Horn".to_owned(),
            reason: ResolveError::EmptyPath,
        };
        assert_eq!(empty.to_string(), "cannot play \"Horn\": path is empty");
        assert_eq!(
            empty.text().render(Lang::Ru),
            "не удалось воспроизвести «Horn»: путь пуст"
        );
        assert_eq!(auditions.playing(), None);
        assert!(spawner.events.borrow().is_empty());
    }

    #[test]
    fn toggle_reports_a_failed_spawn() {
        let (mut auditions, spawner) = auditions();
        *spawner.fail.borrow_mut() = true;
        let source = resolved("builtin:airhorn", Path::new("/cfg"));
        let err = auditions.toggle(SoundId(0), "A", &source, V).unwrap_err();
        assert_eq!(
            err,
            AuditionError::Spawn(SpawnError::Start("no such program".to_owned()))
        );
        assert_eq!(
            err.to_string(),
            "cannot start the audition: no such program"
        );
        assert_eq!(auditions.playing(), None);
    }

    /// The `play` argument for a row's stored path, resolved against
    /// `config_dir` the way the tray resolves it.
    fn audition_target(row_path: &str, config_dir: &Path) -> Result<OsString, ResolveError> {
        SoundSource::resolve(row_path, config_dir).map(|source| source_target(&source))
    }

    #[test]
    fn target_of_a_builtin_is_its_path_whatever_the_case() {
        let dir = Path::new("/cfg");
        assert_eq!(
            audition_target("builtin:airhorn", dir),
            Ok(OsString::from("builtin:airhorn"))
        );
        assert_eq!(
            audition_target(" BUILTIN:AirHorn ", dir),
            Ok(OsString::from("builtin:airhorn"))
        );
    }

    #[test]
    fn target_of_a_file_is_absolute() {
        let dir = std::env::temp_dir().join("cfg");
        assert_eq!(
            audition_target("sounds/a.wav", &dir),
            Ok(dir.join("sounds/a.wav").into_os_string())
        );
        let abs = std::env::temp_dir().join("x.wav");
        assert_eq!(
            audition_target(abs.to_str().unwrap(), &dir),
            Ok(abs.clone().into_os_string())
        );
    }

    #[test]
    fn target_errors_for_an_unknown_built_in_and_an_empty_path() {
        let dir = Path::new("/cfg");
        let err = audition_target("builtin:nope", dir)
            .unwrap_err()
            .to_string();
        assert!(err.contains("builtin:nope") && err.contains("builtin:airhorn"));
        assert!(audition_target("  ", dir).is_err());
    }

    /// The failure for `stderr` and an exit `status`, rendered in `lang`.
    fn failure_message(stderr: &str, status: &str, lang: Lang) -> String {
        failure_of(stderr, &Ok(status.to_owned())).render(lang)
    }

    #[test]
    fn failure_message_takes_the_last_error_line_to_the_end() {
        let stderr = "INFO starting\nError: cannot load \"x\"\n\nCaused by:\n  no such file\n";
        let two = "Error: first\nError: second\nCaused by: why\n";
        // The child's message is shown as it is, whatever the language.
        for lang in [Lang::En, Lang::Ru] {
            assert_eq!(
                failure_message(stderr, "exit status: 1", lang),
                "Error: cannot load \"x\" Caused by: no such file"
            );
            assert_eq!(
                failure_message(two, "s", lang),
                "Error: second Caused by: why"
            );
        }
        assert_eq!(
            failure_of(two, &Ok("s".to_owned())),
            AuditionFailure::Child("Error: second Caused by: why".to_owned())
        );
    }

    #[test]
    fn failure_message_falls_back_to_the_last_line_then_the_status() {
        for lang in [Lang::En, Lang::Ru] {
            assert_eq!(
                failure_message("a\n\nsomething broke\n\n", "exit status: 1", lang),
                "something broke"
            );
        }
        assert_eq!(
            failure_message("  \n", "exit status: 101", Lang::En),
            "the sound did not play (exit status: 101)"
        );
        assert_eq!(
            failure_message("", "signal: 9 (SIGKILL)", Lang::En),
            "the sound did not play (signal: 9 (SIGKILL))"
        );
        assert_eq!(
            failure_message("  \n", "exit status: 101", Lang::Ru),
            "звук не воспроизвёлся (exit status: 101)"
        );
        let empty = failure_of("", &Ok("exit status: 101".to_owned()));
        assert_eq!(
            empty,
            AuditionFailure::NoOutput {
                status: "exit status: 101".to_owned()
            }
        );
        assert_eq!(
            empty.to_string(),
            "the sound did not play (exit status: 101)"
        );
    }

    #[test]
    fn a_failed_wait_says_so_in_both_languages() {
        let wait = failure_of("", &Err("broken pipe".to_owned()));
        assert_eq!(
            wait,
            AuditionFailure::Wait {
                detail: "broken pipe".to_owned()
            }
        );
        // Today's text: the status held "cannot wait for the audition: …".
        assert_eq!(
            wait.to_string(),
            "the sound did not play (cannot wait for the audition: broken pipe)"
        );
        assert_eq!(wait.render(Lang::En), wait.to_string());
        assert_eq!(
            wait.render(Lang::Ru),
            "звук не воспроизвёлся (не удалось дождаться прослушивания: broken pipe)"
        );
        // The child's own words still win over the failed wait.
        assert_eq!(
            failure_of("Error: no device\n", &Err("broken pipe".to_owned())),
            AuditionFailure::Child("Error: no device".to_owned())
        );
    }

    #[test]
    fn every_spawn_error_reads_as_today_and_in_russian() {
        let cases = [
            (
                SpawnError::NoExecutable("gone".to_owned()),
                "cannot find the app's executable: gone",
                "не удалось найти исполняемый файл приложения: gone",
            ),
            (
                SpawnError::Start("denied".to_owned()),
                "cannot start the audition: denied",
                "не удалось запустить прослушивание: denied",
            ),
            (
                SpawnError::Waiter("no threads".to_owned()),
                "cannot start the audition waiter thread: no threads",
                "не удалось запустить поток ожидания прослушивания: no threads",
            ),
        ];
        for (err, en, ru) in cases {
            assert_eq!(err.to_string(), en);
            assert_eq!(err.text().render(Lang::En), en);
            assert_eq!(err.text().render(Lang::Ru), ru);
            let audition = AuditionError::Spawn(err);
            assert_eq!(audition.to_string(), en);
            assert_eq!(audition.text().render(Lang::Ru), ru);
        }
    }

    #[test]
    fn failure_message_of_a_panic_is_its_message_not_the_backtrace_hint() {
        let stderr = "thread 'main' panicked at src/cli.rs:1:2:\nindex out of bounds\n\
                      note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n";
        for lang in [Lang::En, Lang::Ru] {
            assert_eq!(
                failure_message(stderr, "exit status: 101", lang),
                "index out of bounds"
            );
        }
    }

    #[test]
    fn read_tail_keeps_only_the_last_bytes() {
        let long = "x".repeat(STDERR_KEEP * 2) + "end";
        let tail = read_tail(long.as_bytes());
        assert_eq!(tail.len(), STDERR_KEEP);
        assert!(tail.ends_with("end"));
        assert_eq!(read_tail("short".as_bytes()), "short");
    }

    /// Runs this test binary listing no test: a harmless process that exits
    /// at once and prints nothing.
    fn quiet_child(_target: &OsStr, _volume: AuditionVolume) -> Result<Command, SpawnError> {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--list", "--exact", "no-such-test"]);
        Ok(command)
    }

    fn missing_program(_target: &OsStr, _volume: AuditionVolume) -> Result<Command, SpawnError> {
        Ok(Command::new("/nonexistent/sound-babound-audition-test"))
    }

    type Reports = mpsc::Receiver<(u64, ExitReport)>;

    fn process_audition(
        command: fn(&OsStr, AuditionVolume) -> Result<Command, SpawnError>,
    ) -> (ProcessAudition, Reports, Arc<AtomicUsize>) {
        let (send, receive) = mpsc::channel();
        let repaints = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&repaints);
        let spawner = ProcessAudition {
            command,
            exits: send,
            repaint: Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }),
        };
        (spawner, receive, repaints)
    }

    #[test]
    fn the_process_audition_reports_the_exit_once() {
        let (mut spawner, reports, repaints) = process_audition(quiet_child);
        let mut child = spawner.spawn(7, OsStr::new("ignored"), V).unwrap();
        let (id, report) = reports
            .recv_timeout(Duration::from_secs(10))
            .expect("the exit was never reported");
        assert_eq!(id, 7);
        assert!(report.success, "{report:?}");
        // The repaint comes right after the report was sent.
        let deadline = Instant::now() + Duration::from_secs(10);
        while repaints.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline, "no repaint was asked for");
            thread::sleep(Duration::from_millis(5));
        }
        // The waiter has ended: it reports once.
        thread::sleep(Duration::from_millis(100));
        assert!(reports.try_recv().is_err());
        assert_eq!(repaints.load(Ordering::SeqCst), 1);
        // Kill after the exit is harmless, also twice.
        child.kill();
        child.kill();
    }

    #[test]
    fn a_missing_program_fails_to_spawn_and_reports_nothing() {
        let (mut spawner, reports, repaints) = process_audition(missing_program);
        let Err(err) = spawner.spawn(0, OsStr::new("x"), V) else {
            panic!("the spawn should fail");
        };
        let io = Command::new("/nonexistent/sound-babound-audition-test")
            .spawn()
            .unwrap_err();
        assert_eq!(err, SpawnError::Start(io.to_string()));
        assert_eq!(err.to_string(), format!("cannot start the audition: {io}"));
        drop(spawner);
        // The sender is gone with the spawner: nothing was ever sent.
        assert!(reports.recv_timeout(Duration::from_secs(5)).is_err());
        assert_eq!(repaints.load(Ordering::SeqCst), 0);
    }

    /// A harmless child that keeps running until it is killed.
    #[cfg(unix)]
    fn long_child(_target: &OsStr, _volume: AuditionVolume) -> Result<Command, SpawnError> {
        let mut command = Command::new("sleep");
        command.arg("30");
        Ok(command)
    }

    /// Asserts that the killed child's exit arrives soon, as a failure.
    #[cfg(unix)]
    fn assert_killed_report(reports: &Reports, id: u64) {
        let (reported, report) = reports
            .recv_timeout(Duration::from_secs(5))
            .expect("the killed child's exit was never reported");
        assert_eq!(reported, id);
        assert!(!report.success, "{report:?}");
    }

    #[cfg(unix)]
    #[test]
    fn kill_ends_a_running_child_at_once() {
        let (mut spawner, reports, _) = process_audition(long_child);
        let mut child = spawner.spawn(3, OsStr::new("ignored"), V).unwrap();
        // Still running: nothing reported yet.
        assert!(reports.recv_timeout(Duration::from_millis(100)).is_err());
        let started = Instant::now();
        child.kill();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_killed_report(&reports, 3);
    }

    #[cfg(unix)]
    #[test]
    fn dropping_the_handle_kills_a_running_child() {
        let (mut spawner, reports, _) = process_audition(long_child);
        let child = spawner.spawn(4, OsStr::new("ignored"), V).unwrap();
        drop(child);
        assert_killed_report(&reports, 4);
    }

    #[test]
    fn the_production_command_plays_on_the_output_only_at_the_volume() {
        let volume = AuditionVolume {
            master: 0.8,
            gain: 0.7,
        };
        let command = audition_command(OsStr::new("builtin:airhorn"), volume).unwrap();
        assert_eq!(command.get_program(), std::env::current_exe().unwrap());
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(
            args,
            [
                "play",
                "--output-only",
                "--master-gain",
                "0.8",
                "--gain",
                "0.7",
                "--",
                "builtin:airhorn"
            ]
        );
    }

    #[test]
    fn the_cli_reads_the_command_back_as_an_output_only_play_at_the_volume() {
        use clap::Parser;

        use crate::cli::{Cli, Command as CliCommand};

        let volume = AuditionVolume {
            master: 0.8,
            gain: 1.0 / 3.0,
        };
        let command = audition_command(OsStr::new("-x.wav"), volume).unwrap();
        let args = std::iter::once(OsString::from("sound-babound"))
            .chain(command.get_args().map(OsStr::to_os_string));
        let cli = Cli::try_parse_from(args).unwrap();
        assert_eq!(
            cli.command,
            Some(CliCommand::Play {
                file: Some("-x.wav".into()),
                output_only: true,
                master_gain: Some(0.8),
                gain: 1.0 / 3.0,
            })
        );
    }

    #[test]
    fn the_command_writes_the_gains_in_their_shortest_round_trip_text() {
        let volume = AuditionVolume {
            master: 1.0,
            gain: 1.0 / 3.0,
        };
        let command = audition_command(OsStr::new("-x.wav"), volume).unwrap();
        let args: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_str().unwrap().to_string())
            .collect();
        let dashes = args.iter().position(|arg| arg == "--").unwrap();
        // Both flags come before `--`, so a target starting with a dash
        // stays the target.
        let master = args.iter().position(|arg| arg == "--master-gain").unwrap();
        let gain = args.iter().position(|arg| arg == "--gain").unwrap();
        assert!(master < dashes && gain < dashes, "{args:?}");
        assert_eq!(args[master + 1], "1");
        let text = &args[gain + 1];
        assert_eq!(*text, "0.33333334");
        assert_eq!(text.parse::<f32>().unwrap(), 1.0_f32 / 3.0);
        assert_eq!(args.last().map(String::as_str), Some("-x.wav"));
    }
}
