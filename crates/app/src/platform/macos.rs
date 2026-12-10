//! macOS glue.

use std::sync::OnceLock;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{ClassType, MainThreadMarker, define_class, msg_send, sel};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use objc2_avf_audio::{AVAudioApplication, AVAudioApplicationRecordPermission};
use objc2_foundation::{NSAppleEventManager, NSLocale};
use tray_icon::TrayIconBuilder;
use winit::event_loop::{ActiveEventLoop, EventLoopBuilder};
use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};

use super::{DeviceSetup, HotkeyKeys, HotkeyStyle, MicrophoneAccess};
use crate::install::manifest::Arch;
use crate::lang::Lang;
use crate::lifecycle::OpenPlatform;
use crate::text::Text;
use crate::tray::{TrayHost, TrayModel};
use crate::tray_menu::IconTray;

/// No-op: a macOS binary always keeps the console it was launched from.
pub fn attach_parent_console() {}

/// Starts the app as an accessory: a menu bar item with no Dock icon and no
/// Cmd+Tab entry, for a bundle (which also says so with `LSUIElement`) and
/// the bare executable alike. [`set_regular`] gives it both while a window
/// exists.
pub fn prepare_event_loop<T: 'static>(builder: &mut EventLoopBuilder<T>) {
    builder.with_activation_policy(ActivationPolicy::Accessory);
}

/// The window lifecycle's platform.
pub fn open_platform(_event_loop: &ActiveEventLoop) -> OpenPlatform {
    OpenPlatform::MacOs
}

/// The tray lives on the main thread, created once the loop runs.
pub fn start_tray(model: &TrayModel) -> anyhow::Result<Box<dyn TrayHost>> {
    Ok(Box::new(IconTray::create(model)?))
}

/// Sets the app's activation policy. Only on the main thread, where the
/// event loop calls it.
fn set_activation_policy(policy: NSApplicationActivationPolicy) {
    let Some(mtm) = MainThreadMarker::new() else {
        tracing::debug!("the activation policy is only set on the main thread");
        return;
    };
    if !NSApplication::sharedApplication(mtm).setActivationPolicy(policy) {
        tracing::debug!(?policy, "the activation policy was not changed");
    }
}

/// A window exists: the app gets a Dock icon, a Cmd+Tab entry and its menu.
pub fn set_regular() {
    set_activation_policy(NSApplicationActivationPolicy::Regular);
}

/// The window is gone: back to a menu bar item only.
pub fn set_accessory() {
    set_activation_policy(NSApplicationActivationPolicy::Accessory);
}

/// Brings the app to the front (`activate` from macOS 14, which the system
/// may decline; `activateIgnoringOtherApps` before).
pub fn activate() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    if objc2::available!(macos = 14.0) {
        app.activate();
    } else {
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }
}

/// `kCoreEventClass` ('aevt').
const CORE_EVENT_CLASS: u32 = u32::from_be_bytes(*b"aevt");
/// `kAEReopenApplication` ('rapp'): a Dock click, or the bundle opened
/// again while it runs (LaunchServices does not start a second copy).
const REOPEN_APPLICATION: u32 = u32::from_be_bytes(*b"rapp");

/// What a reopen event does (in the app, post a show request).
static ON_REOPEN: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

define_class!(
    /// Receives the reopen Apple Event, which winit does not surface.
    #[unsafe(super(NSObject))]
    #[name = "SoundBaboundReopenHandler"]
    struct ReopenHandler;

    impl ReopenHandler {
        #[unsafe(method(handleReopen:withReplyEvent:))]
        fn handle_reopen(&self, _event: *mut AnyObject, _reply: *mut AnyObject) {
            if let Some(on_reopen) = ON_REOPEN.get() {
                on_reopen();
            }
        }
    }
);

/// Installs the handler of the reopen Apple Event, which calls `on_reopen`.
/// Call once the app has finished launching (in `resumed`), since
/// NSApplication installs its own handler while it launches. Later calls
/// keep the first callback.
pub fn install_reopen_handler(on_reopen: Box<dyn Fn() + Send + Sync>) {
    if ON_REOPEN.set(on_reopen).is_err() {
        return;
    }
    // SAFETY: `new` on an NSObject subclass with no ivars returns an
    // initialized object.
    let handler: Retained<ReopenHandler> = unsafe { msg_send![ReopenHandler::class(), new] };
    let manager = NSAppleEventManager::sharedAppleEventManager();
    // SAFETY: the selector names `handle_reopen`, whose two object
    // arguments match the event and reply descriptors the manager passes;
    // the class and id are FourCharCodes (u32).
    let () = unsafe {
        msg_send![
            &manager,
            setEventHandler: &*handler,
            andSelector: sel!(handleReopen:withReplyEvent:),
            forEventClass: CORE_EVENT_CLASS,
            andEventID: REOPEN_APPLICATION
        ]
    };
    // The manager does not retain its handlers; this one lives as long as
    // the process.
    let _ = Retained::into_raw(handler);
}

