//! The C ABI of the AudioServerPlugIn, declared by hand from the SDK's
//! `<CoreAudio/AudioServerPlugIn.h>`: `objc2-core-audio` has only the
//! constants.
//!
//! Each struct is declared through [`c_struct!`], one invocation per struct.
//! Besides the `#[repr(C)]` struct, the macro emits, under `cfg(test)`, the
//! struct's C name and each field's C name, offset, size and C rendering
//! through [`CType`], so a test can compile the declarations against the SDK
//! header (`abi::tests`): every size, offset and slot signature must agree.
//!
//! The ABI details that matter:
//!
//! - `AudioServerPlugInDriverRef` is a pointer to a pointer to the function
//!   table ([`DriverRef`]); `AudioServerPlugInHostRef` is a pointer to the
//!   const host table ([`HostRef`]);
//! - `QueryInterface` takes the interface UUID **by value** (`REFIID` is
//!   `CFUUIDBytes` in CFPlugInCOM) and returns an `HRESULT`;
//! - `HasProperty` returns a `Boolean` (`UInt8`), not a status;
//! - `AddRef` and `Release` return a `ULONG` (`UInt32`).
//!
//! The host's slots are `Option`s, since the table comes from outside; the
//! driver's own table fills every slot.

use std::ffi::c_void;

use objc2_core_audio::{AudioObjectID, AudioObjectPropertyAddress};
use objc2_core_audio_types::AudioTimeStamp;
use objc2_core_foundation::{CFDictionary, CFString, CFUUIDBytes};

use crate::Status;

/// `AudioServerPlugInDriverRef`.
pub type DriverRef = *mut *mut DriverInterface;

/// `AudioServerPlugInHostRef`.
pub type HostRef = *const HostInterface;

/// `HRESULT`.
pub type HResult = i32;

/// `S_OK`.
pub const S_OK: HResult = 0;

/// `E_NOINTERFACE` as CFPlugInCOM defines it on macOS (`0x80000004`).
pub const E_NOINTERFACE: HResult = 0x8000_0004_u32 as i32;

/// `E_POINTER` as CFPlugInCOM defines it on macOS (`0x80000005`).
pub const E_POINTER: HResult = 0x8000_0005_u32 as i32;

/// `E_UNEXPECTED` as CFPlugInCOM defines it on macOS (`0x8000FFFF`).
pub const E_UNEXPECTED: HResult = 0x8000_FFFF_u32 as i32;

/// `IUnknownUUID`: 00000000-0000-0000-C000-000000000046.
pub const IUNKNOWN_UUID: [u8; 16] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];

/// `kAudioServerPlugInTypeUUID`: 443ABAB8-E7B3-491A-B985-BEB9187030DB.
pub const PLUGIN_TYPE_UUID: [u8; 16] = [
    0x44, 0x3A, 0xBA, 0xB8, 0xE7, 0xB3, 0x49, 0x1A, 0xB9, 0x85, 0xBE, 0xB9, 0x18, 0x70, 0x30, 0xDB,
];

/// `kAudioServerPlugInDriverInterfaceUUID`: EEA5773D-CC43-49F1-8E00-8F96E7D23B17.
pub const DRIVER_INTERFACE_UUID: [u8; 16] = [
    0xEE, 0xA5, 0x77, 0x3D, 0xCC, 0x43, 0x49, 0xF1, 0x8E, 0x00, 0x8F, 0x96, 0xE7, 0xD2, 0x3B, 0x17,
];

/// The 16 bytes of a `CFUUIDBytes`, in order.
pub fn uuid_bytes(uuid: &CFUUIDBytes) -> [u8; 16] {
    [
        uuid.byte0,
        uuid.byte1,
        uuid.byte2,
        uuid.byte3,
        uuid.byte4,
        uuid.byte5,
        uuid.byte6,
        uuid.byte7,
        uuid.byte8,
        uuid.byte9,
        uuid.byte10,
        uuid.byte11,
        uuid.byte12,
        uuid.byte13,
        uuid.byte14,
        uuid.byte15,
    ]
}

