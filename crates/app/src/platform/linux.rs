//! Linux glue.

use std::cell::RefCell;
use std::io::ErrorKind;
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use gtk::glib;
use winit::event_loop::ActiveEventLoop;
use winit::platform::startup_notify::WindowAttributesExtStartupNotify;
use winit::platform::wayland::ActiveEventLoopExtWayland;
use winit::window::{ActivationToken, WindowAttributes};

use super::{HotkeyKeys, HotkeyStyle};
use crate::lang::Lang;
use crate::lifecycle::OpenPlatform;
use crate::text::Text;
use crate::tray::{TrayHost, TrayModel};
use crate::tray_menu::IconTray;

/// No-op: a Linux binary always keeps the console it was launched from.
pub fn attach_parent_console() {}

/// The window lifecycle's platform: the backend the winit loop runs on.
pub fn open_platform(event_loop: &ActiveEventLoop) -> OpenPlatform {
    if event_loop.is_wayland() {
        OpenPlatform::Wayland
    } else {
        OpenPlatform::X11
    }
}

/// Hands a new window the activation token of the launch or show request
/// that opens it, so the compositor (Wayland) or the window manager (X11
/// startup notification) may give it the focus.
pub fn with_activation_token(
    attributes: WindowAttributes,
    token: Option<&str>,
) -> WindowAttributes {
    match token {
        Some(token) => {
            attributes.with_activation_token(ActivationToken::from_raw(token.to_string()))
        }
        None => attributes,
    }
}

/// How long the tray thread may take to initialize GTK and create the icon.
const TRAY_START_TIMEOUT: Duration = Duration::from_secs(5);

thread_local! {
    /// The tray icon, on the GTK thread only.
    static TRAY: RefCell<Option<IconTray>> = const { RefCell::new(None) };
}

/// Starts the tray on a GTK thread of its own: it initializes GTK, creates
/// the icon and runs `gtk::main`, so the tray keeps working while the winit
/// loop has no window. Fails if GTK cannot start (no display) or the icon
/// cannot be created.
pub fn start_tray(model: &TrayModel) -> anyhow::Result<Box<dyn TrayHost>> {
    let (started, start) = mpsc::channel();
    let model = model.clone();
    thread::Builder::new()
        .name("gtk-tray".to_string())
        .spawn(move || {
            if let Err(err) = gtk::init() {
                let _ = started.send(Err(anyhow!("could not start GTK for the tray: {err}")));
                return;
            }
            match IconTray::create(&model) {
                Ok(tray) => TRAY.with(|slot| *slot.borrow_mut() = Some(tray)),
                Err(err) => {
                    let _ = started.send(Err(err));
                    return;
                }
            }
            // Reported from inside the main loop: from then on the loop owns
            // the default context, so every `invoke` from another thread
            // runs here, never on the caller's thread.
            glib::idle_add_once(move || {
                let _ = started.send(Ok(()));
            });
            gtk::main();
            // Drops the icon on its own thread.
            TRAY.with(|slot| slot.borrow_mut().take());
        })
        .context("could not start the tray thread")?;
    match start.recv_timeout(TRAY_START_TIMEOUT) {
        Ok(Ok(())) => Ok(Box::new(GtkTray)),
        Ok(Err(err)) => Err(err),
        Err(_) => bail!("the tray thread did not start within {TRAY_START_TIMEOUT:?}"),
    }
}

/// The handle of the GTK thread's tray: each model goes to the thread
/// through the default main context, which the thread runs.
struct GtkTray;

impl TrayHost for GtkTray {
    fn set_model(&mut self, model: &TrayModel) {
        let model = model.clone();
        glib::MainContext::default().invoke(move || {
            TRAY.with(|slot| {
                if let Some(tray) = slot.borrow_mut().as_mut() {
                    tray.set_model(&model);
                }
            });
        });
    }
}

impl Drop for GtkTray {
    /// Removes the icon and ends `gtk::main`; the thread then exits. It is
    /// not joined: the shutdown never waits on GTK.
    fn drop(&mut self) {
        glib::MainContext::default().invoke(|| {
            TRAY.with(|slot| slot.borrow_mut().take());
            gtk::main_quit();
        });
    }
}

