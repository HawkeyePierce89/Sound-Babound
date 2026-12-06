//! The driver's fixed identifiers. They never change between versions: the
//! HAL, call apps and the app's device matching remember them. The ones the
//! driver's code never reads (the factory UUID string and symbol, the bundle
//! id and the executable) are here for the tests, which check them against
//! `Info.plist`, the scripts and the built bundle.

/// The CFPlugIn factory UUID, as named in `Info.plist`.
#[cfg_attr(not(test), allow(dead_code))]
pub const FACTORY_UUID: &str = "BA6F5269-9AB2-4E56-8777-483C04525CE3";

/// [`FACTORY_UUID`] as bytes, in string order.
pub const FACTORY_UUID_BYTES: [u8; 16] = [
    0xBA, 0x6F, 0x52, 0x69, 0x9A, 0xB2, 0x4E, 0x56, 0x87, 0x77, 0x48, 0x3C, 0x04, 0x52, 0x5C, 0xE3,
];

/// The exported factory function's symbol.
#[cfg_attr(not(test), allow(dead_code))]
pub const FACTORY_SYMBOL: &str = "SoundBaboundMicFactory";

/// The bundle identifier of `SoundBaboundMic.driver`.
#[cfg_attr(not(test), allow(dead_code))]
pub const BUNDLE_ID: &str = "io.github.hawkeyepierce89.sound-babound.mic-driver";

/// The bundle's executable name.
#[cfg_attr(not(test), allow(dead_code))]
pub const EXECUTABLE: &str = "SoundBaboundMic";

/// The device's persistent UID.
pub const DEVICE_UID: &str = "SoundBaboundMic_Device_UID";

/// The device's model UID.
pub const MODEL_UID: &str = "SoundBaboundMic_Model_UID";

/// The device name macOS shows.
pub const DEVICE_NAME: &str = "Sound-Babound Mic";

/// The manufacturer of the plug-in and the device.
pub const MANUFACTURER: &str = "Sound-Babound";

/// The plug-in object (always `kAudioObjectPlugInObject`).
pub const PLUGIN_OBJECT_ID: u32 = 1;

/// The loopback device.
pub const DEVICE_OBJECT_ID: u32 = 2;

/// The device's input stream, which call apps read.
pub const INPUT_STREAM_OBJECT_ID: u32 = 3;

/// The device's output stream, which the app plays into.
pub const OUTPUT_STREAM_OBJECT_ID: u32 = 4;

/// The loopback ring's capacity, in stereo frames.
pub const RING_FRAMES: usize = 65_536;

