//! A fake [`InstallerOs`] for the tests, backed by a real directory (a
//! `TempDir`): files and directories are real, the locks and the elevated
//! launch are recorded.

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard};

use super::os_error::{OsError, OsStep};
use super::pin::Pin;
use super::{InstallerOs, LaunchError, LockedFile, RemoveOutcome, RunningInstaller};

/// The setup program's name in [`test_pin`] and [`clean_pack`].
pub const SETUP: &str = "VBCABLE_Setup_x64.exe";

/// An OS error's text for the tests' injected failures, as Windows words
/// one.
pub const FAKE_OS_TEXT: &str = "Access is denied. (os error 5)";

/// The OS text of creating a directory that is already there, as Windows
/// words it.
pub const ALREADY_EXISTS_TEXT: &str =
    "Cannot create a file when that file already exists. (os error 183)";

/// A call of the fake an injected failure can hit ([`FakeOs::fail`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Call {
    LockMachine,
    WorkRoot,
    CreatePrivateDir,
    WriteNew,
    OpenLocked,
    LockDir,
    LaunchElevated,
    /// [`RunningInstaller::wait`] of a launched setup.
    Wait,
}

/// A pin naming [`SETUP`] and `-i -h` (the runner never checks the length
/// and hash: the pack was checked when it was embedded).
pub fn test_pin() -> Pin {
    Pin {
        url: "https://example.invalid/pack.zip".to_owned(),
        file: "pack.zip".to_owned(),
        version: "1".to_owned(),
        length: 0,
        sha256: [0; 32],
        setup_x64: SETUP.to_owned(),
        install_args: "-i -h".to_owned(),
    }
}