/// Whether the desktop session is Wayland, judged by `XDG_SESSION_TYPE`
/// and `WAYLAND_DISPLAY`.
pub fn is_wayland_session() -> bool {
    super::is_wayland_env(|key| std::env::var_os(key))
}

/// Global hotkeys are X11 key grabs, which Wayland does not deliver to
/// other applications, so they are unsupported on Wayland.
pub fn global_hotkeys_supported() -> bool {
    !is_wayland_session()
}

/// The mic sink's device when the config names none: the null sink the app
/// creates through `pactl`.
pub fn default_virtual_device() -> &'static str {
    super::PACTL_SINK_NAME
}

/// No preference: the default pattern names the app's own sink.
pub fn default_virtual_device_preference() -> Option<&'static str> {
    None
}

/// The inputs the capture must never open: the pattern (which also matches
/// the null sink's monitor) and the remapped source that call apps record.
pub fn virtual_input_exclusions(pattern: &str) -> Vec<String> {
    vec![pattern.to_string(), "sound_babound_mic".to_string()]
}

/// The UI language: the POSIX locale's (`LC_ALL`, `LC_MESSAGES`, `LANG`),
/// or `LANGUAGE`'s first entry when a locale other than `C` is set (see
/// [`super::posix_language_tag`]).
pub fn system_language() -> Lang {
    use std::os::unix::ffi::OsStringExt;

    Lang::from_preferred(super::posix_language_tag(|key| {
        std::env::var_os(key).map(OsStringExt::into_vec)
    }))
}

/// What the user does to get the virtual microphone.
pub fn virtual_mic_hint() -> Text {
    Text::MicHintLinux
}

/// The tray status when no output matches the virtual device pattern: the
/// app creates the device itself, so creating it failed (the log says why).
pub fn virtual_mic_not_found() -> Text {
    Text::MicNotFoundLinux
}

/// What `mic-check` suggests when no output matches the virtual device
/// pattern.
pub fn virtual_device_missing_hint() -> Text {
    Text::MissingHintLinux
}

