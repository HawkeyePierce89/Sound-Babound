//! The one-click VB-CABLE install (Windows x64).
//!
//! The pinned driver pack (`crates/app/vbcable-release.toml`, parsed by
//! [`pin`]) is embedded at build time by `build.rs`, only in the
//! `x86_64-pc-windows-msvc` build and only if it has the pinned length and
//! SHA-256; [`embedded_pack`] gives it, and the missing-device block offers
//! the install button only when there is one.
//!
//! At install time the pack is extracted ([`archive::extract`]) into a fresh
//! private directory under [`InstallerOs::work_root`], then
//! [`archive::lock_and_verify`] locks that directory and opens every
//! extracted file through a handle that denies writing and deleting to other
//! processes, and compares each file, through that same handle, byte for byte
//! with its entry in the embedded pack. Only then is the pinned setup program
//! started elevated. Every OS call goes through the one [`InstallerOs`]
//! trait, so the whole sequence is tested with a fake.
//!
//! There is no Authenticode (signer) check. The pack is embedded at build
//! time and pinned by its exact length and SHA-256, and at install time every
//! extracted file is compared byte for byte with the embedded pack through
//! the locked handles, which nobody else can write through or delete. So
//! what runs elevated is exactly the pinned vendor file, and a signer check
//! would add nothing.
//!
//! Three known limits of the locking (the locking itself is not weakened for
//! any of them):
//!
//! - Nobody has verified that the vendor's setup can open its companion files
//!   while we hold them. Our handles share reading only, so a file the setup
//!   opens without `FILE_SHARE_READ`, or with write access, fails with a
//!   sharing violation. The Windows manual checklist confirms this on the
//!   real pack.
//! - When the user quits the app during `Installing`, our handles close with
//!   the process while the elevated setup may still read those files. For the
//!   rest of that install the files are no longer protected against a swap.
//! - Only the attempt directory and what is in it are locked; the setup is
//!   started by path. A process of the same user that made the work root (or
//!   a folder above it) a junction beforehand could point it elsewhere
//!   between the check and the launch. The locks also keep nobody from
//!   adding a file to the attempt directory, so such a process could plant a
//!   DLL there that the elevated setup loads (it names `SHFOLDER.DLL` and
//!   `Newdev.dll` by bare name, and the program's own directory comes first
//!   in the search). That process could as well tamper with the app itself
//!   (same user, same integrity level: it can write into our process, which
//!   decides what is started elevated), so the locks are defense in depth
//!   against the same user, and other users cannot write to the local app
//!   data folder at all. The same holds for the vendor's own way, a setup
//!   run from the user's Downloads folder.

use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

pub mod archive;
#[cfg(test)]
mod driver_embed;
#[cfg(test)]
mod embed;
#[cfg(test)]
pub mod fake;
pub mod flow;
// Wired by Task 2 (the payload check); until then only the tests use it.
#[cfg_attr(not(test), allow(dead_code))]
pub mod manifest;
pub mod note;
pub mod runner;

mod pin;

/// The pin file's text, as checked in.
const PIN_TEXT: &str = include_str!("../../vbcable-release.toml");

/// The pinned release, parsed from the checked-in pin file (which `build.rs`
/// has already parsed, so this fails only if the two disagree).
pub fn release_pin() -> anyhow::Result<pin::Pin> {
    Ok(pin::Pin::parse(PIN_TEXT)?)
}

/// A file opened by [`InstallerOs::open_locked`]: readable and seekable,
/// while other processes can neither write it nor delete or rename it.
pub trait LockedFile: Read + Seek + Send {}

impl<T: Read + Seek + Send> LockedFile for T {}

/// A started setup program.
pub trait RunningInstaller: Send {
    /// Waits for the program to exit and gives its exit code.
    fn wait(self: Box<Self>) -> anyhow::Result<u32>;
}

/// Why the elevated setup did not start. Only the Windows implementation
/// constructs it.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchError {
    /// The user dismissed the elevation (UAC) prompt.
    Cancelled,
    /// Any other failure, with its text.
    Other(String),
}

/// What [`InstallerOs::remove_dir`] did. Only the Windows implementation
/// constructs it.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoveOutcome {
    /// The directory and everything in it is gone (or was never there).
    Removed,
    /// A file in it is still open, typically by a setup program still
    /// running after the app that started it quit.
    InUse,
    /// Any other failure, with its text.
    Failed(String),
}