/// A zip of `files` (name, bytes), deflated, in order; a name's parent
/// directories are implied.
pub fn pack_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    use zip::write::{SimpleFileOptions, ZipWriter};
    let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in files {
        zip.start_file(*name, options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// A small pack with [`SETUP`], a companion file and a subdirectory.
pub fn clean_pack() -> Vec<u8> {
    pack_of(&[
        (SETUP, b"MZ setup program"),
        ("vbMmeCable64_win10.inf", b"[Version]"),
        ("x64/vbaudio_cable64_win10.sys", b"driver bytes"),
    ])
}

/// Waits (up to 10 s) until `done` holds; panics otherwise.
pub fn wait_until(mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !done() {
        assert!(
            std::time::Instant::now() < deadline,
            "condition not met in 10 s"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// What the next [`InstallerOs::launch_elevated`] does.
pub enum Launch {
    /// The setup starts and exits at once with this code.
    Exits(u32),
    /// The setup starts and exits with the code received here (blocking
    /// `wait` until then; a dropped sender fails the wait).
    WaitsFor(Receiver<u32>),
    /// The user dismisses the UAC prompt.
    Cancelled,
    /// The launch fails.
    Fails(OsError),
}

type Hook = Box<dyn FnMut(&Path) + Send>;

struct State {
    machine_busy: bool,
    launch: Launch,
    launches: Vec<(PathBuf, String, PathBuf)>,
    owners: Vec<Option<isize>>,
    in_use: HashSet<PathBuf>,
    before_lock: Option<Hook>,
    locked_dirs: Vec<PathBuf>,
    opened: Vec<PathBuf>,
    removed: Vec<PathBuf>,
    /// The paths of the directory locks and file handles still alive: a
    /// directory under one of them cannot be removed, as on Windows.
    held: Vec<PathBuf>,
    /// The attempt directory exists already (someone else's): creating it
    /// fails, and the directory is left there.
    dir_taken: bool,
    /// How many times each call ran.
    calls: HashMap<Call, usize>,
    /// The failures to give: the call and its number (from 0).
    failures: HashMap<(Call, usize), OsError>,
}

/// The fake. Clones share their state, so a test keeps one to inspect what
/// the code under test did with another.
#[derive(Clone)]
pub struct FakeOs {
    root: PathBuf,
    state: Arc<Mutex<State>>,
    machine_locked: Arc<AtomicBool>,
}

impl FakeOs {
    /// A fake whose work root is `<root>/work` (created here).
    pub fn new(root: &Path) -> FakeOs {
        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        FakeOs {
            root: work,
            state: Arc::new(Mutex::new(State {
                machine_busy: false,
                launch: Launch::Exits(0),
                launches: Vec::new(),
                owners: Vec::new(),
                in_use: HashSet::new(),
                before_lock: None,
                locked_dirs: Vec::new(),
                opened: Vec::new(),
                removed: Vec::new(),
                held: Vec::new(),
                dir_taken: false,
                calls: HashMap::new(),
                failures: HashMap::new(),
            })),
            machine_locked: Arc::new(AtomicBool::new(false)),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A lock or handle on `path`, alive until it drops.
    fn hold(&self, path: &Path) -> Hold {
        self.state().held.push(path.to_path_buf());
        Hold {
            state: self.state.clone(),
            path: path.to_path_buf(),
        }
    }

    /// Makes call number `nth` (from 0, counted over the fake's whole life
    /// and its clones) of `call` fail with `error`, as the Windows
    /// implementation's would, before it does anything.
    pub fn fail(&self, call: Call, nth: usize, error: OsError) {
        self.state().failures.insert((call, nth), error);
    }

    /// Counts a call of `call` and gives its injected failure, if any.
    fn injected(&self, call: Call) -> Result<(), OsError> {
        let mut state = self.state();
        let count = state.calls.entry(call).or_insert(0);
        let nth = *count;
        *count += 1;
        match state.failures.remove(&(call, nth)) {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Another install holds the machine lock.
    pub fn set_machine_busy(&self, busy: bool) {
        self.state().machine_busy = busy;
    }

    /// Whether a machine lock guard from this fake is alive.
    pub fn machine_locked(&self) -> bool {
        self.machine_locked.load(Ordering::SeqCst)
    }

    /// What the next launch does (later launches exit with 0).
    pub fn set_launch(&self, launch: Launch) {
        self.state().launch = launch;
    }

    /// Every launch: the program, its arguments and its directory.
    pub fn launches(&self) -> Vec<(PathBuf, String, PathBuf)> {
        self.state().launches.clone()
    }

    /// The window that owned each launch's prompt, in launch order.
    pub fn launch_owners(&self) -> Vec<Option<isize>> {
        self.state().owners.clone()
    }

    /// Marks a directory as in use (or free again) for `remove_dir`.
    /// Makes the next attempt directory someone else's: it is created
    /// behind the code's back, so the code's own create fails.
    pub fn set_dir_taken(&self, taken: bool) {
        self.state().dir_taken = taken;
    }

    pub fn set_in_use(&self, path: &Path, in_use: bool) {
        let mut state = self.state();
        if in_use {
            state.in_use.insert(path.to_path_buf());
        } else {
            state.in_use.remove(path);
        }
    }

    /// Runs `hook` with the directory at the start of every `lock_dir`, so
    /// a test can change a file between extraction and locking.
    pub fn before_lock(&self, hook: impl FnMut(&Path) + Send + 'static) {
        self.state().before_lock = Some(Box::new(hook));
    }

    /// The directories locked so far, in order.
    pub fn locked_dirs(&self) -> Vec<PathBuf> {
        self.state().locked_dirs.clone()
    }

    /// The files opened locked so far, in order.
    pub fn opened(&self) -> Vec<PathBuf> {
        self.state().opened.clone()
    }

    /// The directories removed so far, in order.
    pub fn removed(&self) -> Vec<PathBuf> {
        self.state().removed.clone()
    }

    /// The paths of the directory locks and file handles still alive.
    pub fn held(&self) -> Vec<PathBuf> {
        self.state().held.clone()
    }
}

/// A directory lock or a file handle of the fake: its path counts as held
/// until it drops.
struct Hold {
    state: Arc<Mutex<State>>,
    path: PathBuf,
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = state.held.iter().position(|held| *held == self.path) {
            state.held.remove(at);
        }
    }
}

/// A file opened by `open_locked`, held until it drops.
struct HeldFile {
    file: File,
    _hold: Hold,
}

impl std::io::Read for HeldFile {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.file.read(buf)
    }
}

impl std::io::Seek for HeldFile {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        self.file.seek(pos)
    }
}

struct MachineLock(Arc<AtomicBool>);

impl Drop for MachineLock {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

struct Running {
    os: FakeOs,
    exit: Option<Receiver<u32>>,
    code: u32,
}

impl RunningInstaller for Running {
    fn wait(self: Box<Self>) -> Result<u32, OsError> {
        self.os.injected(Call::Wait)?;
        match self.exit {
            Some(exit) => exit.recv().map_err(|e| OsError::new(OsStep::Wait, e)),
            None => Ok(self.code),
        }
    }
}

impl InstallerOs for FakeOs {
    fn lock_machine(&self) -> Result<Option<Box<dyn Send>>, OsError> {
        self.injected(Call::LockMachine)?;
        if self.state().machine_busy || self.machine_locked.swap(true, Ordering::SeqCst) {
            return Ok(None);
        }
        Ok(Some(Box::new(MachineLock(self.machine_locked.clone()))))
    }

    fn work_root(&self) -> Result<PathBuf, OsError> {
        self.injected(Call::WorkRoot)?;
        Ok(self.root.clone())
    }

    fn create_private_dir(&self, path: &Path) -> Result<(), OsError> {
        self.injected(Call::CreatePrivateDir)?;
        let create = |e| OsError::new(OsStep::Create(path.to_path_buf()), e);
        if self.state().dir_taken {
            std::fs::create_dir(path).map_err(create)?;
            std::fs::write(path.join("theirs"), b"not ours").map_err(create)?;
            return Err(create(std::io::Error::other(ALREADY_EXISTS_TEXT)));
        }
        std::fs::create_dir(path).map_err(create)
    }

    fn write_new(&self, path: &Path, bytes: &[u8]) -> Result<(), OsError> {
        self.injected(Call::WriteNew)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| OsError::new(OsStep::Create(path.to_path_buf()), e))?;
        file.write_all(bytes)
            .map_err(|e| OsError::new(OsStep::Write(path.to_path_buf()), e))
    }

    fn open_locked(&self, path: &Path) -> Result<Box<dyn LockedFile>, OsError> {
        self.injected(Call::OpenLocked)?;
        let file =
            File::open(path).map_err(|e| OsError::new(OsStep::Open(path.to_path_buf()), e))?;
        self.state().opened.push(path.to_path_buf());
        Ok(Box::new(HeldFile {
            file,
            _hold: self.hold(path),
        }))
    }

    fn lock_dir(&self, path: &Path) -> Result<Box<dyn Send>, OsError> {
        self.injected(Call::LockDir)?;
        // The hook runs without the state's lock, so it may use the fake.
        let hook = self.state().before_lock.take();
        if let Some(mut hook) = hook {
            hook(path);
            self.state().before_lock = Some(hook);
        }
        let metadata = std::fs::symlink_metadata(path)
            .map_err(|e| OsError::new(OsStep::Open(path.to_path_buf()), e))?;
        if !metadata.is_dir() {
            return Err(OsError::app(OsStep::NotPlainDir(path.to_path_buf())));
        }
        self.state().locked_dirs.push(path.to_path_buf());
        Ok(Box::new(self.hold(path)))
    }

    fn launch_elevated(
        &self,
        exe: &Path,
        args: &str,
        dir: &Path,
        owner: Option<isize>,
    ) -> Result<Box<dyn RunningInstaller>, LaunchError> {
        self.injected(Call::LaunchElevated)
            .map_err(LaunchError::Other)?;
        let mut state = self.state();
        state
            .launches
            .push((exe.to_path_buf(), args.to_owned(), dir.to_path_buf()));
        state.owners.push(owner);
        match std::mem::replace(&mut state.launch, Launch::Exits(0)) {
            Launch::Exits(code) => Ok(Box::new(Running {
                os: self.clone(),
                exit: None,
                code,
            })),
            Launch::WaitsFor(exit) => Ok(Box::new(Running {
                os: self.clone(),
                exit: Some(exit),
                code: 0,
            })),
            Launch::Cancelled => Err(LaunchError::Cancelled),
            Launch::Fails(error) => Err(LaunchError::Other(error)),
        }
    }

    fn remove_dir(&self, path: &Path) -> RemoveOutcome {
        let state = self.state();
        if state.in_use.contains(path) || state.held.iter().any(|held| held.starts_with(path)) {
            return RemoveOutcome::InUse;
        }
        drop(state);
        match std::fs::remove_dir_all(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return RemoveOutcome::Failed(e.to_string()),
        }
        self.state().removed.push(path.to_path_buf());
        RemoveOutcome::Removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    #[test]
    fn the_machine_lock_is_held_until_its_guard_drops() {
        let tmp = TempDir::new("fake-os-lock");
        let os = FakeOs::new(tmp.path());
        let guard = os.lock_machine().unwrap().unwrap();
        assert!(os.machine_locked());
        assert!(os.lock_machine().unwrap().is_none());
        drop(guard);
        assert!(!os.machine_locked());
        os.set_machine_busy(true);
        assert!(os.lock_machine().unwrap().is_none());
    }

    #[test]
    fn launches_follow_the_injected_outcome() {
        let tmp = TempDir::new("fake-os-launch");
        let os = FakeOs::new(tmp.path());
        let (exe, dir) = (Path::new("setup.exe"), tmp.path());
        os.set_launch(Launch::Cancelled);
        assert!(matches!(
            os.launch_elevated(exe, "-i", dir, None),
            Err(LaunchError::Cancelled)
        ));
        os.set_launch(Launch::Fails(OsError::os("no")));
        assert!(matches!(
            os.launch_elevated(exe, "-i", dir, None),
            Err(LaunchError::Other(reason)) if reason == OsError::os("no")
        ));
        os.set_launch(Launch::Exits(3));
        assert_eq!(
            os.launch_elevated(exe, "-i", dir, Some(42))
                .ok()
                .unwrap()
                .wait()
                .unwrap(),
            3
        );
        let (send, recv) = std::sync::mpsc::channel();
        os.set_launch(Launch::WaitsFor(recv));
        let running = os.launch_elevated(exe, "-i", dir, None).ok().unwrap();
        send.send(5).unwrap();
        assert_eq!(running.wait().unwrap(), 5);
        assert_eq!(os.launches().len(), 4);
        assert_eq!(os.launch_owners(), [None, None, Some(42), None]);
    }

    #[test]
    fn a_directory_in_use_is_not_removed() {
        let tmp = TempDir::new("fake-os-remove");
        let os = FakeOs::new(tmp.path());
        let dir = os.work_root().unwrap().join("attempt");
        os.create_private_dir(&dir).unwrap();
        assert!(os.create_private_dir(&dir).is_err());
        os.write_new(&dir.join("a"), b"1").unwrap();
        assert!(os.write_new(&dir.join("a"), b"2").is_err());
        os.set_in_use(&dir, true);
        assert_eq!(os.remove_dir(&dir), RemoveOutcome::InUse);
        assert!(dir.exists());
        os.set_in_use(&dir, false);
        assert_eq!(os.remove_dir(&dir), RemoveOutcome::Removed);
        assert!(!dir.exists());
        assert_eq!(os.removed(), [dir]);
    }

    #[test]
    fn a_held_lock_or_handle_keeps_its_directory() {
        let tmp = TempDir::new("fake-os-held");
        let os = FakeOs::new(tmp.path());
        let dir = os.work_root().unwrap().join("attempt");
        os.create_private_dir(&dir).unwrap();
        os.write_new(&dir.join("a"), b"1").unwrap();

        let lock = os.lock_dir(&dir).unwrap();
        assert_eq!(os.remove_dir(&dir), RemoveOutcome::InUse);
        drop(lock);
        let handle = os.open_locked(&dir.join("a")).unwrap();
        assert_eq!(os.remove_dir(&dir), RemoveOutcome::InUse);
        drop(handle);
        assert_eq!(os.remove_dir(&dir), RemoveOutcome::Removed);
        assert!(!dir.exists());
    }

    #[test]
    fn errors_have_the_production_types() {
        let tmp = TempDir::new("fake-os-errors");
        let os = FakeOs::new(tmp.path());
        let dir = os.work_root().unwrap().join("attempt");
        os.create_private_dir(&dir).unwrap();
        let err = os.create_private_dir(&dir).unwrap_err();
        assert_eq!(err.what, OsStep::Create(dir.clone()));
        assert!(err.os.is_some());
        os.write_new(&dir.join("a"), b"1").unwrap();
        let err = os.write_new(&dir.join("a"), b"2").unwrap_err();
        assert_eq!(err.what, OsStep::Create(dir.join("a")));
        let err = os.open_locked(&dir.join("missing")).err().unwrap();
        assert_eq!(err.what, OsStep::Open(dir.join("missing")));
        let err = os.lock_dir(&dir.join("a")).err().unwrap();
        assert_eq!(err, OsError::app(OsStep::NotPlainDir(dir.join("a"))));
        let err = os.lock_dir(&dir.join("missing")).err().unwrap();
        assert_eq!(err.what, OsStep::Open(dir.join("missing")));

        os.set_dir_taken(true);
        let taken = dir.join("taken");
        assert_eq!(
            os.create_private_dir(&taken).unwrap_err(),
            OsError::new(OsStep::Create(taken), ALREADY_EXISTS_TEXT)
        );

        let (exit, recv) = std::sync::mpsc::channel::<u32>();
        drop(exit);
        os.set_launch(Launch::WaitsFor(recv));
        let running = os
            .launch_elevated(Path::new("s.exe"), "", &dir, None)
            .ok()
            .unwrap();
        assert_eq!(running.wait().unwrap_err().what, OsStep::Wait);
    }

    #[test]
    fn an_injected_failure_hits_only_its_call_number() {
        let tmp = TempDir::new("fake-os-inject");
        let os = FakeOs::new(tmp.path());
        let failure = OsError::os(FAKE_OS_TEXT);
        os.fail(Call::WorkRoot, 1, failure.clone());
        assert!(os.work_root().is_ok());
        assert_eq!(os.work_root(), Err(failure.clone()));
        assert!(os.work_root().is_ok());

        os.fail(Call::LockMachine, 0, failure.clone());
        assert_eq!(os.lock_machine().err(), Some(failure.clone()));
        assert!(!os.machine_locked());

        os.fail(Call::LaunchElevated, 0, failure.clone());
        let (exe, dir) = (Path::new("setup.exe"), tmp.path());
        assert!(matches!(
            os.launch_elevated(exe, "-i", dir, None),
            Err(LaunchError::Other(e)) if e == failure
        ));
        assert!(os.launches().is_empty());

        os.fail(Call::Wait, 0, failure.clone());
        let running = os.launch_elevated(exe, "-i", dir, None).ok().unwrap();
        assert_eq!(running.wait(), Err(failure));
    }
}
