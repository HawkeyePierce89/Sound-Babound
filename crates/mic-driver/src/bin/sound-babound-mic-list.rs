//! `sound-babound-mic-list`: prints one `<UID>\t<name>` line per CoreAudio
//! device, for the install, uninstall and notarize scripts (`system_profiler`
//! shows no device UIDs).
//!
//! It is an ordinary HAL client in its own process, so the plug-in itself
//! never calls the client-side HAL API. It only reads the device list and
//! each device's UID and name: it opens no stream. Any HAL error exits 1 with
//! a message on stderr, so a script never mistakes a failed listing for an
//! empty one.
//!
//! On other OSes it builds as a stub that prints "macOS only" and exits 1.

use std::process::ExitCode;

/// One output line: the device UID, a tab, the device name. Tabs, carriage
/// returns and newlines inside either field become spaces, so every device
/// is exactly one line with exactly two tab-separated fields.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn format_line(uid: &str, name: &str) -> String {
    format!("{}\t{}", one_field(uid), one_field(name))
}

/// `text` with every tab, carriage return and newline replaced by a space.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn one_field(text: &str) -> String {
    text.chars()
        .map(|c| {
            if matches!(c, '\t' | '\n' | '\r') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn main() -> ExitCode {
    use std::io::Write;

    let devices = match hal::devices() {
        Ok(devices) => devices,
        Err(error) => {
            eprintln!("sound-babound-mic-list: {error}");
            return ExitCode::FAILURE;
        }
    };
    let mut out = std::io::stdout().lock();
    for device in &devices {
        if let Err(error) = writeln!(out, "{}", format_line(&device.uid, &device.name)) {
            eprintln!("sound-babound-mic-list: writing the listing failed: {error}");
            return ExitCode::FAILURE;
        }
    }
    if let Err(error) = out.flush() {
        eprintln!("sound-babound-mic-list: writing the listing failed: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[cfg(not(target_os = "macos"))]
fn main() -> ExitCode {
    eprintln!("sound-babound-mic-list: macOS only");
    ExitCode::FAILURE
}

/// The HAL queries.
#[cfg(target_os = "macos")]
mod hal {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr::{self, NonNull};

    use objc2_core_audio::{
        AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectID,
        AudioObjectPropertyAddress, AudioObjectPropertySelector, kAudioDevicePropertyDeviceUID,
        kAudioHardwarePropertyDevices, kAudioObjectPropertyElementMain, kAudioObjectPropertyName,
        kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject,
    };
    use objc2_core_foundation::{CFRetained, CFString};

    /// The HAL's system object.
    const SYSTEM_OBJECT: AudioObjectID = kAudioObjectSystemObject as AudioObjectID;

    /// One device's UID and name.
    pub struct Device {
        pub uid: String,
        pub name: String,
    }

    /// Every device the HAL lists, in its order.
    pub fn devices() -> Result<Vec<Device>, String> {
        device_ids()?
            .into_iter()
            .map(|id| {
                Ok(Device {
                    uid: string_property(id, kAudioDevicePropertyDeviceUID, "UID")?,
                    name: string_property(id, kAudioObjectPropertyName, "name")?,
                })
            })
            .collect()
    }

    /// The global, main-element address of `selector`.
    fn address(selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress {
            mSelector: selector,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain,
        }
    }

    /// The system object's device list.
    fn device_ids() -> Result<Vec<AudioObjectID>, String> {
        let address = address(kAudioHardwarePropertyDevices);
        let mut size = 0u32;
        // SAFETY: the address and the size are valid for the call; no
        // qualifier is passed.
        let status = unsafe {
            AudioObjectGetPropertyDataSize(
                SYSTEM_OBJECT,
                NonNull::from(&address),
                0,
                ptr::null(),
                NonNull::from(&mut size),
            )
        };
        if status != 0 {
            return Err(format!(
                "reading the size of the device list failed (status {status})"
            ));
        }
        let entry = size_of::<AudioObjectID>();
        let count = size as usize / entry;
        if count == 0 {
            return Ok(Vec::new());
        }
        let mut ids: Vec<AudioObjectID> = vec![0; count];
        let mut size =
            u32::try_from(count * entry).map_err(|_| "the device list is too long".to_string())?;
        // SAFETY: `ids` holds `size` bytes of writable, aligned storage.
        let status = unsafe {
            AudioObjectGetPropertyData(
                SYSTEM_OBJECT,
                NonNull::from(&address),
                0,
                ptr::null(),
                NonNull::from(&mut size),
                NonNull::from(ids.as_mut_slice()).cast::<c_void>(),
            )
        };
        if status != 0 {
            return Err(format!("reading the device list failed (status {status})"));
        }
        ids.truncate(size as usize / entry);
        Ok(ids)
    }

    /// The CFString property `selector` of `object`, as text. `what` names it
    /// in the error.
    fn string_property(
        object: AudioObjectID,
        selector: AudioObjectPropertySelector,
        what: &str,
    ) -> Result<String, String> {
        let address = address(selector);
        let mut value: *const CFString = ptr::null();
        let mut size = size_of::<*const CFString>() as u32;
        // SAFETY: `value` is a writable CFStringRef slot of `size` bytes.
        let status = unsafe {
            AudioObjectGetPropertyData(
                object,
                NonNull::from(&address),
                0,
                ptr::null(),
                NonNull::from(&mut size),
                NonNull::from(&mut value).cast::<c_void>(),
            )
        };
        if status != 0 {
            return Err(format!(
                "reading the {what} of device {object} failed (status {status})"
            ));
        }
        let Some(string) = NonNull::new(value.cast_mut()) else {
            return Err(format!("device {object} has no {what}"));
        };
        // SAFETY: the HAL hands out a new (+1) CFString, released on drop.
        let string = unsafe { CFRetained::from_raw(string) };
        Ok(string.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_the_uid_a_tab_and_the_name() {
        assert_eq!(
            format_line("SoundBaboundMic_Device_UID", "Sound-Babound Mic"),
            "SoundBaboundMic_Device_UID\tSound-Babound Mic"
        );
    }

    #[test]
    fn tabs_and_newlines_become_spaces() {
        assert_eq!(format_line("a\tb\nc", "x\ty\r\nz\n"), "a b c\tx y  z ");
    }

    #[test]
    fn every_line_has_exactly_two_fields() {
        let line = format_line("u\t\t", "\tname\n\t");
        assert_eq!(line.split('\t').count(), 2);
        assert!(!line.contains('\n'));
    }

    #[test]
    fn other_text_is_kept() {
        assert_eq!(format_line("", ""), "\t");
        assert_eq!(format_line("ünï", "Mic “2ch”"), "ünï\tMic “2ch”");
    }
}