/// The OS calls of an install: the only part of it that is not pure. The
/// Windows implementation lives in `platform/windows_installer.rs`; the
/// tests use [`fake::FakeOs`].
pub trait InstallerOs: Send {
    /// Takes the machine-wide install lock, held until the returned guard
    /// drops; `None` when another install holds it.
    fn lock_machine(&self) -> anyhow::Result<Option<Box<dyn Send>>>;
    /// The directory the attempt directories are created in. Every entry
    /// in it named `attempt-…` is an attempt's, which a later attempt or the
    /// startup cleanup removes.
    fn work_root(&self) -> anyhow::Result<PathBuf>;
    /// Creates a directory only the current user can access; fails if it
    /// already exists.
    fn create_private_dir(&self, path: &Path) -> anyhow::Result<()>;
    /// Writes a new file; fails if it already exists.
    fn write_new(&self, path: &Path, bytes: &[u8]) -> anyhow::Result<()>;
    /// Opens a file for reading through a handle that denies writing and
    /// deleting (or renaming) to everyone else while it is open.
    fn open_locked(&self, path: &Path) -> anyhow::Result<Box<dyn LockedFile>>;
    /// Holds a directory so that it cannot be deleted or renamed while the
    /// returned guard lives.
    fn lock_dir(&self, path: &Path) -> anyhow::Result<Box<dyn Send>>;
    /// Starts `exe` with `args` in `dir`, elevated (the UAC prompt), with
    /// the prompt owned by the window `owner` names (see
    /// [`ElevationOwner`]), or by no window. Returns once the prompt is
    /// answered.
    fn launch_elevated(
        &self,
        exe: &Path,
        args: &str,
        dir: &Path,
        owner: Option<isize>,
    ) -> Result<Box<dyn RunningInstaller>, LaunchError>;
    /// Removes a directory and everything in it.
    fn remove_dir(&self, path: &Path) -> RemoveOutcome;
}

/// The window that owns the elevation (UAC) prompt: a slot the shell and
/// the install runner share. The shell sets it to the main window's native
/// handle (`platform::window_owner`; `None` on every OS but Windows) when a
/// window is created and clears it before the window is destroyed (hide,
/// shutdown). The runner reads it right before the launch, after reporting
/// [`runner::Step::AwaitingApproval`], never at the click, so a window
/// hidden or recreated while the pack was extracted and verified is not the
/// owner.
///
/// Two known limits:
///
/// - The read and the launch are not atomic: a window destroyed between the
///   read and the call leaves a stale owner, a handle that no longer names
///   our window, for that one launch. Closing that gap would mean holding
///   the loop thread's window alive across the prompt, which the hide and
///   the shutdown must never wait for.
/// - An owner does not guarantee the prompt comes to the foreground under
///   every UAC policy (the secure desktop, or a policy that shows the prompt
///   minimized in the taskbar for a window not in the foreground).
#[derive(Debug, Clone, Default)]
pub struct ElevationOwner(Arc<Mutex<Option<isize>>>);

impl ElevationOwner {
    /// An empty slot: no window owns the prompt.
    pub fn new() -> ElevationOwner {
        ElevationOwner::default()
    }

    /// Sets (or with `None` clears) the owning window.
    pub fn set(&self, owner: Option<isize>) {
        *self.slot() = owner;
    }

    /// The owning window now.
    pub fn current(&self) -> Option<isize> {
        *self.slot()
    }

    /// The slot, recovered if a holder panicked: it holds a plain value,
    /// which no panic can leave half-written.
    fn slot(&self) -> MutexGuard<'_, Option<isize>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The driver pack embedded in this build: `Some` only in a Windows x64
/// build made with a verified pack in `crates/app/vendor/vbcable/`.
pub fn embedded_pack() -> Option<&'static [u8]> {
    include!(concat!(env!("OUT_DIR"), "/pack.rs"))
}

/// The Sound-Babound Mic driver manifest bound into this build: `Some`
/// only in a macOS build made with `SOUND_BABOUND_DRIVER_MANIFEST` set
/// (`scripts/bundle-macos.sh`), already checked to be a v1 manifest.
// Wired by Task 2 (the payload check); until then only the tests use it.
#[cfg_attr(not(test), allow(dead_code))]
pub fn driver_manifest() -> Option<&'static str> {
    include!(concat!(env!("OUT_DIR"), "/driver_manifest.rs"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_release_pin_parses() {
        let pin = release_pin().unwrap();
        assert_eq!(pin.setup_x64, "VBCABLE_Setup_x64.exe");
    }

    #[test]
    fn the_elevation_owner_is_shared_set_and_cleared() {
        let owner = ElevationOwner::new();
        assert_eq!(owner.current(), None);
        let runner_side = owner.clone();
        owner.set(Some(0x1234));
        assert_eq!(runner_side.current(), Some(0x1234));
        owner.set(Some(0x5678));
        assert_eq!(runner_side.current(), Some(0x5678));
        owner.set(None);
        assert_eq!(runner_side.current(), None);
    }

    #[test]
    fn a_poisoned_elevation_owner_is_recovered() {
        let owner = ElevationOwner::new();
        owner.set(Some(7));
        let poisoner = owner.clone();
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.0.lock().unwrap();
            panic!("poison the slot");
        })
        .join();
        assert!(owner.0.is_poisoned());
        assert_eq!(owner.current(), Some(7));
        owner.set(None);
        assert_eq!(owner.current(), None);
    }

    #[test]
    fn only_a_windows_x64_build_can_embed_the_pack() {
        if !cfg!(all(
            target_arch = "x86_64",
            target_os = "windows",
            target_env = "msvc"
        )) {
            assert_eq!(embedded_pack(), None);
        }
    }

    #[test]
    fn a_bound_driver_manifest_parses() {
        if let Some(text) = driver_manifest() {
            manifest::Manifest::parse(text).unwrap();
        }
    }
}

