//! Linux glue.

use std::io::ErrorKind;
use std::process::Command;

use anyhow::{Context, bail};

use super::{HotkeyKeys, HotkeyStyle};

/// No-op: a Linux binary always keeps the console it was launched from.
pub fn attach_parent_console() {}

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

/// What the user does to get the virtual microphone.
pub fn virtual_mic_hint() -> &'static str {
    "choose \"Sound-Babound Mic\" as the microphone in the call app"
}

/// The tray status when no output matches the virtual device pattern: the
/// app creates the device itself, so creating it failed (the log says why).
pub fn virtual_mic_not_found() -> &'static str {
    "could not create it, see log"
}

/// What `mic-check` suggests when no output matches the virtual device
/// pattern.
pub fn virtual_device_missing_hint() -> &'static str {
    "the tray creates it while the mic is on; mic-check does not, so start the tray with the mic on (or set [mic] virtual_device to an existing output)"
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

/// The activation token the desktop gave this launch, which a second launch
/// forwards so the owner may raise its window.
pub fn launch_activation_token() -> Option<String> {
    super::activation_token(|key| std::env::var_os(key))
}

/// Which key a hotkey names: global-hotkey grabs an X11 hotkey on the keycode that the current
/// keyboard mapping gives its keysym, so it follows the layout.
#[allow(dead_code)] // wired in task 12
pub fn hotkey_keys() -> HotkeyKeys {
    HotkeyKeys::Layout
}

/// Text labels; the Cmd modifier is the Super key on Linux.
#[allow(dead_code)] // wired in task 12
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
        assert!(virtual_mic_hint().contains("Sound-Babound Mic"));
        assert!(virtual_mic_not_found().contains("see log"));
    }
}
