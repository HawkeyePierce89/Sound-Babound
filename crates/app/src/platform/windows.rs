//! Windows glue.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use windows::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED,
    GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE,
    OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
    WriteFile,
};
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeServerProcessId, GetNamedPipeServerSessionId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
    PIPE_WAIT,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::SystemInformation::{
    IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_UNKNOWN,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentProcessId, INFINITE, IsWow64Process2,
    WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
use windows::core::PCWSTR;

use winit::event_loop::ActiveEventLoop;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use super::{DeviceSetup, HotkeyKeys, HotkeyStyle};
use crate::instance::{IO_TIMEOUT, Listener, Transport};
use crate::lang::Lang;
use crate::lifecycle::OpenPlatform;
use crate::text::Text;
use crate::tray::{TrayHost, TrayModel};
use crate::tray_menu::IconTray;

/// The window lifecycle's platform.
pub fn open_platform(_event_loop: &ActiveEventLoop) -> OpenPlatform {
    OpenPlatform::Windows
}

/// The window's `HWND`, which owns the elevation (UAC) prompt of the
/// VB-CABLE install; `None` if winit gives no Win32 handle.
pub fn window_owner(window: &Window) -> Option<isize> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}

/// The tray lives on the main thread, whose message loop winit runs;
/// created once the loop runs.
pub fn start_tray(model: &TrayModel) -> anyhow::Result<Box<dyn TrayHost>> {
    Ok(Box::new(IconTray::create(model)?))
}

/// Attaches to the console of the parent process, if it has one.
///
/// The binary is built for the GUI subsystem so the app (no arguments) opens
/// no console window. In CLI mode this makes stdout, stderr and log output visible in the
/// terminal the app was started from. Failure (no parent console, or already
/// attached) is harmless and ignored.
pub fn attach_parent_console() {
    // SAFETY: AttachConsole takes a process id by value and has no memory
    // safety preconditions.
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

/// The mic sink's device when the config names none: the playback side of
/// VB-CABLE.
pub fn default_virtual_device() -> &'static str {
    "CABLE Input"
}

/// No preference: the default pattern names one device.
pub fn default_virtual_device_preference() -> Option<&'static str> {
    None
}

/// The inputs the capture must never open, since they carry what the mic
/// sink plays: the pattern, VB-CABLE's recording side, and the recording
/// side of the cable the pattern names (see [`recording_side`]).
pub fn virtual_input_exclusions(pattern: &str) -> Vec<String> {
    let mut exclusions = vec![pattern.to_string(), "CABLE Output".to_string()];
    if let Some(recording) = recording_side(pattern).filter(|r| !exclusions.contains(r)) {
        exclusions.push(recording);
    }
    exclusions
}

/// The recording side of the virtual cable whose playback side `pattern`
/// names. Windows cables name the two sides "<cable> Input" and "<cable>
/// Output" ("CABLE-A Input", "VoiceMeeter Input"), so the last "input"
/// (in any case) becomes "Output". `None` when the pattern has no "input".
fn recording_side(pattern: &str) -> Option<String> {
    const INPUT: &str = "input";
    // ASCII lowercasing keeps every byte offset.
    let at = pattern.to_ascii_lowercase().rfind(INPUT)?;
    Some(format!(
        "{}Output{}",
        &pattern[..at],
        &pattern[at + INPUT.len()..]
    ))
}

/// The UI language: the first of the user's preferred UI languages
/// (`GetUserPreferredUILanguages`). Any failure gives English.
pub fn system_language() -> Lang {
    use windows::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
    use windows::core::PWSTR;

    let mut count = 0u32;
    let mut len = 0u32;
    // SAFETY: the first call only writes the two counts.
    if unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, None, &mut len) }
        .is_err()
        || len == 0
    {
        return Lang::En;
    }
    let mut buffer = vec![0u16; len as usize];
    // SAFETY: `buffer` holds the `len` characters the first call asked for,
    // and the call writes at most that many.
    if unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            Some(PWSTR(buffer.as_mut_ptr())),
            &mut len,
        )
    }
    .is_err()
    {
        return Lang::En;
    }
    buffer.truncate(len as usize);
    Lang::from_preferred(super::first_multi_sz(&buffer))
}

/// What the user does to get the virtual microphone.
pub fn virtual_mic_hint() -> Text {
    Text::MicHintWindows
}

/// The tray status when no output matches the virtual device pattern.
pub fn virtual_mic_not_found() -> Text {
    Text::MicNotFoundWindows
}

