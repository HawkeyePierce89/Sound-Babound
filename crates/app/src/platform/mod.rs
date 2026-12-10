//! Platform-specific glue for the app.
//!
//! Each OS has its own submodule, picked by `cfg(target_os)` here; shared code
//! only calls the functions re-exported from this module.

use crate::install::driver::{DriverPayload, Unavailable};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod macos_driver;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
mod windows_installer;

#[cfg(unix)]
pub mod unix_endpoint;

#[cfg(target_os = "linux")]
pub use linux::{
    InstanceTransport, detects_virtual_device, instance_endpoint, launch_activation_token,
};
#[cfg(target_os = "linux")]
pub use linux::{
    VirtualMic, attach_parent_console, create_virtual_mic, default_virtual_device,
    default_virtual_device_preference, global_hotkeys_supported, hotkey_keys, hotkey_style,
    open_platform, start_tray, system_language, virtual_device_missing_hint,
    virtual_input_exclusions, virtual_mic_hint, virtual_mic_not_found, with_activation_token,
};
#[cfg(target_os = "macos")]
pub use macos::{InstanceTransport, instance_endpoint};
#[cfg(target_os = "macos")]
pub use macos::{
    activate, attach_parent_console, default_virtual_device, default_virtual_device_preference,
    default_virtual_device_uid, hotkey_keys, hotkey_style, install_reopen_handler,
    microphone_access, native_arch, open_platform, prepare_event_loop, set_accessory, set_regular,
    start_tray, system_language, virtual_device_missing_hint, virtual_device_setup,
    virtual_input_exclusions, virtual_mic_hint, virtual_mic_not_found, with_tray_icon,
};
#[cfg(target_os = "macos")]
pub use macos_driver::driver_backend;
#[cfg(target_os = "windows")]
pub use windows::{InstanceTransport, instance_endpoint};
#[cfg(target_os = "windows")]
pub use windows::{
    attach_parent_console, default_virtual_device, default_virtual_device_preference, hotkey_keys,
    hotkey_style, open_platform, start_tray, system_language, virtual_device_missing_hint,
    virtual_input_exclusions, virtual_mic_hint, virtual_mic_not_found,
};
#[cfg(target_os = "windows")]
pub use windows::{one_click_install_supported, virtual_device_setup, window_owner};
#[cfg(target_os = "windows")]
pub use windows_installer::installer_os;

/// The Sound-Babound Mic driver the app bundle carries, checked against the
/// manifest bound into this build: `None` where no driver is bundled (every
/// OS but macOS), otherwise the payload or why there is none. It reads the
/// canonicalized running executable and the whole bundled tree, so the shell
/// computes it once at startup.
pub fn driver_payload() -> Option<Result<DriverPayload, Unavailable>> {
    Some(crate::install::driver::bundled(native_arch()?))
}

/// What installs the bundled Sound-Babound Mic driver: the elevated
/// transaction and the audio server's processes. Only macOS has one; `None`
/// fails a driver install attempt just as a missing [`installer_os`] fails a
/// VB-CABLE one.
#[cfg(not(target_os = "macos"))]
pub fn driver_backend(
    _lang: crate::lang::Lang,
) -> Option<Box<dyn crate::install::driver::DriverBackend>> {
    None
}

/// Only macOS bundles the driver, so there is no native architecture to
/// check it against elsewhere.
#[cfg(not(target_os = "macos"))]
pub fn native_arch() -> Option<crate::install::manifest::Arch> {
    None
}

/// Whether the app looks up the virtual device the user installs: everywhere
/// but Linux, where the app creates its own.
#[cfg(not(target_os = "linux"))]
pub fn detects_virtual_device() -> bool {
    true
}

/// How the user gets the virtual device the app plays into, for the main
/// window's missing-device block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceSetup {
    /// Only advice: the platform's [`virtual_mic_hint`].
    #[cfg_attr(any(target_os = "windows", target_os = "macos"), allow(dead_code))]
    Hint(crate::text::Text),
    /// VB-CABLE, which the app can install (Windows).
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    VbCable,
    /// The Sound-Babound Mic driver the app bundle carries, which the app
    /// can install (macOS). `hint` is the advice the block shows when the
    /// bundle carries no installable driver.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Driver { hint: crate::text::Text },
}

/// On Linux and other OSes the block shows the platform's hint.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn virtual_device_setup() -> DeviceSetup {
    DeviceSetup::Hint(virtual_mic_hint())
}

/// Only Windows x64 installs the virtual device with one click.
#[cfg(not(target_os = "windows"))]
pub fn one_click_install_supported() -> bool {
    false
}

/// Only Windows installs the virtual device itself, so there are no install
/// OS calls elsewhere.
#[cfg(not(target_os = "windows"))]
pub fn installer_os() -> Option<Box<dyn crate::install::InstallerOs>> {
    None
}

/// Only Windows parents the elevation prompt to a window, so there is no
/// owner elsewhere.
#[cfg(not(target_os = "windows"))]
pub fn window_owner(_window: &winit::window::Window) -> Option<isize> {
    None
}

/// The activation token a launch forwards to the running instance: only
/// Linux desktops hand one out.
#[cfg(not(target_os = "linux"))]
pub fn launch_activation_token() -> Option<String> {
    None
}

/// Only Linux windows take an activation token.
#[cfg(not(target_os = "linux"))]
pub fn with_activation_token(
    attributes: winit::window::WindowAttributes,
    _token: Option<&str>,
) -> winit::window::WindowAttributes {
    attributes
}

/// Fallback for every other OS: text labels, with the Cmd key named as on
/// Linux.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn hotkey_style() -> HotkeyStyle {
    HotkeyStyle::Text { meta: "Super" }
}

/// Fallback for every other OS: global-hotkey has no backend there, so the
/// choice only shapes what the window records.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn hotkey_keys() -> HotkeyKeys {
    HotkeyKeys::Layout
}

/// Fallback for every other OS: the window lifecycle treats it like X11.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn open_platform(
    _event_loop: &winit::event_loop::ActiveEventLoop,
) -> crate::lifecycle::OpenPlatform {
    crate::lifecycle::OpenPlatform::X11
}

/// Fallback for every other OS: the tray lives on the main thread.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn start_tray(
    model: &crate::tray::TrayModel,
) -> anyhow::Result<Box<dyn crate::tray::TrayHost>> {
    Ok(Box::new(crate::tray_menu::IconTray::create(model)?))
}

/// Fallback for every other OS: nothing to attach.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn attach_parent_console() {}

/// Fallback for every other OS: no known virtual cable, so the user names
/// the device in the config. A blank pattern matches no device.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn default_virtual_device() -> &'static str {
    ""
}

/// Fallback for every other OS: no preference.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn default_virtual_device_preference() -> Option<&'static str> {
    None
}

/// Fallback for every OS but macOS: no device is known by its UID, so the
/// implicit target is matched by its pattern.
#[cfg(not(target_os = "macos"))]
pub fn default_virtual_device_uid() -> Option<&'static str> {
    None
}

/// Fallback for every other OS: only the configured pattern is excluded.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn virtual_input_exclusions(pattern: &str) -> Vec<String> {
    vec![pattern.to_string()]
}

/// Fallback for every other OS: the UI language is English.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn system_language() -> crate::lang::Lang {
    crate::lang::Lang::En
}

/// Fallback for every other OS.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn virtual_mic_hint() -> crate::text::Text {
    crate::text::Text::MicHintOther
}

/// Fallback for every other OS: the tray status when nothing matches.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn virtual_mic_not_found() -> crate::text::Text {
    crate::text::Text::MicNotFoundOther
}

/// Fallback for every other OS: what `mic-check` suggests when nothing
/// matches.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn virtual_device_missing_hint() -> crate::text::Text {
    crate::text::Text::MissingHintOther
}

