//! The one-click VB-CABLE install's OS calls on Windows: the
//! [`InstallerOs`] the install runner drives.
//!
//! This code is only type-checked (`cargo check --target
//! x86_64-pc-windows-msvc`): nobody on the project has a Windows machine to
//! run it on, so the Windows manual checklist covers its behavior. The
//! decisions it makes on Win32 error codes are the pure helpers in
//! `platform/mod.rs`, tested on every OS; the install's sequence is tested
//! with the fake OS.
//!
//! The file calls go through `std::fs` with the Windows open options, which
//! are the same Win32 calls: `create_dir` is `CreateDirectoryW` (no security
//! attributes, so the directory inherits the per-user ACL of the local app
//! data folder), `create_new` is `CREATE_NEW`, and `share_mode` and
//! `custom_flags` go to `CreateFileW` as they are.

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    DELETE, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo, SetFileInformationByHandle,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::{
    CreateMutexW, GetExitCodeProcess, INFINITE, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{PCWSTR, w};

use crate::install::{InstallerOs, LaunchError, LockedFile, RemoveOutcome, RunningInstaller};

/// The install's OS calls on this machine.
pub fn installer_os() -> Option<Box<dyn InstallerOs>> {
    Some(Box::new(WindowsInstaller))
}

/// The Windows [`InstallerOs`].
struct WindowsInstaller;

impl InstallerOs for WindowsInstaller {
    /// A named mutex in the global namespace, held by existence: whoever
    /// created it holds the lock until its handle closes (the guard drops,
    /// or the process ends). Nobody ever waits on it.
    fn lock_machine(&self) -> anyhow::Result<Option<Box<dyn Send>>> {
        let name = super::nul_terminated(super::INSTALL_MUTEX.encode_utf16())
            .context("the install mutex's name contains a NUL")?;
        // SAFETY: the name is NUL-terminated and outlives the call; no
        // security attributes means the default ones.
        let created = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) };
        match created {
            Ok(handle) => {
                // SAFETY: no parameters; read right after the call, before
                // anything else can set the thread's last error.
                let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
                // Closed at once when another install holds it.
                let handle = owned(handle);
                Ok((!existed).then(|| Box::new(handle) as Box<dyn Send>))
            }
            Err(err) if super::install_lock_busy(super::win32_code_of(err.code().0)) => Ok(None),
            Err(err) => Err(anyhow!(err).context("cannot create the install mutex")),
        }
    }

    /// `%LOCALAPPDATA%\sound-babound\vbcable-install`; not created here, so
    /// the startup cleanup creates nothing.
    fn work_root(&self) -> anyhow::Result<PathBuf> {
        let local = dirs::data_local_dir().context("found no local app data directory")?;
        Ok(super::install_work_root(&local))
    }

    /// `CreateDirectoryW`, which fails if the directory exists; its parents
    /// (the work root) are created first if missing.
    fn create_private_dir(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("cannot create {}", parent.display()))?;
        }
        std::fs::create_dir(path).with_context(|| format!("cannot create {}", path.display()))
    }

    /// `CREATE_NEW`, which fails if the file exists.
    fn write_new(&self, path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .with_context(|| format!("cannot create {}", path.display()))?;
        file.write_all(bytes)
            .with_context(|| format!("cannot write {}", path.display()))
    }

    /// `CreateFileW(GENERIC_READ, FILE_SHARE_READ)`: others can read the
    /// file, but neither write it nor delete or rename it. A reparse point
    /// is opened as itself, so a link in place of a file reads as no data
    /// and fails the byte comparison.
    fn open_locked(&self, path: &Path) -> anyhow::Result<Box<dyn LockedFile>> {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(path)
            .with_context(|| format!("cannot open {}", path.display()))?;
        Ok(Box::new(file))
    }

    /// The directory opened (`FILE_FLAG_BACKUP_SEMANTICS`) with read access
    /// and without `FILE_SHARE_DELETE`, so nobody can delete or rename it
    /// while the handle lives. It must be a plain directory, not a link.
    fn lock_dir(&self, path: &Path) -> anyhow::Result<Box<dyn Send>> {
        let dir = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(path)
            .with_context(|| format!("cannot open {}", path.display()))?;
        let metadata = dir
            .metadata()
            .with_context(|| format!("cannot read {}", path.display()))?;
        if !metadata.is_dir() {
            anyhow::bail!("{} is not a plain directory", path.display());
        }
        Ok(Box::new(dir))
    }

    /// `ShellExecuteExW` with the `runas` verb, which shows the UAC prompt
    /// and returns once it is answered; `ERROR_CANCELLED` is a dismissed
    /// prompt.
    fn launch_elevated(
        &self,
        exe: &Path,
        args: &str,
        dir: &Path,
        owner: Option<isize>,
    ) -> Result<Box<dyn RunningInstaller>, LaunchError> {
        let other = |err: anyhow::Error| LaunchError::Other(format!("{err:#}"));
        let file = wide_path(exe).map_err(other)?;
        let directory = wide_path(dir).map_err(other)?;
        let parameters = super::nul_terminated(args.encode_utf16())
            .ok_or_else(|| LaunchError::Other("the setup arguments contain a NUL".to_owned()))?;
        // The shell may hand the verb to a COM extension, so the thread
        // needs an apartment (the runner's thread has none of its own).
        let _apartment = Apartment::enter();
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            // The main window owns the prompt; null (no owner) without one.
            hwnd: HWND(owner.map_or(std::ptr::null_mut(), |hwnd| hwnd as *mut c_void)),
            lpVerb: w!("runas"),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(parameters.as_ptr()),
            lpDirectory: PCWSTR(directory.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        // SAFETY: `info` is initialized with its size, and every string it
        // points to is NUL-terminated and outlives the call.
        if let Err(err) = unsafe { ShellExecuteExW(&mut info) } {
            let text = io::Error::from(err.clone()).to_string();
            return Err(super::launch_error(
                super::win32_code_of(err.code().0),
                &text,
            ));
        }
        if info.hProcess.is_invalid() {
            return Err(LaunchError::Other(
                "the VB-CABLE setup started no process".to_owned(),
            ));
        }
        Ok(Box::new(ElevatedSetup(owned(info.hProcess))))
    }

    /// Removes the directory, unless a program in it is in use (a setup
    /// still running after the app that started it quit): then nothing is
    /// deleted, so a running setup never loses its companion files.
    fn remove_dir(&self, path: &Path) -> RemoveOutcome {
        match program_in_use(path) {
            Ok(false) => {}
            Ok(true) => return RemoveOutcome::InUse,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return RemoveOutcome::Removed,
            Err(err) => return RemoveOutcome::Failed(err.to_string()),
        }
        match std::fs::remove_dir_all(path) {
            Ok(()) => RemoveOutcome::Removed,
            Err(err) if err.kind() == io::ErrorKind::NotFound => RemoveOutcome::Removed,
            Err(err) if super::file_in_use(err.raw_os_error()) => RemoveOutcome::InUse,
            Err(err) => RemoveOutcome::Failed(err.to_string()),
        }
    }
}