/// A `CFUUIDBytes` holding `bytes`.
pub fn uuid_from_bytes(bytes: [u8; 16]) -> CFUUIDBytes {
    let [
        byte0,
        byte1,
        byte2,
        byte3,
        byte4,
        byte5,
        byte6,
        byte7,
        byte8,
        byte9,
        byte10,
        byte11,
        byte12,
        byte13,
        byte14,
        byte15,
    ] = bytes;
    CFUUIDBytes {
        byte0,
        byte1,
        byte2,
        byte3,
        byte4,
        byte5,
        byte6,
        byte7,
        byte8,
        byte9,
        byte10,
        byte11,
        byte12,
        byte13,
        byte14,
        byte15,
    }
}

/// A Rust type's C rendering: a type name usable in a cast, such as
/// `UInt32`, `void const *` or `SInt32 (*)(void *, CFUUIDBytes, void * *)`.
#[cfg(test)]
pub(crate) trait CType {
    fn c_type() -> String;
}

/// Function pointer types, the only ones an `Option` may wrap.
#[cfg(test)]
pub(crate) trait CFnPtr {}

/// One field of a [`c_struct!`] struct.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CField {
    /// The field's name, the same as in the SDK header.
    pub name: &'static str,
    /// The field's type, rendered in C.
    pub c_type: String,
    /// `offset_of!`.
    pub offset: usize,
    /// `size_of` of the field's type.
    pub size: usize,
}

/// A [`c_struct!`] struct: its C name, size and fields.
#[cfg(test)]
pub(crate) trait CStruct {
    /// The struct's typedef name in the SDK header.
    const C_NAME: &'static str;
    /// `size_of`.
    fn c_size() -> usize;
    /// Every field, in declaration order.
    fn c_fields() -> Vec<CField>;
}

#[cfg(test)]
macro_rules! c_primitive {
    ($($ty:ty => $name:literal),* $(,)?) => {
        $(impl CType for $ty {
            fn c_type() -> String {
                $name.to_string()
            }
        })*
    };
}

#[cfg(test)]
c_primitive! {
    u8 => "UInt8",
    u32 => "UInt32",
    i32 => "SInt32",
    u64 => "UInt64",
    f64 => "Float64",
    c_void => "void",
    () => "void",
    AudioObjectPropertyAddress => "AudioObjectPropertyAddress",
    AudioTimeStamp => "AudioTimeStamp",
    CFUUIDBytes => "CFUUIDBytes",
    CFString => "struct __CFString",
    CFDictionary => "struct __CFDictionary",
}

#[cfg(test)]
impl<T: CType> CType for *const T {
    fn c_type() -> String {
        format!("{} const *", T::c_type())
    }
}

#[cfg(test)]
impl<T: CType> CType for *mut T {
    fn c_type() -> String {
        format!("{} *", T::c_type())
    }
}

#[cfg(test)]
impl<F: CType + CFnPtr> CType for Option<F> {
    fn c_type() -> String {
        F::c_type()
    }
}

#[cfg(test)]
macro_rules! c_fn_ptr {
    ($($arg:ident),*) => {
        impl<R: CType, $($arg: CType),*> CType for unsafe extern "C" fn($($arg),*) -> R {
            fn c_type() -> String {
                let args: Vec<String> = vec![$($arg::c_type()),*];
                let args = if args.is_empty() {
                    "void".to_string()
                } else {
                    args.join(", ")
                };
                format!("{} (*)({})", R::c_type(), args)
            }
        }
        impl<R, $($arg),*> CFnPtr for unsafe extern "C" fn($($arg),*) -> R {}
    };
}