/// Sets a black tray icon as a template image, so the menu bar recolors it
/// for light and dark appearance.
pub fn with_tray_icon(builder: TrayIconBuilder) -> anyhow::Result<TrayIconBuilder> {
    Ok(builder.with_icon_templated(crate::icon::tray_icon([0, 0, 0])?))
}

/// The mic sink's device when the config names none: "Sound-Babound Mic",
/// the app's own loopback driver (`crates/mic-driver`), matched by name.
pub fn default_virtual_device() -> &'static str {
    "Sound-Babound Mic"
}

/// Which of the devices [`default_virtual_device`] names the mic sink
/// prefers: none, since the driver makes exactly one device.
pub fn default_virtual_device_preference() -> Option<&'static str> {
    None
}

/// The CoreAudio device UID of the Sound-Babound Mic driver's device
/// (`crates/mic-driver/src/ids.rs`, which a driver test checks against
/// this).
pub const DRIVER_DEVICE_UID: &str = "SoundBaboundMic_Device_UID";

/// The exact device UID the implicit target (no `[mic] virtual_device` in
/// the config) matches: the driver's, so a lookalike device that merely
/// carries its name is never taken for it.
pub fn default_virtual_device_uid() -> Option<&'static str> {
    Some(DRIVER_DEVICE_UID)
}

/// The inputs the capture must never open. A virtual cable's input carries
/// the same name as its output, so the pattern alone covers it. The engine
/// adds the driver's own device on top, whatever the pattern
/// (`BUILTIN_VIRTUAL_INPUTS`).
pub fn virtual_input_exclusions(pattern: &str) -> Vec<String> {
    vec![pattern.to_string()]
}

/// The UI language: the first of the user's preferred languages
/// (`NSLocale.preferredLanguages`).
pub fn system_language() -> Lang {
    let preferred = NSLocale::preferredLanguages();
    Lang::from_preferred(preferred.firstObject().map(|tag| tag.to_string()))
}

/// What the user does to get the virtual microphone.
pub fn virtual_mic_hint() -> Text {
    Text::MicHintMacos
}

/// How the user gets the virtual microphone: the driver the app bundle
/// carries, with the hint for a bundle that carries no installable one.
pub fn virtual_device_setup() -> DeviceSetup {
    DeviceSetup::Driver {
        hint: virtual_mic_hint(),
    }
}

/// The tray status when no output matches the virtual device pattern.
pub fn virtual_mic_not_found() -> Text {
    Text::MicNotFoundMacos
}

/// What `mic-check` suggests when no output matches the virtual device
/// pattern.
pub fn virtual_device_missing_hint() -> Text {
    Text::MissingHintMacos
}

/// The app's microphone permission. `AVAudioApplication` exists from
/// macOS 14; before that the permission cannot be read and is `Unknown`.
/// Reading it never prompts; opening the capture does.
pub fn microphone_access() -> MicrophoneAccess {
    if !objc2::available!(macos = 14.0) {
        return MicrophoneAccess::Unknown;
    }
    // SAFETY: the class exists on macOS 14 and later (checked above), and
    // `sharedInstance` and `recordPermission` have no preconditions.
    let permission = unsafe { AVAudioApplication::sharedInstance().recordPermission() };
    access_of(permission)
}

/// Maps AVFAudio's record permission onto [`MicrophoneAccess`].
fn access_of(permission: AVAudioApplicationRecordPermission) -> MicrophoneAccess {
    match permission {
        AVAudioApplicationRecordPermission::Granted => MicrophoneAccess::Granted,
        AVAudioApplicationRecordPermission::Denied => MicrophoneAccess::Denied,
        AVAudioApplicationRecordPermission::Undetermined => MicrophoneAccess::Undetermined,
        _ => MicrophoneAccess::Unknown,
    }
}