/// Whether a program at the top of `dir` is in use. Opening a file for
/// delete access succeeds even while it runs (a running program's mapped
/// image keeps no handle open, which is why a running program can be
/// renamed); only marking it for deletion makes NTFS check for the image.
/// So each one is opened for delete access with no sharing (a sharing
/// violation means someone has it open), then marked for deletion and, if
/// that worked, unmarked again: a running program refuses the mark with
/// access denied. Every handle stays open until all of them are checked, so
/// nobody else can open a checked program meanwhile, and nothing is deleted.
fn program_in_use(dir: &Path) -> io::Result<bool> {
    let mut checked = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_file() || !super::is_program(&path) {
            continue;
        }
        let opened = OpenOptions::new()
            .access_mode(DELETE.0)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(&path);
        let file = match opened {
            Ok(file) => file,
            Err(err) if super::file_in_use(err.raw_os_error()) => return Ok(true),
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        match set_delete_disposition(&file, true) {
            Ok(()) => {}
            Err(code) if super::file_in_use(code) => return Ok(true),
            Err(code) => return Err(win32_io_error(code)),
        }
        // A file left marked would be deleted when its handle closes; the
        // directory is about to be removed anyway, but a failure here still
        // stops the removal, so nothing more goes before it is understood.
        set_delete_disposition(&file, false).map_err(win32_io_error)?;
        checked.push(file);
    }
    drop(checked);
    Ok(false)
}