/// What `mic-check` suggests when no output matches the virtual device
/// pattern. `mic-check` only reports: it never installs.
pub fn virtual_device_missing_hint() -> Text {
    Text::MissingHintWindows
}

/// Windows gets VB-CABLE, which the window can install.
pub fn virtual_device_setup() -> DeviceSetup {
    DeviceSetup::VbCable
}

/// Whether the one-click install can run here: the pinned pack's setup is
/// the x64 one, so the machine itself (not just this process) must be x64.
pub fn one_click_install_supported() -> bool {
    let mut process = IMAGE_FILE_MACHINE_UNKNOWN;
    let mut native = IMAGE_FILE_MACHINE_UNKNOWN;
    // SAFETY: the pseudo handle of this process needs no closing, and both
    // pointers are to live locals.
    let result = unsafe { IsWow64Process2(GetCurrentProcess(), &mut process, Some(&mut native)) };
    match result {
        Ok(()) => native == IMAGE_FILE_MACHINE_AMD64,
        Err(err) => {
            tracing::debug!("cannot read the machine type: {err}");
            false
        }
    }
}

/// The single-instance endpoint: a named pipe.
pub type InstanceTransport = PipeTransport;

/// The single-instance lock file (`instance-<session id>.lock` in
/// `sound-babound` in the local app data directory) and the pipe of this
/// user and session. Both are per session, so the same user's instances in
/// two sessions (local and Remote Desktop) never contend.
pub fn instance_endpoint() -> anyhow::Result<(PathBuf, InstanceTransport)> {
    let dir = dirs::data_local_dir()
        .context("found no local app data directory for the instance lock")?
        .join("sound-babound");
    std::fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
    let session = current_session().context("could not read this process's session id")?;
    let user = std::env::var("USERNAME").unwrap_or_default();
    Ok((
        dir.join(lock_name(session)),
        PipeTransport {
            name: wide(&pipe_name(&user, session)),
            session,
        },
    ))
}

/// The lock file's name: per desktop session (the directory is per user).
/// Pure.
fn lock_name(session: u32) -> String {
    format!("instance-{session}.lock")
}

/// The pipe's name: per user and per desktop session. Pure.
fn pipe_name(user: &str, session: u32) -> String {
    format!(
        r"\\.\pipe\sound-babound-{}-{session}",
        super::endpoint_tag(user, "user")
    )
}

/// `text` as a NUL-terminated UTF-16 string.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The session this process runs in.
fn current_session() -> io::Result<u32> {
    let mut session = 0;
    // SAFETY: GetCurrentProcessId has no preconditions, and the out pointer
    // is valid for the call.
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) }?;
    Ok(session)
}

/// Takes ownership of a handle a Win32 call returned.
fn owned(handle: HANDLE) -> OwnedHandle {
    // SAFETY: only called with a fresh, valid handle that nothing else owns.
    unsafe { OwnedHandle::from_raw_handle(handle.0) }
}

fn raw(handle: &OwnedHandle) -> HANDLE {
    HANDLE(handle.as_raw_handle())
}

/// Runs one overlapped operation on `handle` and waits for it, at most
/// `timeout` (`None`: no limit). A timed-out operation is cancelled and
/// reaped before this returns, so the buffer `start` handed over is no
/// longer in use. Returns the bytes transferred.
fn overlapped_io(
    handle: HANDLE,
    timeout: Option<Duration>,
    start: impl FnOnce(*mut OVERLAPPED) -> windows::core::Result<()>,
) -> io::Result<u32> {
    // SAFETY: an unnamed manual-reset event with default security.
    let event = owned(unsafe { CreateEventW(None, true, false, PCWSTR::null()) }?);
    let mut overlapped = OVERLAPPED {
        hEvent: raw(&event),
        ..Default::default()
    };
    match start(&mut overlapped) {
        Ok(()) => {}
        Err(err) if err.code() == ERROR_IO_PENDING.to_hresult() => {}
        // A client connected between creating the pipe and this connect: it
        // is connected, and the event is never set.
        Err(err) if err.code() == ERROR_PIPE_CONNECTED.to_hresult() => return Ok(0),
        Err(err) => return Err(err.into()),
    }
    let millis = timeout.map_or(INFINITE, |timeout| {
        u32::try_from(timeout.as_millis()).unwrap_or(INFINITE - 1)
    });
    let mut transferred = 0;
    // SAFETY: the event and the OVERLAPPED stay alive until the operation
    // has completed or been cancelled and reaped below.
    unsafe {
        if WaitForSingleObject(overlapped.hEvent, millis) != WAIT_OBJECT_0 {
            let _ = CancelIoEx(handle, Some(&overlapped));
            let _ = GetOverlappedResult(handle, &overlapped, &mut transferred, true);
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the instance pipe did not answer in time",
            ));
        }
        GetOverlappedResult(handle, &overlapped, &mut transferred, false)?;
    }
    Ok(transferred)
}

