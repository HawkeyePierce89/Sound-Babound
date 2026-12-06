//! A fake [`InstallerOs`] for the tests, backed by a real directory (a
//! `TempDir`): files and directories are real, the locks and the elevated
//! launch are recorded.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard};

use super::pin::Pin;
use super::{InstallerOs, LaunchError, LockedFile, RemoveOutcome, RunningInstaller};

/// The setup program's name in [`test_pin`] and [`clean_pack`].
pub const SETUP: &str = "VBCABLE_Setup_x64.exe";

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
    Fails(String),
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

struct Running(Option<Receiver<u32>>, u32);

impl RunningInstaller for Running {
    fn wait(self: Box<Self>) -> anyhow::Result<u32> {
        match self.0 {
            Some(exit) => Ok(exit.recv()?),
            None => Ok(self.1),
        }
    }
}

impl InstallerOs for FakeOs {
    fn lock_machine(&self) -> anyhow::Result<Option<Box<dyn Send>>> {
        if self.state().machine_busy || self.machine_locked.swap(true, Ordering::SeqCst) {
            return Ok(None);
        }
        Ok(Some(Box::new(MachineLock(self.machine_locked.clone()))))
    }

    fn work_root(&self) -> anyhow::Result<PathBuf> {
        Ok(self.root.clone())
    }

    fn create_private_dir(&self, path: &Path) -> anyhow::Result<()> {
        if self.state().dir_taken {
            std::fs::create_dir(path)?;
            std::fs::write(path.join("theirs"), b"not ours")?;
            anyhow::bail!("{} already exists", path.display());
        }
        Ok(std::fs::create_dir(path)?)
    }

    fn write_new(&self, path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
        file.write_all(bytes)?;
        Ok(())
    }

    fn open_locked(&self, path: &Path) -> anyhow::Result<Box<dyn LockedFile>> {
        let file = File::open(path)?;
        self.state().opened.push(path.to_path_buf());
        Ok(Box::new(HeldFile {
            file,
            _hold: self.hold(path),
        }))
    }

    fn lock_dir(&self, path: &Path) -> anyhow::Result<Box<dyn Send>> {
        // The hook runs without the state's lock, so it may use the fake.
        let hook = self.state().before_lock.take();
        if let Some(mut hook) = hook {
            hook(path);
            self.state().before_lock = Some(hook);
        }
        if !path.is_dir() {
            anyhow::bail!("{} is not a directory", path.display());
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
        let mut state = self.state();
        state
            .launches
            .push((exe.to_path_buf(), args.to_owned(), dir.to_path_buf()));
        state.owners.push(owner);
        match std::mem::replace(&mut state.launch, Launch::Exits(0)) {
            Launch::Exits(code) => Ok(Box::new(Running(None, code))),
            Launch::WaitsFor(exit) => Ok(Box::new(Running(Some(exit), 0))),
            Launch::Cancelled => Err(LaunchError::Cancelled),
            Launch::Fails(reason) => Err(LaunchError::Other(reason)),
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
        os.set_launch(Launch::Fails("no".to_owned()));
        assert!(matches!(
            os.launch_elevated(exe, "-i", dir, None),
            Err(LaunchError::Other(reason)) if reason == "no"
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
}