/// The zero-timestamp period, in frames.
pub const ZERO_TIMESTAMP_PERIOD: u32 = 16_384;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factory_uuid_bytes_match_the_string() {
        let hex: String = FACTORY_UUID.chars().filter(|c| *c != '-').collect();
        let parsed: Vec<u8> = (0..16)
            .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
            .collect();
        assert_eq!(parsed, FACTORY_UUID_BYTES);
        assert_eq!(FACTORY_UUID.len(), 36);
    }

    #[test]
    fn object_ids_are_distinct_and_the_plug_in_is_one() {
        let ids = [
            PLUGIN_OBJECT_ID,
            DEVICE_OBJECT_ID,
            INPUT_STREAM_OBJECT_ID,
            OUTPUT_STREAM_OBJECT_ID,
        ];
        assert_eq!(ids, [1, 2, 3, 4]);
    }

    #[test]
    fn ring_and_period_sizes() {
        assert!(RING_FRAMES.is_power_of_two());
        assert_eq!(RING_FRAMES, 65_536);
        assert_eq!(ZERO_TIMESTAMP_PERIOD, 16_384);
        // One zero-timestamp period fits the ring several times over.
        assert!(RING_FRAMES >= 4 * ZERO_TIMESTAMP_PERIOD as usize);
    }

    /// The bundle's `Info.plist` template.
    fn info_plist() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Info.plist")
    }

    /// `plutil -extract <keypath> <format> -o - Info.plist`.
    fn plist(keypath: &str, format: &str) -> String {
        let output = std::process::Command::new("/usr/bin/plutil")
            .args(["-extract", keypath, format, "-o", "-"])
            .arg(info_plist())
            .output()
            .expect("run /usr/bin/plutil");
        assert!(
            output.status.success(),
            "plutil -extract {keypath} {format}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .trim_end()
            .to_string()
    }

    /// A UUID's bytes as the uppercase string a plist key holds.
    fn uuid_string(bytes: [u8; 16]) -> String {
        let hex: Vec<String> = bytes.iter().map(|b| format!("{b:02X}")).collect();
        [
            &hex[0..4],
            &hex[4..6],
            &hex[6..8],
            &hex[8..10],
            &hex[10..16],
        ]
        .map(|group| group.concat())
        .join("-")
    }

    /// The value of `<name>="<value>"` in `scripts/driver-common.sh`.
    fn script_constant(name: &str) -> &'static str {
        const COMMON: &str = include_str!("../../../scripts/driver-common.sh");
        let prefix = format!("\n{name}=\"");
        let start = COMMON
            .find(&prefix)
            .unwrap_or_else(|| panic!("no {name} in scripts/driver-common.sh"))
            + prefix.len();
        let len = COMMON[start..].find('"').unwrap();
        &COMMON[start..start + len]
    }

    #[test]
    fn the_driver_scripts_use_these_identifiers() {
        assert_eq!(
            script_constant("DRIVER_BUNDLE"),
            format!("{EXECUTABLE}.driver")
        );
        assert_eq!(script_constant("DRIVER_EXECUTABLE"), EXECUTABLE);
        assert_eq!(script_constant("DEVICE_UID"), DEVICE_UID);
        assert_eq!(script_constant("FACTORY_UUID"), FACTORY_UUID);
        assert_eq!(script_constant("FACTORY_SYMBOL"), FACTORY_SYMBOL);
        assert_eq!(
            script_constant("PLUGIN_TYPE_UUID"),
            uuid_string(crate::abi::PLUGIN_TYPE_UUID)
        );
        assert_eq!(script_constant("LIST_TOOL"), "sound-babound-mic-list");
        assert!(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src/bin/sound-babound-mic-list.rs")
                .is_file()
        );
    }

    /// The string literals of the engine's `BUILTIN_VIRTUAL_INPUTS` on macOS.
    fn engine_builtin_inputs() -> Vec<&'static str> {
        const ENGINE: &str = include_str!("../../engine/src/platform/macos.rs");
        let prefix = "pub const BUILTIN_VIRTUAL_INPUTS: &[&str] = &[";
        let start = ENGINE
            .find(prefix)
            .expect("no BUILTIN_VIRTUAL_INPUTS in the engine's platform/macos.rs")
            + prefix.len();
        let len = ENGINE[start..].find(']').unwrap();
        ENGINE[start..start + len]
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(|item| item.trim_matches('"'))
            .collect()
    }

    #[test]
    fn the_engine_excludes_this_device_from_the_capture() {
        assert_eq!(engine_builtin_inputs(), [DEVICE_NAME, DEVICE_UID]);
    }

    /// The app's macOS platform file, where the implicit target's device
    /// name and UID live.
    const APP_MACOS: &str = include_str!("../../app/src/platform/macos.rs");

    /// The string literal right after `prefix` in the app's `platform/macos.rs`.
    fn app_literal_after(prefix: &str) -> &'static str {
        let start = APP_MACOS
            .find(prefix)
            .unwrap_or_else(|| panic!("no {prefix:?} in the app's platform/macos.rs"))
            + prefix.len();
        let rest = &APP_MACOS[start..];
        let open = rest.find('"').unwrap() + 1;
        let len = rest[open..].find('"').unwrap();
        &rest[open..open + len]
    }

    #[test]
    fn the_app_finds_this_device_by_name_and_uid() {
        assert_eq!(
            app_literal_after("pub const DRIVER_DEVICE_UID: &str ="),
            DEVICE_UID
        );
        assert_eq!(
            app_literal_after("pub fn default_virtual_device() -> &'static str {"),
            DEVICE_NAME
        );
    }

    #[test]
    fn the_info_plist_lints() {
        let output = std::process::Command::new("/usr/bin/plutil")
            .arg("-lint")
            .arg(info_plist())
            .output()
            .expect("run /usr/bin/plutil");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }

    #[test]
    fn the_info_plist_holds_the_bundle_keys() {
        assert_eq!(plist("CFBundleDevelopmentRegion", "raw"), "en");
        assert_eq!(plist("CFBundleExecutable", "raw"), EXECUTABLE);
        assert_eq!(plist("CFBundleIdentifier", "raw"), BUNDLE_ID);
        assert_eq!(plist("CFBundleInfoDictionaryVersion", "raw"), "6.0");
        assert_eq!(plist("CFBundleName", "raw"), EXECUTABLE);
        assert_eq!(plist("CFBundlePackageType", "raw"), "BNDL");
        // The build script and the bundle test substitute the version.
        assert_eq!(plist("CFBundleShortVersionString", "raw"), "@VERSION@");
        assert_eq!(plist("CFBundleVersion", "raw"), "@VERSION@");
        assert_eq!(plist("LSMinimumSystemVersion", "raw"), "11.0");
        assert_eq!(plist("AudioServerPlugIn_MachServices", "json"), "[]");
    }

    #[test]
    fn the_info_plist_names_the_factory_for_the_plug_in_type() {
        let type_uuid = uuid_string(crate::abi::PLUGIN_TYPE_UUID);
        assert_eq!(type_uuid, "443ABAB8-E7B3-491A-B985-BEB9187030DB");
        assert_eq!(uuid_string(FACTORY_UUID_BYTES), FACTORY_UUID);
        assert_eq!(
            plist("CFPlugInFactories", "json"),
            format!("{{\"{FACTORY_UUID}\":\"{FACTORY_SYMBOL}\"}}")
        );
        assert_eq!(
            plist("CFPlugInTypes", "json"),
            format!("{{\"{type_uuid}\":[\"{FACTORY_UUID}\"]}}")
        );
        assert_eq!(
            plist(&format!("CFPlugInFactories.{FACTORY_UUID}"), "raw"),
            FACTORY_SYMBOL
        );
        assert_eq!(
            plist(&format!("CFPlugInTypes.{type_uuid}.0"), "raw"),
            FACTORY_UUID
        );
    }
}