/// The machine's native architecture, for the bundled driver's slice
/// check: `hw.optional.arm64` reads 1 on Apple silicon, also for a process
/// under Rosetta, so an Intel-only driver is refused there. On an Intel
/// Mac the key reads 0 or does not exist.
pub fn native_arch() -> Option<Arch> {
    let mut value: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    // SAFETY: the name is NUL-terminated, `value` and `size` are valid for
    // writes and `size` is `value`'s size; no new value is set.
    let result = unsafe {
        libc::sysctlbyname(
            c"hw.optional.arm64".as_ptr(),
            (&raw mut value).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    let read = (result == 0 && size == std::mem::size_of::<libc::c_int>()).then_some(value);
    Some(arch_of(read))
}

/// The native architecture from `hw.optional.arm64`'s value (`None` when it
/// could not be read).
fn arch_of(arm64: Option<libc::c_int>) -> Arch {
    if arm64 == Some(1) {
        Arch::Arm64
    } else {
        Arch::X86_64
    }
}

/// The single-instance endpoint: a Unix socket.
pub type InstanceTransport = super::unix_endpoint::UnixTransport;

/// The single-instance lock file and socket: `instance.lock` and
/// `instance.sock` in a private `sound-babound` directory in the user's
/// cache directory.
pub fn instance_endpoint() -> anyhow::Result<(std::path::PathBuf, InstanceTransport)> {
    use anyhow::Context;
    let dir = dirs::cache_dir()
        .context("found no cache directory for the instance lock")?
        .join("sound-babound");
    super::unix_endpoint::private_dir(&dir)
        .with_context(|| format!("could not prepare {}", dir.display()))?;
    Ok((
        dir.join("instance.lock"),
        InstanceTransport::new(dir.join("instance.sock")),
    ))
}

/// Which key a hotkey names: global-hotkey registers a macOS hotkey by virtual key code, which is a
/// key position (`KeyA` is the key where a US layout has A).
pub fn hotkey_keys() -> HotkeyKeys {
    HotkeyKeys::Position
}

/// The macOS menu convention: modifier symbols, as in `⇧⌘1`.
pub fn hotkey_style() -> HotkeyStyle {
    HotkeyStyle::Symbols
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reopen_event_is_the_core_rapp_event() {
        assert_eq!(CORE_EVENT_CLASS, 0x6165_7674);
        assert_eq!(REOPEN_APPLICATION, 0x7261_7070);
    }

    #[test]
    fn only_a_read_arm64_flag_means_apple_silicon() {
        assert_eq!(arch_of(Some(1)), Arch::Arm64);
        assert_eq!(arch_of(Some(0)), Arch::X86_64);
        assert_eq!(arch_of(None), Arch::X86_64);
    }

    #[test]
    fn this_machine_has_a_native_arch() {
        let arch = native_arch().unwrap();
        // An x86_64 test binary may run natively or under Rosetta.
        if cfg!(target_arch = "aarch64") {
            assert_eq!(arch, Arch::Arm64);
        }
    }

    #[test]
    fn hotkeys_show_as_symbols() {
        assert_eq!(hotkey_style(), HotkeyStyle::Symbols);
    }

    #[test]
    fn mic_defaults_target_the_sound_babound_mic_driver() {
        assert_eq!(default_virtual_device(), "Sound-Babound Mic");
        assert_eq!(default_virtual_device_preference(), None);
        assert_eq!(
            default_virtual_device_uid(),
            Some("SoundBaboundMic_Device_UID")
        );
        assert_eq!(
            virtual_input_exclusions("Sound-Babound Mic"),
            ["Sound-Babound Mic"]
        );
        assert_eq!(virtual_input_exclusions("BlackHole"), ["BlackHole"]);
        assert_eq!(virtual_mic_hint(), Text::MicHintMacos);
        let hint = virtual_mic_hint().render(Lang::En);
        assert!(hint.contains("scripts/install-driver-macos.sh"), "{hint}");
        assert!(
            hint.contains("\"Sound-Babound Mic\" as the microphone"),
            "{hint}"
        );
        let hint = virtual_mic_hint().render(Lang::Ru);
        assert!(hint.contains("scripts/install-driver-macos.sh"), "{hint}");
        assert!(
            hint.contains("«Sound-Babound Mic» в качестве микрофона"),
            "{hint}"
        );
        assert_eq!(
            virtual_device_setup(),
            DeviceSetup::Driver {
                hint: virtual_mic_hint()
            }
        );
        assert_eq!(
            virtual_mic_not_found().render(Lang::En),
            "not found, install the Sound-Babound Mic driver"
        );
        assert_eq!(
            virtual_mic_not_found().render(Lang::Ru),
            "не найден, установите драйвер Sound-Babound Mic"
        );
        assert_eq!(virtual_device_missing_hint(), Text::MissingHintMacos);
        let missing = virtual_device_missing_hint().render(Lang::En);
        assert!(
            missing.contains("install the Sound-Babound Mic driver"),
            "{missing}"
        );
        assert!(missing.contains("BlackHole"), "{missing}");
        assert!(missing.contains("[mic] virtual_device"), "{missing}");
    }

    #[test]
    fn record_permission_maps_to_access() {
        use AVAudioApplicationRecordPermission as P;
        assert_eq!(access_of(P::Granted), MicrophoneAccess::Granted);
        assert_eq!(access_of(P::Denied), MicrophoneAccess::Denied);
        assert_eq!(access_of(P::Undetermined), MicrophoneAccess::Undetermined);
        assert_eq!(access_of(P(0)), MicrophoneAccess::Unknown);
    }

    #[test]
    fn microphone_access_reads_without_prompting() {
        // Only reads the recorded permission: no prompt, no audio. Any
        // answer is fine, as long as the lookup itself works.
        let _ = microphone_access();
    }
}
