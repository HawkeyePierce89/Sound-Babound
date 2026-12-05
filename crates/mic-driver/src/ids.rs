//! The driver's fixed identifiers. They never change between versions: the
//! HAL, call apps and the app's device matching remember them.

/// The CFPlugIn factory UUID, as named in `Info.plist`.
pub const FACTORY_UUID: &str = "BA6F5269-9AB2-4E56-8777-483C04525CE3";

/// [`FACTORY_UUID`] as bytes, in string order.
pub const FACTORY_UUID_BYTES: [u8; 16] = [
    0xBA, 0x6F, 0x52, 0x69, 0x9A, 0xB2, 0x4E, 0x56, 0x87, 0x77, 0x48, 0x3C, 0x04, 0x52, 0x5C, 0xE3,
];

/// The exported factory function's symbol.
pub const FACTORY_SYMBOL: &str = "SoundBaboundMicFactory";

/// The bundle identifier of `SoundBaboundMic.driver`.
pub const BUNDLE_ID: &str = "io.github.hawkeyepierce89.sound-babound.mic-driver";

/// The bundle's executable name.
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
}