/// Everywhere but Linux the app creates no virtual device: the user installs
/// a virtual cable. Uninhabited, so `create_virtual_mic` can only return
/// `None`.
#[cfg(not(target_os = "linux"))]
pub enum VirtualMic {}

#[cfg(not(target_os = "linux"))]
impl VirtualMic {
    /// Never called: there is no value to call it on.
    pub fn is_present(&mut self) -> bool {
        match *self {}
    }
}

/// Everywhere but Linux there is no virtual device to create.
#[cfg(not(target_os = "linux"))]
pub fn create_virtual_mic() -> anyhow::Result<Option<VirtualMic>> {
    Ok(None)
}

/// Which key a global hotkey matches, which decides which of egui's two
/// key names the main window records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyKeys {
    /// The hotkey is a key position, named as on a US layout (macOS: a
    /// virtual key code): record the physical key.
    #[allow(dead_code)] // Only macOS returns it.
    Position,
    /// The hotkey follows the keyboard layout (Windows virtual keys, X11
    /// keysyms): record the key the layout produces, and the physical key
    /// only when that one is not a supported key (a symbol such as `&` on
    /// AZERTY's digit row, or an AltGr character).
    #[allow(dead_code)] // macOS never returns it.
    Layout,
}

/// How the window spells a hotkey (see `hotkey_capture::hotkey_label`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyStyle {
    /// macOS: the Mac modifier names in the menu order (`⌃⌥⇧⌘`), joined
    /// by `+` (`Shift+Cmd+1`). Spelled out, since the window's fonts have no
    /// modifier symbols.
    #[allow(dead_code)] // Only macOS returns it.
    Symbols,
    /// Elsewhere: names joined by `+` (`Ctrl+Shift+1`); `meta` is the
    /// platform's name for the Cmd/Super modifier (`Win`, `Super`).
    #[allow(dead_code)] // macOS never returns it.
    Text { meta: &'static str },
}

/// Whether the app may record from the microphone, as the OS reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicrophoneAccess {
    /// The user allowed it.
    Granted,
    /// The user refused it: the capture stays off.
    Denied,
    /// The user has not been asked yet; opening the capture asks.
    #[allow(dead_code)] // Only macOS reports it.
    Undetermined,
    /// The OS cannot tell (macOS before 14): the capture is tried.
    #[allow(dead_code)] // Only macOS reports it.
    Unknown,
}

impl MicrophoneAccess {
    /// Whether the capture may be opened. Only an explicit denial keeps it
    /// off; the mic sink still plays the sounds then.
    pub fn allows_capture(self) -> bool {
        self != MicrophoneAccess::Denied
    }
}

/// Everywhere but macOS no microphone permission gates the capture.
#[cfg(not(target_os = "macos"))]
pub fn microphone_access() -> MicrophoneAccess {
    MicrophoneAccess::Granted
}

/// Everywhere but macOS the event loop needs no tweaks.
#[cfg(not(target_os = "macos"))]
pub fn prepare_event_loop<T: 'static>(_builder: &mut winit::event_loop::EventLoopBuilder<T>) {}

/// Only macOS has an activation policy: elsewhere a window always has its
/// taskbar entry.
#[cfg(not(target_os = "macos"))]
pub fn set_regular() {}

/// See [`set_regular`].
#[cfg(not(target_os = "macos"))]
pub fn set_accessory() {}

/// Only macOS activates the app as a whole; elsewhere the window ops focus
/// the window.
#[cfg(not(target_os = "macos"))]
pub fn activate() {}

/// Only macOS has a Dock that reopens the app.
#[cfg(not(target_os = "macos"))]
pub fn install_reopen_handler(_on_reopen: Box<dyn Fn() + Send + Sync>) {}

/// Template icons are a macOS concept. Elsewhere the icon is drawn in a
/// neutral gray that stays visible on light and dark taskbars.
#[cfg(not(target_os = "macos"))]
pub fn with_tray_icon(
    builder: tray_icon::TrayIconBuilder,
) -> anyhow::Result<tray_icon::TrayIconBuilder> {
    Ok(builder.with_icon(crate::icon::tray_icon([0x9e, 0x9e, 0x9e])?))
}

/// Global hotkeys work everywhere except Linux Wayland sessions, which only
/// the Linux module can detect.
#[cfg(not(target_os = "linux"))]
pub fn global_hotkeys_supported() -> bool {
    true
}