/// Whether `err` means the other end closed the pipe.
fn is_closed(err: &io::Error) -> bool {
    [ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED]
        .iter()
        .any(|code| err.raw_os_error() == Some(code.0 as i32))
}

/// One end of a connected instance pipe; every read and write waits at
/// most [`IO_TIMEOUT`].
pub struct PipeStream {
    handle: OwnedHandle,
}

impl io::Read for PipeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let handle = raw(&self.handle);
        let len = buf.len().min(u32::MAX as usize);
        let read = overlapped_io(handle, Some(IO_TIMEOUT), |overlapped| {
            // SAFETY: the buffer outlives the operation (see overlapped_io).
            unsafe { ReadFile(handle, Some(&mut buf[..len]), None, Some(overlapped)) }
        });
        match read {
            Err(err) if is_closed(&err) => Ok(0),
            other => other.map(|n| n as usize),
        }
    }
}

impl io::Write for PipeStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let handle = raw(&self.handle);
        let len = buf.len().min(u32::MAX as usize);
        overlapped_io(handle, Some(IO_TIMEOUT), |overlapped| {
            // SAFETY: the buffer outlives the operation (see overlapped_io).
            unsafe { WriteFile(handle, Some(&buf[..len]), None, Some(overlapped)) }
        })
        .map(|n| n as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Opens the client end of the pipe `name` (NUL-terminated UTF-16). The
/// server may only identify, not impersonate, the client.
fn open_pipe(name: &[u16]) -> io::Result<PipeStream> {
    // SAFETY: `name` is NUL-terminated and outlives the call.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(name.as_ptr()),
            (GENERIC_READ | GENERIC_WRITE).0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            None,
        )
    }?;
    Ok(PipeStream {
        handle: owned(handle),
    })
}

/// Creates one server instance of the pipe `name`. The first one is created
/// with `FILE_FLAG_FIRST_PIPE_INSTANCE`, so binding fails if another process
/// already serves the name. Remote clients are refused; the default DACL
/// applies.
fn create_instance(name: &[u16], first: bool) -> io::Result<OwnedHandle> {
    let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    // SAFETY: `name` is NUL-terminated and outlives the call.
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            open_mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            512,
            512,
            0,
            None,
        )
    };
    if handle.is_invalid() {
        return Err(io::Error::last_os_error());
    }
    Ok(owned(handle))
}

/// Connects to and serves the named pipe of this user and session.
pub struct PipeTransport {
    /// NUL-terminated UTF-16.
    name: Vec<u16>,
    session: u32,
}

impl Transport for PipeTransport {
    type Stream = PipeStream;
    type Listener = PipeListener;

    /// Nothing to remove: a pipe goes away with its last handle.
    fn remove_stale(&self) -> io::Result<()> {
        Ok(())
    }

    fn bind(&self) -> io::Result<PipeListener> {
        Ok(PipeListener {
            name: self.name.clone(),
            waiting: Some(create_instance(&self.name, true)?),
        })
    }

    fn connect(&self) -> io::Result<PipeStream> {
        open_pipe(&self.name)
    }

    /// The server must be the process the greeting names and run in this
    /// session; it then may take the foreground to show its window.
    fn approve(&self, stream: &PipeStream, pid: u32) -> io::Result<()> {
        let handle = raw(&stream.handle);
        let (mut server, mut session) = (0, 0);
        // SAFETY: a connected pipe handle and valid out pointers.
        unsafe {
            GetNamedPipeServerProcessId(handle, &mut server)?;
            GetNamedPipeServerSessionId(handle, &mut session)?;
        }
        if server != pid || session != self.session {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "the instance pipe is served by process {server} in session {session}, \
                     not by process {pid} in session {}",
                    self.session
                ),
            ));
        }
        // SAFETY: takes a process id by value.
        if let Err(err) = unsafe { AllowSetForegroundWindow(pid) } {
            tracing::debug!("AllowSetForegroundWindow({pid}): {err}");
        }
        Ok(())
    }
}