#[cfg(test)]
c_fn_ptr!();
#[cfg(test)]
c_fn_ptr!(A1);
#[cfg(test)]
c_fn_ptr!(A1, A2);
#[cfg(test)]
c_fn_ptr!(A1, A2, A3);
#[cfg(test)]
c_fn_ptr!(A1, A2, A3, A4);
#[cfg(test)]
c_fn_ptr!(A1, A2, A3, A4, A5);
#[cfg(test)]
c_fn_ptr!(A1, A2, A3, A4, A5, A6);
#[cfg(test)]
c_fn_ptr!(A1, A2, A3, A4, A5, A6, A7);
#[cfg(test)]
c_fn_ptr!(A1, A2, A3, A4, A5, A6, A7, A8);
#[cfg(test)]
c_fn_ptr!(A1, A2, A3, A4, A5, A6, A7, A8, A9);

/// Declares one `#[repr(C)]` struct of the SDK header under its C field
/// names, plus (under `cfg(test)`) its [`CStruct`] and [`CType`] data.
macro_rules! c_struct {
    (
        $(#[$meta:meta])*
        pub struct $name:ident as $c_name:literal {
            $(
                $(#[$field_meta:meta])*
                pub $field:ident : $ty:ty
            ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[repr(C)]
        #[allow(non_snake_case)]
        pub struct $name {
            $(
                $(#[$field_meta])*
                pub $field: $ty,
            )*
        }

        #[cfg(test)]
        impl CStruct for $name {
            const C_NAME: &'static str = $c_name;

            fn c_size() -> usize {
                ::std::mem::size_of::<$name>()
            }

            fn c_fields() -> Vec<CField> {
                vec![$(
                    CField {
                        name: stringify!($field),
                        c_type: <$ty as CType>::c_type(),
                        offset: ::std::mem::offset_of!($name, $field),
                        size: ::std::mem::size_of::<$ty>(),
                    },
                )*]
            }
        }

        #[cfg(test)]
        impl CType for $name {
            fn c_type() -> String {
                $c_name.to_string()
            }
        }
    };
}

c_struct! {
    /// `AudioServerPlugInClientInfo`: a client of the host.
    pub struct ClientInfo as "AudioServerPlugInClientInfo" {
        pub mClientID: u32,
        /// `pid_t`.
        pub mProcessID: i32,
        /// `Boolean`.
        pub mIsNativeEndian: u8,
        /// `CFStringRef __nullable`, borrowed.
        pub mBundleID: *const CFString,
    }
}

c_struct! {
    /// `AudioServerPlugInIOCycleInfo`: the items common to one IO cycle.
    #[derive(Clone, Copy)]
    pub struct IOCycleInfo as "AudioServerPlugInIOCycleInfo" {
        pub mIOCycleCounter: u64,
        pub mNominalIOBufferFrameSize: u32,
        pub mCurrentTime: AudioTimeStamp,
        pub mInputTime: AudioTimeStamp,
        pub mOutputTime: AudioTimeStamp,
        pub mMainHostTicksPerFrame: f64,
        pub mDeviceHostTicksPerFrame: f64,
    }
}

c_struct! {
    /// `AudioServerPlugInHostInterface`: the host's routines, given at
    /// `Initialize`.
    pub struct HostInterface as "AudioServerPlugInHostInterface" {
        pub PropertiesChanged: Option<
            unsafe extern "C" fn(
                HostRef,
                AudioObjectID,
                u32,
                *const AudioObjectPropertyAddress,
            ) -> Status,
        >,
        /// `CFPropertyListRef __nullable * __nonnull outData`.
        pub CopyFromStorage:
            Option<unsafe extern "C" fn(HostRef, *const CFString, *mut *const c_void) -> Status>,
        /// `CFPropertyListRef inData`.
        pub WriteToStorage:
            Option<unsafe extern "C" fn(HostRef, *const CFString, *const c_void) -> Status>,
        pub DeleteFromStorage: Option<unsafe extern "C" fn(HostRef, *const CFString) -> Status>,
        pub RequestDeviceConfigurationChange:
            Option<unsafe extern "C" fn(HostRef, AudioObjectID, u64, *mut c_void) -> Status>,
    }
}

c_struct! {
    /// `AudioServerPlugInDriverInterface`: the driver's function table, all
    /// 23 slots in header order.
    pub struct DriverInterface as "AudioServerPlugInDriverInterface" {
        pub _reserved: *mut c_void,
        /// `(void*, REFIID, LPVOID*) -> HRESULT`, the UUID by value.
        pub QueryInterface:
            unsafe extern "C" fn(*mut c_void, CFUUIDBytes, *mut *mut c_void) -> HResult,
        /// `-> ULONG`.
        pub AddRef: unsafe extern "C" fn(*mut c_void) -> u32,
        /// `-> ULONG`.
        pub Release: unsafe extern "C" fn(*mut c_void) -> u32,
        pub Initialize: unsafe extern "C" fn(DriverRef, HostRef) -> Status,
        pub CreateDevice: unsafe extern "C" fn(
            DriverRef,
            *const CFDictionary,
            *const ClientInfo,
            *mut AudioObjectID,
        ) -> Status,
        pub DestroyDevice: unsafe extern "C" fn(DriverRef, AudioObjectID) -> Status,
        pub AddDeviceClient:
            unsafe extern "C" fn(DriverRef, AudioObjectID, *const ClientInfo) -> Status,
        pub RemoveDeviceClient:
            unsafe extern "C" fn(DriverRef, AudioObjectID, *const ClientInfo) -> Status,
        pub PerformDeviceConfigurationChange:
            unsafe extern "C" fn(DriverRef, AudioObjectID, u64, *mut c_void) -> Status,
        pub AbortDeviceConfigurationChange:
            unsafe extern "C" fn(DriverRef, AudioObjectID, u64, *mut c_void) -> Status,
        /// `-> Boolean`; the `pid_t` is the client process.
        pub HasProperty: unsafe extern "C" fn(
            DriverRef,
            AudioObjectID,
            i32,
            *const AudioObjectPropertyAddress,
        ) -> u8,
        pub IsPropertySettable: unsafe extern "C" fn(
            DriverRef,
            AudioObjectID,
            i32,
            *const AudioObjectPropertyAddress,
            *mut u8,
        ) -> Status,
        pub GetPropertyDataSize: unsafe extern "C" fn(
            DriverRef,
            AudioObjectID,
            i32,
            *const AudioObjectPropertyAddress,
            u32,
            *const c_void,
            *mut u32,
        ) -> Status,
        pub GetPropertyData: unsafe extern "C" fn(
            DriverRef,
            AudioObjectID,
            i32,
            *const AudioObjectPropertyAddress,
            u32,
            *const c_void,
            u32,
            *mut u32,
            *mut c_void,
        ) -> Status,
        pub SetPropertyData: unsafe extern "C" fn(
            DriverRef,
            AudioObjectID,
            i32,
            *const AudioObjectPropertyAddress,
            u32,
            *const c_void,
            u32,
            *const c_void,
        ) -> Status,
        pub StartIO: unsafe extern "C" fn(DriverRef, AudioObjectID, u32) -> Status,
        pub StopIO: unsafe extern "C" fn(DriverRef, AudioObjectID, u32) -> Status,
        pub GetZeroTimeStamp: unsafe extern "C" fn(
            DriverRef,
            AudioObjectID,
            u32,
            *mut f64,
            *mut u64,
            *mut u64,
        ) -> Status,
        pub WillDoIOOperation: unsafe extern "C" fn(
            DriverRef,
            AudioObjectID,
            u32,
            u32,
            *mut u8,
            *mut u8,
        ) -> Status,
        pub BeginIOOperation: unsafe extern "C" fn(
            DriverRef,
            AudioObjectID,
            u32,
            u32,
            u32,
            *const IOCycleInfo,
        ) -> Status,
        pub DoIOOperation: unsafe extern "C" fn(
            DriverRef,
            AudioObjectID,
            AudioObjectID,
            u32,
            u32,
            u32,
            *const IOCycleInfo,
            *mut c_void,
            *mut c_void,
        ) -> Status,
        pub EndIOOperation: unsafe extern "C" fn(
            DriverRef,
            AudioObjectID,
            u32,
            u32,
            u32,
            *const IOCycleInfo,
        ) -> Status,
    }
}

// SAFETY: the driver's table is immutable, and its only pointer field,
// `_reserved`, is always null.
unsafe impl Sync for DriverInterface {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn the_driver_table_has_all_23_slots_in_header_order() {
        let names: Vec<&str> = DriverInterface::c_fields().iter().map(|f| f.name).collect();
        assert_eq!(
            names,
            [
                "_reserved",
                "QueryInterface",
                "AddRef",
                "Release",
                "Initialize",
                "CreateDevice",
                "DestroyDevice",
                "AddDeviceClient",
                "RemoveDeviceClient",
                "PerformDeviceConfigurationChange",
                "AbortDeviceConfigurationChange",
                "HasProperty",
                "IsPropertySettable",
                "GetPropertyDataSize",
                "GetPropertyData",
                "SetPropertyData",
                "StartIO",
                "StopIO",
                "GetZeroTimeStamp",
                "WillDoIOOperation",
                "BeginIOOperation",
                "DoIOOperation",
                "EndIOOperation",
            ]
        );
        assert_eq!(DriverInterface::c_size(), 23 * size_of::<*const c_void>());
        assert_eq!(DriverInterface::C_NAME, "AudioServerPlugInDriverInterface");
    }

    #[test]
    fn the_host_table_has_its_five_routines() {
        let names: Vec<&str> = HostInterface::c_fields().iter().map(|f| f.name).collect();
        assert_eq!(
            names,
            [
                "PropertiesChanged",
                "CopyFromStorage",
                "WriteToStorage",
                "DeleteFromStorage",
                "RequestDeviceConfigurationChange",
            ]
        );
        assert_eq!(HostInterface::c_size(), 5 * size_of::<*const c_void>());
    }

    #[test]
    fn the_rendered_signatures_carry_the_abi_details() {
        let field = |fields: Vec<CField>, name: &str| {
            fields
                .into_iter()
                .find(|f| f.name == name)
                .map(|f| f.c_type)
                .unwrap()
        };
        let driver = DriverInterface::c_fields;
        assert_eq!(
            field(driver(), "QueryInterface"),
            "SInt32 (*)(void *, CFUUIDBytes, void * *)"
        );
        assert_eq!(field(driver(), "AddRef"), "UInt32 (*)(void *)");
        assert_eq!(
            field(driver(), "Initialize"),
            "SInt32 (*)(AudioServerPlugInDriverInterface * *, \
             AudioServerPlugInHostInterface const *)"
        );
        assert_eq!(
            field(driver(), "HasProperty"),
            "UInt8 (*)(AudioServerPlugInDriverInterface * *, UInt32, SInt32, \
             AudioObjectPropertyAddress const *)"
        );
        assert_eq!(
            field(driver(), "CreateDevice"),
            "SInt32 (*)(AudioServerPlugInDriverInterface * *, struct __CFDictionary const *, \
             AudioServerPlugInClientInfo const *, UInt32 *)"
        );
        assert_eq!(field(driver(), "_reserved"), "void *");
        assert_eq!(
            field(HostInterface::c_fields(), "CopyFromStorage"),
            "SInt32 (*)(AudioServerPlugInHostInterface const *, struct __CFString const *, \
             void const * *)"
        );
        assert_eq!(
            <unsafe extern "C" fn() -> u32>::c_type(),
            "UInt32 (*)(void)"
        );
        assert_eq!(<unsafe extern "C" fn(u8)>::c_type(), "void (*)(UInt8)");
    }

    #[test]
    fn the_small_structs_have_the_header_layout() {
        assert_eq!(ClientInfo::c_size(), 24);
        assert_eq!(offset_of!(ClientInfo, mBundleID), 16);
        // Three 64-byte AudioTimeStamps after the counter and the frame size.
        assert_eq!(size_of::<AudioTimeStamp>(), 64);
        assert_eq!(offset_of!(IOCycleInfo, mCurrentTime), 16);
        assert_eq!(offset_of!(IOCycleInfo, mOutputTime), 144);
        assert_eq!(IOCycleInfo::c_size(), 224);
        let offsets: Vec<usize> = IOCycleInfo::c_fields().iter().map(|f| f.offset).collect();
        assert_eq!(offsets, [0, 8, 16, 80, 144, 208, 216]);
    }

    #[test]
    fn uuid_bytes_round_trip() {
        assert_eq!(
            uuid_bytes(&uuid_from_bytes(DRIVER_INTERFACE_UUID)),
            DRIVER_INTERFACE_UUID
        );
        assert_eq!(uuid_bytes(&uuid_from_bytes(IUNKNOWN_UUID)), IUNKNOWN_UUID);
    }

    /// One struct's data for the SDK check.
    struct Checked {
        c_name: &'static str,
        size: usize,
        fields: Vec<CField>,
    }

    fn checked<T: CStruct>() -> Checked {
        Checked {
            c_name: T::C_NAME,
            size: T::c_size(),
            fields: T::c_fields(),
        }
    }

    /// Every struct declared in this module.
    fn all_structs() -> Vec<Checked> {
        vec![
            checked::<ClientInfo>(),
            checked::<IOCycleInfo>(),
            checked::<HostInterface>(),
            checked::<DriverInterface>(),
        ]
    }

    /// The COM status codes the driver returns, by their SDK names.
    const STATUSES: [(&str, HResult); 4] = [
        ("S_OK", S_OK),
        ("E_NOINTERFACE", E_NOINTERFACE),
        ("E_POINTER", E_POINTER),
        ("E_UNEXPECTED", E_UNEXPECTED),
    ];

    /// The C file of the SDK check: each status code's value, and for each
    /// struct its size, and for each field its offset, its size and its
    /// type, each a `_Static_assert` against the SDK header's declaration.
    fn c_source(structs: &[Checked], statuses: &[(&str, HResult)]) -> String {
        let mut source =
            String::from("#include <stddef.h>\n#include <CoreAudio/AudioServerPlugIn.h>\n\n");
        for (name, value) in statuses {
            source.push_str(&format!(
                "_Static_assert({name} == (HRESULT)({value}), \"value {name}\");\n"
            ));
        }
        source.push('\n');
        for s in structs {
            let t = s.c_name;
            source.push_str(&format!(
                "_Static_assert(sizeof({t}) == {}, \"sizeof {t}\");\n",
                s.size
            ));
            for f in &s.fields {
                let name = f.name;
                source.push_str(&format!(
                    "_Static_assert(offsetof({t}, {name}) == {}, \"offsetof {t}.{name}\");\n",
                    f.offset
                ));
                source.push_str(&format!(
                    "_Static_assert(sizeof((({t} *)0)->{name}) == {}, \"sizeof {t}.{name}\");\n",
                    f.size
                ));
                source.push_str(&format!(
                    "_Static_assert(__builtin_types_compatible_p(__typeof__((({t} *)0)->{name}), \
                     {}), \"type {t}.{name}\");\n",
                    f.c_type
                ));
            }
            source.push('\n');
        }
        source
    }

    /// Compiles `source` against the macOS SDK with
    /// `xcrun --sdk macosx clang -fsyntax-only -x c`; an error carries
    /// clang's output.
    fn compile(source: &str) -> Result<(), String> {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let mut child = Command::new("xcrun")
            .args(["--sdk", "macosx", "clang", "-fsyntax-only", "-x", "c", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| {
                panic!(
                    "cannot run xcrun ({e}): the ABI check needs Xcode or the \
                     Command Line Tools (xcrun clang with the macOS SDK)"
                )
            });
        child
            .stdin
            .take()
            .unwrap()
            .write_all(source.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        if output.status.success() {
            Ok(())
        } else {
            Err(format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ))
        }
    }

    #[test]
    fn declarations_match_the_sdk() {
        let source = c_source(&all_structs(), &STATUSES);
        if let Err(clang) = compile(&source) {
            panic!(
                "the declarations differ from the SDK header:\n{clang}\n--- source ---\n{source}"
            );
        }
    }

    /// Compiles the check with one field of one struct changed by `change`
    /// and returns clang's output, which must name `message`.
    fn wrong(c_name: &str, field: &str, change: impl FnOnce(&mut CField), message: &str) {
        let mut structs = all_structs();
        let s = structs.iter_mut().find(|s| s.c_name == c_name).unwrap();
        change(s.fields.iter_mut().find(|f| f.name == field).unwrap());
        let source = c_source(&structs, &STATUSES);
        let clang = compile(&source).expect_err("a wrong declaration must not compile");
        assert!(clang.contains(message), "expected {message:?} in:\n{clang}");
    }

    const DRIVER: &str = "AudioServerPlugInDriverInterface";

    #[test]
    fn the_sdk_check_catches_a_uuid_by_pointer() {
        wrong(
            DRIVER,
            "QueryInterface",
            |f| f.c_type = "SInt32 (*)(void *, REFIID *, void * *)".to_string(),
            "type AudioServerPlugInDriverInterface.QueryInterface",
        );
    }

    #[test]
    fn the_sdk_check_catches_a_boolean_as_uint32() {
        wrong(
            DRIVER,
            "HasProperty",
            |f| f.c_type = f.c_type.replacen("UInt8", "UInt32", 1),
            "type AudioServerPlugInDriverInterface.HasProperty",
        );
    }

    #[test]
    fn the_sdk_check_catches_a_missing_const() {
        wrong(
            DRIVER,
            "HasProperty",
            |f| {
                f.c_type = f.c_type.replace(
                    "AudioObjectPropertyAddress const *",
                    "AudioObjectPropertyAddress *",
                )
            },
            "type AudioServerPlugInDriverInterface.HasProperty",
        );
    }

    #[test]
    fn the_sdk_check_catches_swapped_arguments() {
        wrong(
            DRIVER,
            "GetZeroTimeStamp",
            |f| {
                f.c_type = f
                    .c_type
                    .replace("Float64 *, UInt64 *", "UInt64 *, Float64 *")
            },
            "type AudioServerPlugInDriverInterface.GetZeroTimeStamp",
        );
    }

    #[test]
    fn the_sdk_check_catches_a_wrong_offset_and_size() {
        wrong(
            "AudioServerPlugInIOCycleInfo",
            "mInputTime",
            |f| f.offset += 8,
            "offsetof AudioServerPlugInIOCycleInfo.mInputTime",
        );
        wrong(
            "AudioServerPlugInClientInfo",
            "mIsNativeEndian",
            |f| f.size = 4,
            "sizeof AudioServerPlugInClientInfo.mIsNativeEndian",
        );
    }

    #[test]
    fn the_sdk_check_catches_a_wrong_status_value() {
        let source = c_source(
            &all_structs(),
            &[("S_OK", S_OK), ("E_POINTER", E_NOINTERFACE)],
        );
        let clang = compile(&source).expect_err("a wrong status must not compile");
        assert!(clang.contains("value E_POINTER"), "{clang}");
    }
}