/// Whether the session described by `var` (an environment lookup) is a
/// Wayland session.
///
/// `XDG_SESSION_TYPE` decides when it is set to a known type; otherwise a
/// non-empty `WAYLAND_DISPLAY` means Wayland. Kept here, free of OS calls, so
/// the detection is testable on every OS.
#[cfg(any(target_os = "linux", test))]
fn is_wayland_env(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> bool {
    let session = var("XDG_SESSION_TYPE").map(|v| v.to_string_lossy().trim().to_ascii_lowercase());
    match session.as_deref() {
        Some("wayland") => true,
        Some("x11") | Some("tty") => false,
        _ => var("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()),
    }
}

/// `text` reduced to `[A-Za-z0-9._-]` (anything else becomes `_`), at most
/// 64 characters, so it is safe in a file or pipe name; `default` when
/// nothing is left.
#[cfg(any(target_os = "linux", target_os = "windows", test))]
fn endpoint_tag(text: &str, default: &str) -> String {
    let tag: String = text
        .chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if tag.is_empty() {
        default.to_string()
    } else {
        tag
    }
}

/// The Win32 error codes the Windows install's decisions read. Kept as plain
/// numbers so the decisions are testable on every OS; a Windows test checks
/// them against the `windows` crate's constants.
#[cfg(any(target_os = "windows", test))]
mod win32 {
    pub const ACCESS_DENIED: i32 = 5;
    pub const SHARING_VIOLATION: i32 = 32;
    pub const ALREADY_EXISTS: i32 = 183;
    pub const CANCELLED: i32 = 1223;
}

/// The machine-wide install mutex: in the global namespace, so installs
/// started from two sessions (or by two users) contend too.
#[cfg(any(target_os = "windows", test))]
const INSTALL_MUTEX: &str = r"Global\SoundBabound-VBCable-Install";

/// The install's work root under the local app data directory
/// (`sound-babound\vbcable-install`), which only the user can access.
#[cfg(any(target_os = "windows", test))]
fn install_work_root(local_app_data: &std::path::Path) -> std::path::PathBuf {
    local_app_data.join("sound-babound").join("vbcable-install")
}

/// The Win32 error code inside `hresult`, if it is one
/// (`HRESULT_FROM_WIN32`: facility 7, failure bit set).
#[cfg(any(target_os = "windows", test))]
fn win32_code_of(hresult: i32) -> Option<i32> {
    let bits = hresult as u32;
    (bits & 0xFFFF_0000 == 0x8007_0000).then_some((bits & 0xFFFF) as i32)
}

/// Whether creating the install mutex failed because another install holds
/// it: it exists already, or another user's session owns it (its DACL then
/// denies us).
#[cfg(any(target_os = "windows", test))]
fn install_lock_busy(code: Option<i32>) -> bool {
    matches!(code, Some(win32::ALREADY_EXISTS | win32::ACCESS_DENIED))
}

/// A failed elevated launch: `ERROR_CANCELLED` is the dismissed UAC prompt;
/// any other failure is the shell's error text, a bare OS error.
#[cfg(any(target_os = "windows", test))]
fn launch_error(code: Option<i32>, text: &str) -> crate::install::LaunchError {
    use crate::install::{LaunchError, OsError};
    match code {
        Some(win32::CANCELLED) => LaunchError::Cancelled,
        _ => LaunchError::Other(OsError::os(text)),
    }
}

/// Whether a failed open or delete means the file is in use: a sharing
/// violation (someone holds it open), or access denied (the image of a
/// running program cannot be deleted).
#[cfg(any(target_os = "windows", test))]
fn file_in_use(code: Option<i32>) -> bool {
    matches!(code, Some(win32::SHARING_VIOLATION | win32::ACCESS_DENIED))
}

/// Whether `path` names a program (`.exe`, in any case): what a running
/// setup keeps in use.
#[cfg(any(target_os = "windows", test))]
fn is_program(path: &std::path::Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

/// `units` with a terminating NUL, for a Win32 string argument; `None` when
/// they contain a NUL already (the call would see a shorter string).
#[cfg(any(target_os = "windows", test))]
fn nul_terminated(units: impl IntoIterator<Item = u16>) -> Option<Vec<u16>> {
    let mut wide: Vec<u16> = units.into_iter().collect();
    if wide.contains(&0) {
        return None;
    }
    wide.push(0);
    Some(wide)
}

/// The directory of the Linux single-instance lock and socket: in
/// `XDG_RUNTIME_DIR` (private to the user), or else in the user's cache
/// directory, never the shared temp dir. Each counts only if absolute.
#[cfg(any(target_os = "linux", test))]
fn instance_dir(
    runtime_dir: Option<std::ffi::OsString>,
    cache_dir: Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    runtime_dir
        .map(std::path::PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or(cache_dir.filter(|dir| dir.is_absolute()))
        .map(|dir| dir.join("sound-babound"))
}

/// The Linux instance files' base name, per desktop session: `instance-`
/// and the display (`WAYLAND_DISPLAY`, else `DISPLAY`) as a tag, `none`
/// without one. An X display `:0` becomes `_0`.
#[cfg(any(target_os = "linux", test))]
fn instance_name(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> String {
    let display = ["WAYLAND_DISPLAY", "DISPLAY"]
        .into_iter()
        .filter_map(var)
        .map(|value| value.to_string_lossy().into_owned())
        .find(|value| !value.is_empty())
        .unwrap_or_default();
    format!("instance-{}", endpoint_tag(&display, "none"))
}

/// The activation token the desktop gave this launch:
/// `XDG_ACTIVATION_TOKEN` (Wayland), else `DESKTOP_STARTUP_ID` (X11).
/// Empty or non-UTF-8 values do not count.
#[cfg(any(target_os = "linux", test))]
fn activation_token(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<String> {
    ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"]
        .into_iter()
        .filter_map(|key| var(key)?.into_string().ok())
        .find(|value| !value.is_empty())
}

/// The language tag of the POSIX locale, read through `var` (the raw
/// bytes of an environment variable). The locale is the first non-empty of
/// `LC_ALL`, `LC_MESSAGES` and `LANG`; none, or `C` or `POSIX` (with or
/// without an encoding suffix), gives `None`, and `LANGUAGE` is then
/// ignored, as gettext does. Otherwise a non-empty `LANGUAGE` decides: only
/// its first non-empty colon-separated entry is decoded as UTF-8 (an
/// invalid one, or separators only, give `None`). Without it, the locale
/// itself, decoded, is the tag.
#[cfg(any(target_os = "linux", test))]
fn posix_language_tag(var: impl Fn(&str) -> Option<Vec<u8>>) -> Option<String> {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(&var)
        .find(|value| !value.is_empty())?;
    let base = locale
        .split(|byte| *byte == b'.')
        .next()
        .unwrap_or_default();
    if base == b"C" || base == b"POSIX" {
        return None;
    }
    match var("LANGUAGE").filter(|value| !value.is_empty()) {
        Some(language) => {
            let first = language
                .split(|byte| *byte == b':')
                .find(|entry| !entry.is_empty())?;
            String::from_utf8(first.to_vec()).ok()
        }
        None => String::from_utf8(locale).ok(),
    }
}

/// The first string of a Win32 multi-string (`REG_MULTI_SZ` style: strings
/// each ended by a NUL, the list by an empty one): `None` for an empty
/// list or a first string that is not valid UTF-16.
#[cfg(any(target_os = "windows", test))]
fn first_multi_sz(list: &[u16]) -> Option<String> {
    let first = list.split(|unit| *unit == 0).next().unwrap_or_default();
    if first.is_empty() {
        return None;
    }
    String::from_utf16(first).ok()
}

/// The null sink the Linux mic sink plays into.
#[cfg(any(target_os = "linux", test))]
const PACTL_SINK_NAME: &str = "sound_babound_sink";
/// The remapped source that call apps record from.
#[cfg(any(target_os = "linux", test))]
const PACTL_SOURCE_NAME: &str = "sound_babound_mic";
#[cfg(any(target_os = "linux", test))]
const PACTL_SINK_DESCRIPTION: &str = "Sound-Babound Sink";
#[cfg(any(target_os = "linux", test))]
const PACTL_SOURCE_DESCRIPTION: &str = "Sound-Babound Mic";

/// A `<kind>_properties` module argument that sets `device.description`.
///
/// The whole value is double-quoted for the module argument parser and the
/// description single-quoted for the property list parser, so the space in
/// it survives both (on PulseAudio and pipewire-pulse alike).
#[cfg(any(target_os = "linux", test))]
fn description_arg(kind: &str, description: &str) -> String {
    format!("{kind}_properties=\"device.description='{description}'\"")
}

/// `pactl` arguments that load the null sink the mic sink writes to.
#[cfg(any(target_os = "linux", test))]
fn null_sink_args() -> Vec<String> {
    vec![
        "load-module".to_string(),
        "module-null-sink".to_string(),
        format!("sink_name={PACTL_SINK_NAME}"),
        description_arg("sink", PACTL_SINK_DESCRIPTION),
    ]
}

/// `pactl` arguments that load the remap source call apps record from: the
/// null sink's monitor, under its own name and description.
#[cfg(any(target_os = "linux", test))]
fn remap_source_args() -> Vec<String> {
    vec![
        "load-module".to_string(),
        "module-remap-source".to_string(),
        format!("master={PACTL_SINK_NAME}.monitor"),
        format!("source_name={PACTL_SOURCE_NAME}"),
        description_arg("source", PACTL_SOURCE_DESCRIPTION),
    ]
}

/// `pactl` arguments that list the loaded modules, one per line.
#[cfg(any(target_os = "linux", test))]
fn list_modules_args() -> Vec<String> {
    vec![
        "list".to_string(),
        "short".to_string(),
        "modules".to_string(),
    ]
}

/// `pactl` arguments that unload module `id`.
#[cfg(any(target_os = "linux", test))]
fn unload_module_args(id: u32) -> Vec<String> {
    vec!["unload-module".to_string(), id.to_string()]
}

/// How long one `pactl` call may take. `pactl` waits on the sound server with
/// no timeout of its own, so a server that stops answering would otherwise
/// freeze the tray's event loop on mic on, mic off or quit.
#[cfg(any(target_os = "linux", all(test, unix)))]
const PACTL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// Runs `command` with its stdout and stderr captured, and kills it if it
/// has not finished after `timeout`. `Ok(None)` means it was killed. The
/// pipes are read on their own threads, so a large output cannot block the
/// child. Linux runs `pactl` through it, macOS the driver install's `pgrep`.
#[cfg(any(target_os = "linux", target_os = "macos", all(test, unix)))]
fn output_within(
    mut command: std::process::Command,
    timeout: std::time::Duration,
) -> std::io::Result<Option<std::process::Output>> {
    use std::process::{Output, Stdio};
    use std::time::{Duration, Instant};

    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child
        .stdout
        .take()
        .map(read_to_end_in_background)
        .transpose()?;
    let stderr = child
        .stderr
        .take()
        .map(read_to_end_in_background)
        .transpose()?;
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            // The readers end once the killed child's pipes close.
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let collect = |reader: Option<std::thread::JoinHandle<Vec<u8>>>| {
        reader
            .and_then(|reader| reader.join().ok())
            .unwrap_or_default()
    };
    Ok(Some(Output {
        status,
        stdout: collect(stdout),
        stderr: collect(stderr),
    }))
}

/// Reads `pipe` to its end on a new thread.
#[cfg(any(target_os = "linux", target_os = "macos", all(test, unix)))]
fn read_to_end_in_background(
    mut pipe: impl std::io::Read + Send + 'static,
) -> std::io::Result<std::thread::JoinHandle<Vec<u8>>> {
    std::thread::Builder::new()
        .name("babound-output-pipe".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            // A read error keeps what was read so far.
            let _ = pipe.read_to_end(&mut bytes);
            bytes
        })
}

/// The module index `pactl load-module` prints.
#[cfg(any(target_os = "linux", test))]
fn parse_module_id(stdout: &str) -> anyhow::Result<u32> {
    let trimmed = stdout.trim();
    trimmed
        .parse()
        .map_err(|_| anyhow::anyhow!("pactl load-module printed {trimmed:?}, not a module index"))
}

/// Whether the whitespace-separated module `args` contain `key=value`, with
/// the value optionally quoted.
#[cfg(any(target_os = "linux", test))]
fn has_module_arg(args: &str, key: &str, value: &str) -> bool {
    args.split_whitespace().any(|token| {
        token
            .split_once('=')
            .is_some_and(|(k, v)| k == key && v.trim_matches(|c| c == '"' || c == '\'') == value)
    })
}

/// The modules in `pactl list short modules` output that an earlier run left
/// behind (for example after a crash), in unload order: the remap sources
/// first, since they read from the null sinks.
///
/// Each line is `index<TAB>name<TAB>arguments...`. Lines that do not parse
/// and modules this app did not create are skipped.
#[cfg(any(target_os = "linux", test))]
fn stale_modules(list: &str) -> Vec<u32> {
    let mut sources = Vec::new();
    let mut sinks = Vec::new();
    for line in list.lines() {
        let mut fields = line.split('\t');
        let (Some(id), Some(name)) = (fields.next(), fields.next()) else {
            continue;
        };
        let Ok(id) = id.trim().parse::<u32>() else {
            continue;
        };
        let args = fields.next().unwrap_or("");
        match name.trim() {
            "module-remap-source" if has_module_arg(args, "source_name", PACTL_SOURCE_NAME) => {
                sources.push(id);
            }
            "module-null-sink" if has_module_arg(args, "sink_name", PACTL_SINK_NAME) => {
                sinks.push(id);
            }
            _ => {}
        }
    }
    sources.extend(sinks);
    sources
}

/// The file whose lock says which process owns the Linux virtual
/// microphone: in `XDG_RUNTIME_DIR` (private to the user, like the sound
/// server's socket), or else in `sound-babound` inside the user's cache
/// directory. Never in the shared temp dir, where another user could create
/// the file first and keep the owner from opening it. Each directory counts
/// only if it is an absolute path; `None` if neither is.
#[cfg(any(target_os = "linux", test))]
fn device_lock_path(
    runtime_dir: Option<std::ffi::OsString>,
    cache_dir: Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    const NAME: &str = "sound-babound-virtual-mic.lock";
    let runtime_dir = runtime_dir
        .map(std::path::PathBuf::from)
        .filter(|dir| dir.is_absolute());
    if let Some(dir) = runtime_dir {
        return Some(dir.join(NAME));
    }
    cache_dir
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("sound-babound").join(NAME))
}

/// An exclusive lock on `path`, held until the returned file is dropped (or
/// the process ends, so a crashed run never keeps it).
///
/// The virtual device's module names are fixed, and creating it unloads the
/// modules with those names as stale. Without the lock a second tray would
/// unload the first one's live null sink; the server would then move the
/// first tray's mic sink stream (the live microphone included) to the
/// speakers, and recreating the sink under the same name right away could
/// hide the change from its device poller. Holding the lock while the device
/// exists makes the stale cleanup safe: no other live process owns modules
/// with these names.
///
/// The file's directory is created if it is missing.
#[cfg(any(target_os = "linux", test))]
fn lock_device(path: &std::path::Path) -> anyhow::Result<std::fs::File> {
    use anyhow::Context;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("could not create {}", dir.display()))?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .with_context(|| format!("could not open the lock file {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => anyhow::bail!(
            "another Sound-Babound instance owns the virtual mic; turn its mic off or quit it"
        ),
        Err(std::fs::TryLockError::Error(err)) => {
            Err(err).with_context(|| format!("could not lock {}", path.display()))
        }
    }
}

/// The null sink and remap source behind the Linux virtual microphone, loaded
/// through `run` (one `pactl` invocation per call, returning its stdout).
///
/// Dropping it unloads both modules in reverse order. The runner is injected
/// so that the sequence is testable on every OS; the Linux module passes the
/// real `pactl`.
#[cfg(any(target_os = "linux", test))]
struct PactlDevice<R: FnMut(&[String]) -> anyhow::Result<String>> {
    run: R,
    sink: u32,
    source: u32,
}

#[cfg(any(target_os = "linux", test))]
impl<R: FnMut(&[String]) -> anyhow::Result<String>> PactlDevice<R> {
    /// Unloads modules left by an earlier run, then loads the null sink and
    /// the remap source. If the source fails to load, the sink is unloaded
    /// again before the error is returned.
    fn create(mut run: R) -> anyhow::Result<Self> {
        let list = run(&list_modules_args())?;
        for id in stale_modules(&list) {
            tracing::info!(module = id, "unloading a stale virtual mic module");
            run(&unload_module_args(id))?;
        }
        let sink = parse_module_id(&run(&null_sink_args())?)?;
        let source = match run(&remap_source_args()).and_then(|out| parse_module_id(&out)) {
            Ok(source) => source,
            Err(err) => {
                if let Err(unload) = run(&unload_module_args(sink)) {
                    tracing::warn!(module = sink, "could not unload the null sink: {unload:#}");
                }
                return Err(err);
            }
        };
        tracing::info!(
            sink,
            source,
            "created the virtual mic \"{PACTL_SOURCE_DESCRIPTION}\""
        );
        Ok(Self { run, sink, source })
    }
}

#[cfg(any(target_os = "linux", test))]
impl<R: FnMut(&[String]) -> anyhow::Result<String>> PactlDevice<R> {
    /// The ids of this app's modules that are loaded now, or `None` when
    /// `pactl` cannot list them.
    fn loaded_modules(&mut self) -> Option<Vec<u32>> {
        match (self.run)(&list_modules_args()) {
            Ok(list) => Some(stale_modules(&list)),
            Err(err) => {
                tracing::warn!("could not list the sound server's modules: {err:#}");
                None
            }
        }
    }

    /// Whether both modules are still loaded. A sound server restart drops
    /// them (and reuses their indices). True when `pactl` cannot tell, so a
    /// server that stopped answering does not cause a re-creation.
    fn is_loaded(&mut self) -> bool {
        let (sink, source) = (self.sink, self.source);
        self.loaded_modules()
            .is_none_or(|ours| ours.contains(&sink) && ours.contains(&source))
    }
}

#[cfg(any(target_os = "linux", test))]
impl<R: FnMut(&[String]) -> anyhow::Result<String>> Drop for PactlDevice<R> {
    /// Unloads the two modules, the source first, but only while they are
    /// still this app's: after a sound server restart their indices may
    /// belong to someone else's modules. If `pactl` cannot list them, both
    /// are left loaded, and the next [`PactlDevice::create`] unloads them as
    /// stale.
    fn drop(&mut self) {
        let Some(ours) = self.loaded_modules() else {
            tracing::warn!("the virtual mic modules were left loaded");
            return;
        };
        for id in [self.source, self.sink] {
            if !ours.contains(&id) {
                tracing::debug!(module = id, "the virtual mic module is already gone");
                continue;
            }
            if let Err(err) = (self.run)(&unload_module_args(id)) {
                tracing::warn!(
                    module = id,
                    "could not unload a virtual mic module: {err:#}"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::ffi::OsString;
    use std::rc::Rc;

    use super::*;
    use crate::lang::Lang;
    use crate::text::Text;

    /// A runtime and a cache directory that are absolute on the running OS
    /// (a Unix literal such as `/run/user/1000` is not absolute on Windows).
    fn per_user_dirs() -> (std::path::PathBuf, std::path::PathBuf) {
        let root = std::env::temp_dir();
        assert!(root.is_absolute());
        (
            root.join("run").join("user").join("1000"),
            root.join("home").join("ann").join(".cache"),
        )
    }

    #[test]
    fn the_device_lock_lives_in_a_per_user_dir() {
        let (runtime, cache_dir) = per_user_dirs();
        let cache = Some(cache_dir.clone());
        assert_eq!(
            device_lock_path(Some(runtime.clone().into_os_string()), cache.clone()),
            Some(runtime.join("sound-babound-virtual-mic.lock"))
        );
        let in_cache = Some(
            cache_dir
                .join("sound-babound")
                .join("sound-babound-virtual-mic.lock"),
        );
        // An empty or relative runtime dir does not count.
        assert_eq!(device_lock_path(Some("".into()), cache.clone()), in_cache);
        assert_eq!(
            device_lock_path(Some("run/user".into()), cache.clone()),
            in_cache
        );
        assert_eq!(device_lock_path(None, cache), in_cache);
        // Never the shared temp dir: no per-user dir means no lock path.
        assert_eq!(device_lock_path(None, None), None);
        assert_eq!(device_lock_path(None, Some("cache".into())), None);
    }

    #[test]
    fn the_device_lock_admits_one_owner_at_a_time() {
        let dir = crate::test_support::TempDir::new("device-lock");
        // Its directory is created on the way.
        let path = dir.path().join("sound-babound").join("virtual-mic.lock");
        let first = lock_device(&path).unwrap();
        let err = lock_device(&path).unwrap_err();
        assert!(format!("{err:#}").contains("another Sound-Babound instance"));
        drop(first);
        // The OS may release the dropped file's lock a moment late (a
        // concurrent fork can hold a duplicate of its descriptor), so the
        // re-acquisition retries, but only on the contention error.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let again = loop {
            match lock_device(&path) {
                Ok(file) => break file,
                Err(err) => {
                    let text = format!("{err:#}");
                    assert!(
                        text.contains("another Sound-Babound instance"),
                        "unexpected lock error: {text}"
                    );
                    assert!(
                        std::time::Instant::now() < deadline,
                        "the lock was not released within 2 s: {text}"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        };
        drop(again);
    }

    #[cfg(unix)]
    fn sh(script: &str) -> std::process::Command {
        let mut command = std::process::Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[cfg(unix)]
    #[test]
    fn output_within_captures_a_finished_command() {
        let output = output_within(sh("echo out; echo err >&2; exit 3"), PACTL_TIMEOUT)
            .unwrap()
            .unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(output.stdout, b"out\n");
        assert_eq!(output.stderr, b"err\n");
    }

    #[cfg(unix)]
    #[test]
    fn output_within_reads_more_than_a_pipe_buffer() {
        let output = output_within(sh("head -c 300000 /dev/zero"), PACTL_TIMEOUT)
            .unwrap()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout.len(), 300_000);
    }

    #[cfg(unix)]
    #[test]
    fn output_within_kills_a_command_that_does_not_finish() {
        let started = std::time::Instant::now();
        let output = output_within(sh("sleep 30"), std::time::Duration::from_millis(100)).unwrap();
        assert!(output.is_none());
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn only_a_denial_keeps_the_capture_off() {
        assert!(MicrophoneAccess::Granted.allows_capture());
        assert!(MicrophoneAccess::Undetermined.allows_capture());
        assert!(MicrophoneAccess::Unknown.allows_capture());
        assert!(!MicrophoneAccess::Denied.allows_capture());
    }

    /// The macOS bundle's Info.plist template (`scripts/bundle-macos.sh`).
    const INFO_PLIST: &str = include_str!("../../macos/Info.plist");

    /// The element right after `<key>{key}</key>` in [`INFO_PLIST`].
    fn plist_value(key: &str) -> &'static str {
        let tag = format!("<key>{key}</key>");
        let start = INFO_PLIST.find(&tag).unwrap_or_else(|| panic!("no {key}")) + tag.len();
        let rest = INFO_PLIST[start..].trim_start();
        let end = rest.find('\n').unwrap_or(rest.len());
        rest[..end].trim_end()
    }

    #[test]
    fn info_plist_has_what_the_microphone_prompt_needs() {
        assert_eq!(
            plist_value("CFBundleExecutable"),
            format!("<string>{}</string>", env!("CARGO_BIN_NAME"))
        );
        assert_eq!(plist_value("LSUIElement"), "<true/>");
        let usage = plist_value("NSMicrophoneUsageDescription");
        assert_eq!(
            usage,
            format!(
                "<string>{}</string>",
                Text::MicUsageDescription.render(Lang::En)
            ),
            "the plist's prompt text is the catalogue's English"
        );
        assert!(plist_value("CFBundleIdentifier").starts_with("<string>"));
        assert_eq!(
            plist_value("CFBundleShortVersionString"),
            "<string>@VERSION@</string>",
            "the bundle script substitutes the version"
        );
    }

    #[test]
    fn info_plist_declares_english_and_russian() {
        assert_eq!(
            plist_value("CFBundleDevelopmentRegion"),
            "<string>en</string>"
        );
        let tag = "<key>CFBundleLocalizations</key>";
        let start = INFO_PLIST.find(tag).expect("no CFBundleLocalizations") + tag.len();
        let rest = INFO_PLIST[start..].trim_start();
        let end = rest.find("</array>").expect("not an array") + "</array>".len();
        let languages: Vec<&str> = rest[..end]
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("<string>"))
            .collect();
        assert!(rest.starts_with("<array>"), "{rest}");
        assert_eq!(languages, ["<string>en</string>", "<string>ru</string>"]);
    }

    /// The Russian strings file the bundle script copies to
    /// `Contents/Resources/ru.lproj`.
    const RU_INFO_PLIST_STRINGS: &str = include_str!("../../macos/ru.lproj/InfoPlist.strings");

    #[test]
    fn the_russian_strings_file_holds_the_catalogue_prompt_text() {
        // Its one key-value line; the rest is a comment.
        let lines: Vec<&str> = RU_INFO_PLIST_STRINGS
            .lines()
            .filter(|line| line.starts_with('"'))
            .collect();
        assert_eq!(
            lines,
            [format!(
                "\"NSMicrophoneUsageDescription\" = \"{}\";",
                Text::MicUsageDescription.render(Lang::Ru)
            )]
        );
        let ru = Text::MicUsageDescription.render(Lang::Ru);
        assert!(!ru.contains(['"', '\\']), "nothing to escape: {ru}");
    }

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn endpoint_tags_keep_only_safe_characters() {
        assert_eq!(endpoint_tag("wayland-0", "none"), "wayland-0");
        assert_eq!(endpoint_tag(":0.1", "none"), "_0.1");
        assert_eq!(endpoint_tag("a/b\\c d", "none"), "a_b_c_d");
        assert_eq!(endpoint_tag("Ann Müller", "user"), "Ann_M_ller");
        assert_eq!(endpoint_tag("", "none"), "none");
        assert_eq!(endpoint_tag(&"x".repeat(100), "none").len(), 64);
    }

    #[test]
    fn the_install_works_under_local_app_data() {
        assert_eq!(
            install_work_root(std::path::Path::new("C/Users/ann/AppData/Local")),
            std::path::Path::new("C/Users/ann/AppData/Local")
                .join("sound-babound")
                .join("vbcable-install")
        );
        assert!(INSTALL_MUTEX.starts_with(r"Global\"));
        assert!(!INSTALL_MUTEX[r"Global\".len()..].contains('\\'));
    }

    #[test]
    fn win32_codes_come_out_of_their_hresults() {
        // HRESULT_FROM_WIN32(ERROR_CANCELLED) and (ERROR_ACCESS_DENIED).
        assert_eq!(win32_code_of(0x8007_04C7_u32 as i32), Some(1223));
        assert_eq!(win32_code_of(0x8007_0005_u32 as i32), Some(5));
        // Another facility, and success, carry none.
        assert_eq!(win32_code_of(0x8004_0005_u32 as i32), None);
        assert_eq!(win32_code_of(0), None);
        assert_eq!(win32_code_of(0x0007_0005), None);
    }

    #[test]
    fn an_existing_or_foreign_install_mutex_is_busy() {
        assert!(install_lock_busy(Some(win32::ALREADY_EXISTS)));
        assert!(install_lock_busy(Some(win32::ACCESS_DENIED)));
        assert!(!install_lock_busy(Some(win32::SHARING_VIOLATION)));
        assert!(!install_lock_busy(None));
    }

    #[test]
    fn only_a_cancelled_launch_is_a_dismissed_prompt() {
        use crate::install::os_error::OsStep;
        use crate::install::{LaunchError, OsError};
        assert_eq!(
            launch_error(Some(win32::CANCELLED), "cancelled"),
            LaunchError::Cancelled
        );
        assert_eq!(
            launch_error(Some(win32::ACCESS_DENIED), "denied"),
            LaunchError::Other(OsError::os("denied"))
        );
        let odd = launch_error(None, "odd");
        assert_eq!(odd, LaunchError::Other(OsError::os("odd")));
        let LaunchError::Other(error) = odd else {
            panic!("not a failure");
        };
        assert_eq!(error.what, OsStep::Os);
        assert_eq!(error.to_string(), "odd");
    }

    #[test]
    fn sharing_violations_and_denied_deletes_mean_in_use() {
        assert!(file_in_use(Some(win32::SHARING_VIOLATION)));
        assert!(file_in_use(Some(win32::ACCESS_DENIED)));
        assert!(!file_in_use(Some(win32::ALREADY_EXISTS)));
        assert!(!file_in_use(Some(2))); // ERROR_FILE_NOT_FOUND
        assert!(!file_in_use(None));
    }

    #[test]
    fn programs_are_exe_files_in_any_case() {
        use std::path::Path;
        assert!(is_program(Path::new("VBCABLE_Setup_x64.exe")));
        assert!(is_program(Path::new("dir/SETUP.EXE")));
        assert!(!is_program(Path::new("vbMmeCable64_win10.inf")));
        assert!(!is_program(Path::new("exe")));
        assert!(!is_program(Path::new("setup.exe.txt")));
    }

    #[test]
    fn wide_strings_end_with_one_nul_and_refuse_an_inner_one() {
        assert_eq!(
            nul_terminated("runas".encode_utf16()),
            Some(vec![114, 117, 110, 97, 115, 0])
        );
        assert_eq!(nul_terminated("".encode_utf16()), Some(vec![0]));
        assert_eq!(
            nul_terminated("ä€".encode_utf16()),
            Some(vec![0xE4, 0x20AC, 0])
        );
        assert_eq!(nul_terminated("-i\0-h".encode_utf16()), None);
    }

    #[test]
    fn the_instance_lives_in_a_per_user_dir() {
        let (runtime, cache_dir) = per_user_dirs();
        let cache = Some(cache_dir.clone());
        assert_eq!(
            instance_dir(Some(runtime.clone().into_os_string()), cache.clone()),
            Some(runtime.join("sound-babound"))
        );
        let in_cache = Some(cache_dir.join("sound-babound"));
        assert_eq!(instance_dir(Some("".into()), cache.clone()), in_cache);
        assert_eq!(instance_dir(Some("run".into()), cache.clone()), in_cache);
        assert_eq!(instance_dir(None, cache), in_cache);
        // Never the shared temp dir.
        assert_eq!(instance_dir(None, None), None);
        assert_eq!(instance_dir(None, Some("cache".into())), None);
    }

    #[test]
    fn the_instance_is_per_desktop_session() {
        assert_eq!(
            instance_name(env(&[("WAYLAND_DISPLAY", "wayland-0"), ("DISPLAY", ":0")])),
            "instance-wayland-0"
        );
        assert_eq!(instance_name(env(&[("DISPLAY", ":1")])), "instance-_1");
        assert_eq!(
            instance_name(env(&[("WAYLAND_DISPLAY", ""), ("DISPLAY", ":0")])),
            "instance-_0"
        );
        assert_eq!(instance_name(env(&[])), "instance-none");
    }

    /// An environment of raw byte values, for `posix_language_tag`.
    fn bytes_env<'a>(pairs: &'a [(&'a str, &'a [u8])]) -> impl Fn(&str) -> Option<Vec<u8>> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value.to_vec())
        }
    }

    #[test]
    fn the_posix_language_comes_from_the_locale_or_language() {
        let tag = |pairs: &[(&str, &[u8])]| posix_language_tag(bytes_env(pairs));
        // The first non-empty locale variable is the tag.
        assert_eq!(tag(&[("LANG", b"ru_RU.UTF-8")]), Some("ru_RU.UTF-8".into()));
        assert_eq!(
            tag(&[
                ("LC_ALL", b"de_DE"),
                ("LC_MESSAGES", b"ru_RU"),
                ("LANG", b"en_US")
            ]),
            Some("de_DE".into())
        );
        assert_eq!(
            tag(&[
                ("LC_ALL", b""),
                ("LC_MESSAGES", b"ru_RU"),
                ("LANG", b"en_US")
            ]),
            Some("ru_RU".into())
        );
        assert_eq!(
            tag(&[("LC_MESSAGES", b""), ("LANG", b"ru_RU")]),
            Some("ru_RU".into())
        );
        // No locale, or C or POSIX: no tag, and LANGUAGE is ignored.
        assert_eq!(tag(&[]), None);
        assert_eq!(tag(&[("LANGUAGE", b"ru")]), None);
        assert_eq!(tag(&[("LANG", b""), ("LANGUAGE", b"ru")]), None);
        for locale in [&b"C"[..], b"C.UTF-8", b"POSIX", b"POSIX.UTF-8"] {
            assert_eq!(tag(&[("LANG", locale), ("LANGUAGE", b"ru")]), None);
            assert_eq!(tag(&[("LC_ALL", locale), ("LANG", b"ru_RU")]), None);
        }
        // Otherwise LANGUAGE's first non-empty entry decides.
        assert_eq!(
            tag(&[("LANG", b"en_US.UTF-8"), ("LANGUAGE", b"ru:en")]),
            Some("ru".into())
        );
        assert_eq!(
            tag(&[("LANG", b"ru_RU.UTF-8"), ("LANGUAGE", b"en_GB:ru")]),
            Some("en_GB".into())
        );
        assert_eq!(
            tag(&[("LANG", b"en_US"), ("LANGUAGE", b"::ru:en")]),
            Some("ru".into())
        );
        // Separators only, or an invalid first entry: no tag.
        assert_eq!(tag(&[("LANG", b"ru_RU"), ("LANGUAGE", b"::")]), None);
        assert_eq!(
            tag(&[("LANG", b"ru_RU"), ("LANGUAGE", b"\xff\xfe:ru")]),
            None
        );
        // An empty LANGUAGE does not count.
        assert_eq!(
            tag(&[("LANG", b"ru_RU"), ("LANGUAGE", b"")]),
            Some("ru_RU".into())
        );
        // An invalid locale gives no tag.
        assert_eq!(tag(&[("LANG", b"ru_\xff")]), None);
        // Through `Lang`.
        let lang = |pairs: &[(&str, &[u8])]| crate::lang::Lang::from_preferred(tag(pairs));
        assert_eq!(lang(&[("LANG", b"ru_RU.UTF-8")]), crate::lang::Lang::Ru);
        assert_eq!(
            lang(&[("LANG", b"C"), ("LANGUAGE", b"ru")]),
            crate::lang::Lang::En
        );
        assert_eq!(lang(&[]), crate::lang::Lang::En);
    }

    #[test]
    fn the_first_multi_string_entry_is_the_preferred_language() {
        let units = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
        assert_eq!(
            first_multi_sz(&units("ru-RU\0en-US\0\0")),
            Some("ru-RU".into())
        );
        assert_eq!(first_multi_sz(&units("en-US\0\0")), Some("en-US".into()));
        // No terminator still reads the one string.
        assert_eq!(first_multi_sz(&units("ru")), Some("ru".into()));
        assert_eq!(first_multi_sz(&units("\0\0")), None);
        assert_eq!(first_multi_sz(&[]), None);
        // A lone surrogate is not text.
        assert_eq!(first_multi_sz(&[0xD800, 0, 0]), None);
    }

    #[test]
    fn the_activation_token_comes_from_the_launch_environment() {
        assert_eq!(
            activation_token(env(&[
                ("XDG_ACTIVATION_TOKEN", "wl-1"),
                ("DESKTOP_STARTUP_ID", "x-1")
            ])),
            Some("wl-1".to_string())
        );
        assert_eq!(
            activation_token(env(&[
                ("XDG_ACTIVATION_TOKEN", ""),
                ("DESKTOP_STARTUP_ID", "x-1")
            ])),
            Some("x-1".to_string())
        );
        assert_eq!(activation_token(env(&[])), None);
    }

    #[test]
    fn attach_parent_console_is_safe_to_call_twice() {
        attach_parent_console();
        attach_parent_console();
    }

    #[test]
    fn virtual_input_exclusions_start_with_the_pattern() {
        let exclusions = virtual_input_exclusions("My Cable");
        assert_eq!(exclusions.first().map(String::as_str), Some("My Cable"));
        let defaults = virtual_input_exclusions(default_virtual_device());
        assert_eq!(defaults[0], default_virtual_device());
    }

    #[test]
    fn wayland_session_type_means_wayland() {
        assert!(is_wayland_env(env(&[("XDG_SESSION_TYPE", "wayland")])));
        assert!(is_wayland_env(env(&[("XDG_SESSION_TYPE", " Wayland ")])));
        assert!(is_wayland_env(env(&[
            ("XDG_SESSION_TYPE", "wayland"),
            ("WAYLAND_DISPLAY", "wayland-0"),
        ])));
    }

    #[test]
    fn x11_session_type_wins_over_wayland_display() {
        assert!(!is_wayland_env(env(&[("XDG_SESSION_TYPE", "x11")])));
        assert!(!is_wayland_env(env(&[
            ("XDG_SESSION_TYPE", "x11"),
            ("WAYLAND_DISPLAY", "wayland-0"),
        ])));
    }

    #[test]
    fn wayland_display_decides_without_a_known_session_type() {
        assert!(is_wayland_env(env(&[("WAYLAND_DISPLAY", "wayland-0")])));
        assert!(is_wayland_env(env(&[
            ("XDG_SESSION_TYPE", "unspecified"),
            ("WAYLAND_DISPLAY", "wayland-1"),
        ])));
        assert!(!is_wayland_env(env(&[("WAYLAND_DISPLAY", "")])));
        assert!(!is_wayland_env(env(&[])));
    }

    #[test]
    fn load_module_arguments_name_the_devices() {
        assert_eq!(
            null_sink_args(),
            [
                "load-module",
                "module-null-sink",
                "sink_name=sound_babound_sink",
                "sink_properties=\"device.description='Sound-Babound Sink'\"",
            ]
        );
        assert_eq!(
            remap_source_args(),
            [
                "load-module",
                "module-remap-source",
                "master=sound_babound_sink.monitor",
                "source_name=sound_babound_mic",
                "source_properties=\"device.description='Sound-Babound Mic'\"",
            ]
        );
        assert_eq!(list_modules_args(), ["list", "short", "modules"]);
        assert_eq!(unload_module_args(42), ["unload-module", "42"]);
    }

    #[test]
    fn module_ids_parse_from_load_module_output() {
        assert_eq!(parse_module_id("536870913\n").ok(), Some(536_870_913));
        assert_eq!(parse_module_id(" 7 ").ok(), Some(7));
        assert!(parse_module_id("").is_err());
        assert!(parse_module_id("Failure: Module initialization failed").is_err());
    }

    #[test]
    fn stale_modules_are_found_remap_sources_first() {
        let list = "\
0\tmodule-device-restore\t\t
12\tmodule-null-sink\tsink_name=sound_babound_sink sink_properties=\"device.description='Sound-Babound Sink'\"\t1
13\tmodule-remap-source\tmaster=sound_babound_sink.monitor source_name=sound_babound_mic source_properties=\"device.description='Sound-Babound Mic'\"\t
20\tmodule-null-sink\tsink_name=\"sound_babound_sink\"
21\tmodule-remap-source\tsource_name='sound_babound_mic' master=sound_babound_sink.monitor
";
        assert_eq!(stale_modules(list), [13, 21, 12, 20]);
    }

    #[test]
    fn foreign_modules_are_not_stale() {
        let list = "\
1\tmodule-null-sink\tsink_name=other_sink
2\tmodule-null-sink\tsink_name=sound_babound_sink2
3\tmodule-remap-source\tmaster=sound_babound_sink.monitor source_name=someone_else
4\tmodule-loopback\tsink=sound_babound_sink
5\tmodule-null-sink\t
6\tmodule-remap-sink\tsink_name=sound_babound_sink
";
        assert!(stale_modules(list).is_empty());
    }

    #[test]
    fn malformed_module_lines_are_skipped() {
        let list = "\
garbage
\t\t
x\tmodule-null-sink\tsink_name=sound_babound_sink
-1\tmodule-null-sink\tsink_name=sound_babound_sink
9 module-null-sink sink_name=sound_babound_sink

7\tmodule-null-sink\tsink_name=sound_babound_sink
";
        assert_eq!(stale_modules(list), [7]);
        assert!(stale_modules("").is_empty());
    }

    /// A fake `pactl`: records every invocation and answers from `respond`.
    fn fake_pactl(
        calls: &Rc<RefCell<Vec<Vec<String>>>>,
        respond: impl Fn(&[String]) -> anyhow::Result<String>,
    ) -> impl FnMut(&[String]) -> anyhow::Result<String> {
        let calls = Rc::clone(calls);
        move |args| {
            calls.borrow_mut().push(args.to_vec());
            respond(args)
        }
    }

    fn healthy_pactl(list: &'static str) -> impl Fn(&[String]) -> anyhow::Result<String> {
        move |args| match args[0].as_str() {
            "list" => Ok(list.to_string()),
            "load-module" if args[1] == "module-null-sink" => Ok("31\n".to_string()),
            "load-module" => Ok("32\n".to_string()),
            _ => Ok(String::new()),
        }
    }

    /// The fake sound server's `list short modules` lines.
    type Modules = Rc<RefCell<Vec<String>>>;

    /// A fake sound server behind `pactl`, starting with the `initial`
    /// `list short modules` lines: `load-module` adds a module with the next
    /// index (31, 32, ...), `unload-module` removes one and `list` prints the
    /// loaded ones. Clearing the returned lines simulates a server restart.
    fn live_pactl(initial: &[&str]) -> (Modules, impl Fn(&[String]) -> anyhow::Result<String>) {
        let modules = Rc::new(RefCell::new(
            initial
                .iter()
                .map(|line| line.to_string())
                .collect::<Vec<_>>(),
        ));
        let next = RefCell::new(31u32);
        let server = Rc::clone(&modules);
        let respond = move |args: &[String]| -> anyhow::Result<String> {
            let mut modules = server.borrow_mut();
            match args[0].as_str() {
                "list" => Ok(modules.iter().map(|line| format!("{line}\n")).collect()),
                "load-module" => {
                    let id = *next.borrow();
                    *next.borrow_mut() += 1;
                    let line = if args[1] == "module-null-sink" {
                        format!("{id}\tmodule-null-sink\tsink_name={PACTL_SINK_NAME}")
                    } else {
                        format!("{id}\tmodule-remap-source\tsource_name={PACTL_SOURCE_NAME}")
                    };
                    modules.push(line);
                    Ok(format!("{id}\n"))
                }
                "unload-module" => {
                    let prefix = format!("{}\t", args[1]);
                    modules.retain(|line| !line.starts_with(&prefix));
                    Ok(String::new())
                }
                _ => Ok(String::new()),
            }
        };
        (modules, respond)
    }

    #[test]
    fn create_unloads_stale_modules_then_loads_sink_then_source() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let (modules, server) = live_pactl(&[
            "4\tmodule-null-sink\tsink_name=sound_babound_sink",
            "5\tmodule-remap-source\tsource_name=sound_babound_mic",
        ]);
        let device = PactlDevice::create(fake_pactl(&calls, server));
        let mut device = device.ok();
        assert_eq!(device.as_ref().map(|d| (d.sink, d.source)), Some((31, 32)));
        assert_eq!(
            *calls.borrow(),
            [
                list_modules_args(),
                unload_module_args(5),
                unload_module_args(4),
                null_sink_args(),
                remap_source_args(),
            ]
        );
        assert_eq!(device.as_mut().map(PactlDevice::is_loaded), Some(true));
        calls.borrow_mut().clear();
        drop(device);
        assert_eq!(
            *calls.borrow(),
            [
                list_modules_args(),
                unload_module_args(32),
                unload_module_args(31)
            ],
            "the source unloads before the sink it reads from"
        );
        assert!(modules.borrow().is_empty());
    }

    #[test]
    fn drop_tries_the_sink_even_when_the_source_unload_fails() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let (_modules, server) = live_pactl(&[]);
        let device = PactlDevice::create(fake_pactl(&calls, move |args| {
            if args == unload_module_args(32).as_slice() {
                anyhow::bail!("no such module");
            }
            server(args)
        }));
        assert!(device.is_ok());
        calls.borrow_mut().clear();
        drop(device);
        assert_eq!(
            *calls.borrow(),
            [
                list_modules_args(),
                unload_module_args(32),
                unload_module_args(31)
            ]
        );
    }

    #[test]
    fn after_a_server_restart_the_device_is_gone_and_drop_unloads_nothing() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let (modules, server) = live_pactl(&[]);
        let device = PactlDevice::create(fake_pactl(&calls, server));
        let mut device = device.ok();
        // The restarted server reuses the indices for its own modules.
        *modules.borrow_mut() = vec![
            "31\tmodule-device-restore\t".to_string(),
            "32\tmodule-null-sink\tsink_name=someone_else".to_string(),
        ];
        assert_eq!(device.as_mut().map(PactlDevice::is_loaded), Some(false));
        calls.borrow_mut().clear();
        drop(device);
        assert_eq!(*calls.borrow(), [list_modules_args()]);
        assert_eq!(modules.borrow().len(), 2, "foreign modules stay loaded");
    }

    #[test]
    fn a_missing_module_counts_as_gone() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let (modules, server) = live_pactl(&[]);
        let device = PactlDevice::create(fake_pactl(&calls, server));
        let mut device = device.ok();
        modules
            .borrow_mut()
            .retain(|line| !line.starts_with("32\t"));
        assert_eq!(device.as_mut().map(PactlDevice::is_loaded), Some(false));
        calls.borrow_mut().clear();
        drop(device);
        assert_eq!(
            *calls.borrow(),
            [list_modules_args(), unload_module_args(31)]
        );
    }

    #[test]
    fn an_unanswered_list_keeps_the_device_and_unloads_nothing() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let (_modules, server) = live_pactl(&[]);
        let answering = Rc::new(RefCell::new(true));
        let up = Rc::clone(&answering);
        let device = PactlDevice::create(fake_pactl(&calls, move |args| {
            if !*up.borrow() {
                anyhow::bail!("pactl list did not finish within 3s");
            }
            server(args)
        }));
        let mut device = device.ok();
        *answering.borrow_mut() = false;
        assert_eq!(device.as_mut().map(PactlDevice::is_loaded), Some(true));
        calls.borrow_mut().clear();
        drop(device);
        assert_eq!(*calls.borrow(), [list_modules_args()]);
    }

    #[test]
    fn a_failed_source_load_unloads_the_sink() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let healthy = healthy_pactl("");
        let result = PactlDevice::create(fake_pactl(&calls, move |args| {
            if args == remap_source_args().as_slice() {
                anyhow::bail!("pactl exited with status 1: Module initialization failed");
            }
            healthy(args)
        }));
        let err = result.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(err.contains("Module initialization failed"), "{err}");
        assert_eq!(
            *calls.borrow(),
            [
                list_modules_args(),
                null_sink_args(),
                remap_source_args(),
                unload_module_args(31),
            ]
        );
    }

    #[test]
    fn a_failing_pactl_is_an_error_before_anything_loads() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let result = PactlDevice::create(fake_pactl(&calls, |_| anyhow::bail!("pactl not found")));
        assert!(result.is_err());
        assert_eq!(*calls.borrow(), [list_modules_args()]);
    }

    #[test]
    fn a_failed_stale_unload_is_an_error() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let healthy = healthy_pactl("8\tmodule-null-sink\tsink_name=sound_babound_sink\n");
        let result = PactlDevice::create(fake_pactl(&calls, move |args| {
            if args[0] == "unload-module" {
                anyhow::bail!("pactl exited with status 1");
            }
            healthy(args)
        }));
        assert!(result.is_err());
        assert_eq!(
            *calls.borrow(),
            [list_modules_args(), unload_module_args(8)]
        );
    }

    #[test]
    fn a_garbled_sink_index_is_an_error() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let result = PactlDevice::create(fake_pactl(&calls, |args| match args[0].as_str() {
            "list" => Ok(String::new()),
            _ => Ok("oops".to_string()),
        }));
        assert!(result.is_err());
        assert_eq!(*calls.borrow(), [list_modules_args(), null_sink_args()]);
    }

    #[test]
    #[cfg(not(target_os = "linux"))]
    fn create_virtual_mic_is_none_off_linux() {
        assert!(create_virtual_mic().is_ok_and(|mic| mic.is_none()));
    }
}