/// `scripts/fetch-vbcable.sh`, run against a local fixture through `file://`
/// overrides; it never contacts the vendor.
#[cfg(all(test, unix))]
mod fetch_script_tests {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};

    use sha2::{Digest, Sha256};

    use crate::test_support::TempDir;

    fn script() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/fetch-vbcable.sh")
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// A pin for `bytes` named `pack.zip`, written into `dir`.
    fn write_pin(dir: &Path, bytes: &[u8]) -> PathBuf {
        let path = dir.join("pin.toml");
        let text = format!(
            "# test pin\nurl = \"https://example.invalid/pack.zip\"\nfile = \"pack.zip\"\n\
             version = \"1\"\nlength = \"{}\"\nsha256 = \"{}\"\n\
             setup_x64 = \"setup.exe\"\ninstall_args = \"-i -h\"\n",
            bytes.len(),
            hex(Sha256::digest(bytes).as_slice())
        );
        std::fs::write(&path, text).unwrap();
        path
    }

    fn fetch(pin: &Path, dest: &Path, source: &Path) -> Output {
        Command::new("bash")
            .arg(script())
            .env("VBCABLE_PIN", pin)
            .env("VBCABLE_DEST", dest)
            .env("VBCABLE_URL", format!("file://{}", source.display()))
            .output()
            .unwrap()
    }

    fn files_in(dir: &Path) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_script_parses() {
        let status = Command::new("bash")
            .arg("-n")
            .arg(script())
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn a_matching_pack_is_installed_once() {
        let tmp = TempDir::new("fetch-match");
        let bytes = b"a tiny stand-in for the driver pack".repeat(100);
        let source = tmp.path().join("source.zip");
        std::fs::write(&source, &bytes).unwrap();
        let pin = write_pin(tmp.path(), &bytes);
        let dest = tmp.path().join("vendor").join("vbcable");

        let first = fetch(&pin, &dest, &source);
        assert!(
            first.status.success(),
            "{}",
            String::from_utf8_lossy(&first.stderr)
        );
        assert_eq!(std::fs::read(dest.join("pack.zip")).unwrap(), bytes);
        assert_eq!(files_in(&dest), ["pack.zip"]);

        // With the source gone, a download would fail: the second run must
        // not try one.
        std::fs::remove_file(&source).unwrap();
        let second = fetch(&pin, &dest, &source);
        assert!(
            second.status.success(),
            "{}",
            String::from_utf8_lossy(&second.stderr)
        );
        assert_eq!(std::fs::read(dest.join("pack.zip")).unwrap(), bytes);
    }

    #[test]
    fn a_mismatching_pack_fails_and_leaves_no_file() {
        let tmp = TempDir::new("fetch-mismatch");
        let bytes = b"the pinned pack".to_vec();
        let source = tmp.path().join("source.zip");
        std::fs::write(&source, b"another pack!!!").unwrap();
        let pin = write_pin(tmp.path(), &bytes);
        let dest = tmp.path().join("vendor").join("vbcable");

        let out = fetch(&pin, &dest, &source);
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("does not match"));
        assert_eq!(files_in(&dest), Vec::<String>::new());
    }

    #[test]
    fn a_mismatching_file_already_there_is_refused_and_left_alone() {
        let tmp = TempDir::new("fetch-existing");
        let bytes = b"the pinned pack".to_vec();
        let source = tmp.path().join("source.zip");
        std::fs::write(&source, &bytes).unwrap();
        let pin = write_pin(tmp.path(), &bytes);
        let dest = tmp.path().join("vendor").join("vbcable");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("pack.zip"), b"something else").unwrap();

        let out = fetch(&pin, &dest, &source);
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("delete it"));
        assert_eq!(
            std::fs::read(dest.join("pack.zip")).unwrap(),
            b"something else"
        );
        assert_eq!(files_in(&dest), ["pack.zip"]);
    }

    #[test]
    fn a_pack_of_another_length_fails_and_leaves_no_file() {
        let tmp = TempDir::new("fetch-length");
        let bytes = b"the pinned pack".to_vec();
        let source = tmp.path().join("source.zip");
        std::fs::write(&source, b"short").unwrap();
        let pin = write_pin(tmp.path(), &bytes);
        let dest = tmp.path().join("vendor").join("vbcable");

        let out = fetch(&pin, &dest, &source);
        assert!(!out.status.success());
        assert_eq!(files_in(&dest), Vec::<String>::new());
    }

    #[test]
    fn a_plain_http_override_is_refused() {
        let tmp = TempDir::new("fetch-http");
        let bytes = b"the pinned pack".to_vec();
        let pin = write_pin(tmp.path(), &bytes);
        let dest = tmp.path().join("vendor").join("vbcable");
        let out = Command::new("bash")
            .arg(script())
            .env("VBCABLE_PIN", &pin)
            .env("VBCABLE_DEST", &dest)
            .env("VBCABLE_URL", "http://127.0.0.1:9/pack.zip")
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert_eq!(files_in(&dest), Vec::<String>::new());
    }
}