/// The owner's pipe: one instance always waits for the next client, so the
/// name stays served for as long as the listener lives.
pub struct PipeListener {
    name: Vec<u16>,
    waiting: Option<OwnedHandle>,
}

impl Listener for PipeListener {
    type Stream = PipeStream;

    fn accept(&mut self) -> io::Result<PipeStream> {
        let handle = match self.waiting.take() {
            Some(handle) => handle,
            None => create_instance(&self.name, false)?,
        };
        let pipe = raw(&handle);
        overlapped_io(pipe, None, |overlapped| {
            // SAFETY: the OVERLAPPED outlives the operation (see overlapped_io).
            unsafe { ConnectNamedPipe(pipe, Some(overlapped)) }
        })?;
        self.waiting = create_instance(&self.name, false).ok();
        Ok(PipeStream { handle })
    }

    /// Opens the pipe once, which ends a pending connect.
    fn waker(&self) -> Box<dyn Fn() + Send> {
        let name = self.name.clone();
        Box::new(move || {
            let _ = open_pipe(&name);
        })
    }

    /// Nothing to remove: the instances close with the listener.
    fn cleanup(&self) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }
}

/// Which key a hotkey names: global-hotkey registers a Windows hotkey by virtual key (`VK_A`), which
/// follows the keyboard layout: it fires on the key that types A.
pub fn hotkey_keys() -> HotkeyKeys {
    HotkeyKeys::Layout
}

/// Text labels; the Cmd modifier is the Windows key.
pub fn hotkey_style() -> HotkeyStyle {
    HotkeyStyle::Text { meta: "Win" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkeys_name_cmd_win() {
        assert_eq!(hotkey_style(), HotkeyStyle::Text { meta: "Win" });
    }

    #[test]
    fn the_pipe_is_per_user_and_session() {
        assert_eq!(pipe_name("Ann", 2), r"\\.\pipe\sound-babound-Ann-2");
        assert_eq!(
            pipe_name("Ann B\\x", 1),
            r"\\.\pipe\sound-babound-Ann_B_x-1"
        );
        assert_eq!(pipe_name("", 0), r"\\.\pipe\sound-babound-user-0");
        assert_eq!(wide("ab"), [97, 98, 0]);
    }

    #[test]
    fn the_lock_is_per_session() {
        assert_eq!(lock_name(2), "instance-2.lock");
        assert_ne!(lock_name(1), lock_name(2));
    }

    #[test]
    fn mic_defaults_target_vb_cable() {
        assert_eq!(default_virtual_device(), "CABLE Input");
        assert_eq!(default_virtual_device_preference(), None);
        assert_eq!(
            virtual_input_exclusions("CABLE Input"),
            ["CABLE Input", "CABLE Output"]
        );
        assert_eq!(virtual_mic_hint(), Text::MicHintWindows);
        assert!(virtual_mic_hint().render(Lang::En).contains("CABLE Output"));
        assert!(
            virtual_mic_hint()
                .render(Lang::Ru)
                .contains("«CABLE Output»")
        );
        assert_eq!(
            virtual_mic_not_found().render(Lang::En),
            "not found, install VB-CABLE from the Sound-Babound window"
        );
        assert_eq!(
            virtual_mic_not_found().render(Lang::Ru),
            "не найден, установите VB-CABLE из окна Sound-Babound"
        );
        assert_eq!(virtual_device_setup(), DeviceSetup::VbCable);
    }

    #[test]
    fn the_texts_point_to_the_window_and_the_vendor() {
        let missing = virtual_device_missing_hint().render(Lang::En);
        let hint = virtual_mic_hint().render(Lang::En);
        for text in [hint.as_str(), missing.as_str()] {
            assert!(text.contains("from the Sound-Babound window"), "{text}");
            assert!(text.contains("www.vb-cable.com"), "{text}");
        }
        assert_eq!(virtual_device_missing_hint(), Text::MissingHintWindows);
    }

    #[test]
    fn a_custom_cable_excludes_its_recording_side() {
        assert_eq!(
            virtual_input_exclusions("CABLE-A Input"),
            ["CABLE-A Input", "CABLE Output", "CABLE-A Output"]
        );
        assert_eq!(
            virtual_input_exclusions("voicemeeter input (VB-Audio)"),
            [
                "voicemeeter input (VB-Audio)",
                "CABLE Output",
                "voicemeeter Output (VB-Audio)"
            ]
        );
        assert_eq!(
            virtual_input_exclusions("Speakers"),
            ["Speakers", "CABLE Output"]
        );
    }
}