/// Marks (`delete` true) or unmarks the file for deletion on close, through
/// `SetFileInformationByHandle(FileDispositionInfo)`; the error is the Win32
/// code.
fn set_delete_disposition(file: &File, delete: bool) -> Result<(), Option<i32>> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: delete };
    // SAFETY: the handle is open for delete access until `file` drops, and
    // the buffer is a live local of the size passed.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfo,
            (&raw const info).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    }
    .map_err(|err| super::win32_code_of(err.code().0))
}

/// An `io::Error` for a Win32 code (or an unknown failure).
fn win32_io_error(code: Option<i32>) -> io::Error {
    match code {
        Some(code) => io::Error::from_raw_os_error(code),
        None => io::Error::other("cannot set a file's delete disposition"),
    }
}

/// The elevated setup's process handle.
struct ElevatedSetup(OwnedHandle);

impl RunningInstaller for ElevatedSetup {
    /// `WaitForSingleObject`, then `GetExitCodeProcess`.
    fn wait(self: Box<Self>) -> anyhow::Result<u32> {
        let process = HANDLE(self.0.as_raw_handle());
        // SAFETY: the process handle is open until `self` drops.
        let waited = unsafe { WaitForSingleObject(process, INFINITE) };
        if waited != WAIT_OBJECT_0 {
            anyhow::bail!(
                "waiting for the VB-CABLE setup failed: {}",
                io::Error::last_os_error()
            );
        }
        let mut code = 0;
        // SAFETY: the handle is open, and the out pointer is a live local.
        unsafe { GetExitCodeProcess(process, &mut code) }
            .context("cannot read the VB-CABLE setup's exit code")?;
        Ok(code)
    }
}

/// A COM apartment on this thread, left when dropped if this entered it.
struct Apartment {
    entered: bool,
}

impl Apartment {
    fn enter() -> Apartment {
        // SAFETY: no reserved pointer; a thread that already has another
        // apartment gets a failure, which leaves nothing to undo.
        let result =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        Apartment {
            entered: result.is_ok(),
        }
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.entered {
            // SAFETY: balances the successful `CoInitializeEx` above, on the
            // same thread (the value is never sent anywhere).
            unsafe { CoUninitialize() };
        }
    }
}

/// `path` as a NUL-terminated UTF-16 string; an error for a path with a NUL.
fn wide_path(path: &Path) -> anyhow::Result<Vec<u16>> {
    super::nul_terminated(path.as_os_str().encode_wide())
        .with_context(|| format!("{} contains a NUL", path.display()))
}

/// Takes ownership of a handle a Win32 call returned.
fn owned(handle: HANDLE) -> OwnedHandle {
    // SAFETY: only called with a fresh, valid handle that nothing else owns.
    unsafe { OwnedHandle::from_raw_handle(handle.0) }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_SHARING_VIOLATION,
    };

    use super::*;

    #[test]
    fn the_pure_codes_are_the_win32_ones() {
        assert_eq!(
            super::super::win32::ACCESS_DENIED,
            ERROR_ACCESS_DENIED.0 as i32
        );
        assert_eq!(
            super::super::win32::SHARING_VIOLATION,
            ERROR_SHARING_VIOLATION.0 as i32
        );
        assert_eq!(
            super::super::win32::ALREADY_EXISTS,
            ERROR_ALREADY_EXISTS.0 as i32
        );
        assert_eq!(super::super::win32::CANCELLED, ERROR_CANCELLED.0 as i32);
        assert_eq!(
            super::super::win32_code_of(ERROR_CANCELLED.to_hresult().0),
            Some(ERROR_CANCELLED.0 as i32)
        );
    }

    #[test]
    fn paths_become_nul_terminated_wide_strings() {
        assert_eq!(
            wide_path(Path::new(r"C:\a\b.exe")).unwrap(),
            r"C:\a\b.exe"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect::<Vec<u16>>()
        );
    }
}