/// Runs `pactl` with `args` and returns its stdout. A missing `pactl`, a
/// non-zero exit (with pactl's stderr) and a call that does not finish within
/// [`super::PACTL_TIMEOUT`] (a sound server that stopped answering) are
/// errors.
fn run_pactl(args: &[String]) -> anyhow::Result<String> {
    let mut command = Command::new("pactl");
    command.args(args);
    let output = match super::output_within(command, super::PACTL_TIMEOUT) {
        Ok(Some(output)) => output,
        Ok(None) => bail!(
            "pactl {} did not finish within {:?}; the sound server is not answering",
            args.join(" "),
            super::PACTL_TIMEOUT
        ),
        Err(err) if err.kind() == ErrorKind::NotFound => {
            bail!("pactl not found: install pulseaudio-utils (or pipewire-pulse's pactl)")
        }
        Err(err) => return Err(err).context("could not run pactl"),
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "pactl {} failed ({}): {}",
            args.join(" "),
            output.status,
            stderr.trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The real `pactl` runner a [`VirtualMic`] holds.
type PactlRunner = fn(&[String]) -> anyhow::Result<String>;

/// The virtual microphone "Sound-Babound Mic": a null sink the mic sink
/// plays into and a source remapped from its monitor, created through
/// `pactl` (so it works on PulseAudio and pipewire-pulse alike).
///
/// Dropping it unloads both modules, the source first, if they are still
/// loaded.
///
/// It holds the device lock (see [`super::lock_device`]) for as long as it
/// lives, so only one process at a time owns the modules. The fields drop in
/// order: the modules are unloaded before the lock is released.
pub struct VirtualMic {
    device: super::PactlDevice<PactlRunner>,
    _lock: std::fs::File,
}

impl VirtualMic {
    /// Takes the device lock (failing if another instance holds it), unloads
    /// modules a crashed run left behind, then loads the null sink and the
    /// remap source.
    pub fn create() -> anyhow::Result<Self> {
        let path = super::device_lock_path(std::env::var_os("XDG_RUNTIME_DIR"), dirs::cache_dir())
            .context(
                "found no per-user directory for the virtual mic's lock file \
                     (XDG_RUNTIME_DIR and HOME are not set)",
            )?;
        let lock = super::lock_device(&path)?;
        let run: PactlRunner = run_pactl;
        super::PactlDevice::create(run)
            .map(|device| Self {
                device,
                _lock: lock,
            })
            .context("could not create the virtual mic through pactl")
    }

    /// Whether both modules are still loaded (a sound server restart drops
    /// them). True when `pactl` cannot tell.
    pub fn is_present(&mut self) -> bool {
        self.device.is_loaded()
    }
}

/// Creates the virtual microphone. Always `Some` on success: Linux is the
/// one OS where the app makes the device itself.
pub fn create_virtual_mic() -> anyhow::Result<Option<VirtualMic>> {
    VirtualMic::create().map(Some)
}

/// The single-instance endpoint: a Unix socket.
pub type InstanceTransport = super::unix_endpoint::UnixTransport;

/// The single-instance lock file and socket of this user and desktop
/// session: `instance-<display>.lock` and `.sock` in a private
/// `sound-babound` directory (see [`super::instance_dir`]).
pub fn instance_endpoint() -> anyhow::Result<(std::path::PathBuf, InstanceTransport)> {
    let dir = super::instance_dir(std::env::var_os("XDG_RUNTIME_DIR"), dirs::cache_dir()).context(
        "found no per-user directory for the instance lock \
             (XDG_RUNTIME_DIR and HOME are not set)",
    )?;
    super::unix_endpoint::private_dir(&dir)
        .with_context(|| format!("could not prepare {}", dir.display()))?;
    let name = super::instance_name(|key| std::env::var_os(key));
    Ok((
        dir.join(format!("{name}.lock")),
        InstanceTransport::new(dir.join(format!("{name}.sock"))),
    ))
}

/// The app creates its own virtual device on Linux, so its presence is
/// never looked up.
pub fn detects_virtual_device() -> bool {
    false
}

/// The activation token the desktop gave this launch, which a second launch
/// forwards so the owner may raise its window.
pub fn launch_activation_token() -> Option<String> {
    super::activation_token(|key| std::env::var_os(key))
}

/// Which key a hotkey names: global-hotkey grabs an X11 hotkey on the keycode that the current
/// keyboard mapping gives its keysym, so it follows the layout.
pub fn hotkey_keys() -> HotkeyKeys {
    HotkeyKeys::Layout
}

/// Text labels; the Cmd modifier is the Super key on Linux.
pub fn hotkey_style() -> HotkeyStyle {
    HotkeyStyle::Text { meta: "Super" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkeys_name_cmd_super() {
        assert_eq!(hotkey_style(), HotkeyStyle::Text { meta: "Super" });
    }

    #[test]
    fn mic_defaults_target_the_pactl_device() {
        assert_eq!(default_virtual_device(), "sound_babound_sink");
        assert_eq!(default_virtual_device_preference(), None);
        assert_eq!(
            virtual_input_exclusions("sound_babound_sink"),
            ["sound_babound_sink", "sound_babound_mic"]
        );
        assert_eq!(virtual_mic_hint(), Text::MicHintLinux);
        assert!(
            virtual_mic_hint()
                .render(Lang::En)
                .contains("Sound-Babound Mic")
        );
        assert!(
            virtual_mic_hint()
                .render(Lang::Ru)
                .contains("«Sound-Babound Mic»")
        );
        assert_eq!(
            virtual_mic_not_found().render(Lang::En),
            "could not create it, see log"
        );
        assert_eq!(
            virtual_mic_not_found().render(Lang::Ru),
            "не удалось создать, см. журнал"
        );
        assert_eq!(virtual_device_missing_hint(), Text::MissingHintLinux);
    }
}
