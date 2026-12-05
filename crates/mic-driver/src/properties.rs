//! The property table: every property of the plug-in, the device and the two
//! streams, as one pure table keyed by (object, selector).
//!
//! Each [`Row`] names its object kind, its selector, its legal scopes, whether
//! (and with which exact size) it is settable, and the builder of its value
//! from a [`Snapshot`] `{ rate, running }`. One table drives all five calls,
//! [`has`], [`is_settable`], [`data_size`], [`get`] and [`set`], so they always
//! agree: an address the table does not hold is "not at this address" for all
//! of them.
//!
//! # Rules
//!
//! - The element is always main (0). Any other element, a scope the row does
//!   not list (the play-through scope is never listed) or a selector not in
//!   the table means "not at this address": [`has`] answers false and the
//!   other calls return `kAudioHardwareUnknownPropertyError`. An unknown
//!   object answers false and `kAudioHardwareBadObjectError`.
//! - Lists truncate: a buffer too short for the whole list gets as many whole
//!   entries as fit, and that size is reported (0 entries is success with 0
//!   bytes). Every other value needs its whole size, or the call returns
//!   `kAudioHardwareBadPropertySizeError`.
//! - CFString values are made through an injected `make_string`, only after
//!   the size check, so a refused call creates nothing. The boundary returns
//!   them as new (+1) references; the caller releases them.
//! - The `ownd` (OwnedObjects) qualifier is an array of `AudioClassID` (only
//!   whole entries count): an object matches when its class or its base class
//!   is in it, so `aobj` matches all. An empty qualifier means all. The `uidd`
//!   (TranslateUIDToDevice) qualifier must be exactly one `CFStringRef`; the
//!   boundary decodes the string (see [`Qualifier`]).
//! - Nothing is settable unless the row says so. A setter's size must be
//!   exact. The nominal rate takes 44 100 or 48 000 only
//!   (`kAudioHardwareIllegalOperationError` otherwise); a stream format must
//!   match an available format in every field except `mReserved`
//!   (`kAudioDeviceUnsupportedFormatError` otherwise). A valid set of another
//!   rate gives [`SetEffect::RequestRate`]; the caller queues the change and
//!   returns `kAudioHardwareUnspecifiedError` if queuing fails.

use std::ffi::c_void;
use std::mem::size_of;

use objc2_core_audio::{
    AudioObjectID, AudioObjectPropertyAddress, kAudioDeviceClassID,
    kAudioDevicePropertyAvailableNominalSampleRates, kAudioDevicePropertyClockDomain,
    kAudioDevicePropertyClockIsStable, kAudioDevicePropertyDeviceCanBeDefaultDevice,
    kAudioDevicePropertyDeviceCanBeDefaultSystemDevice, kAudioDevicePropertyDeviceIsAlive,
    kAudioDevicePropertyDeviceIsRunning, kAudioDevicePropertyDeviceUID,
    kAudioDevicePropertyIsHidden, kAudioDevicePropertyLatency, kAudioDevicePropertyModelUID,
    kAudioDevicePropertyNominalSampleRate, kAudioDevicePropertyPreferredChannelLayout,
    kAudioDevicePropertyPreferredChannelsForStereo, kAudioDevicePropertyRelatedDevices,
    kAudioDevicePropertySafetyOffset, kAudioDevicePropertyStreams,
    kAudioDevicePropertyTransportType, kAudioDevicePropertyZeroTimeStampPeriod,
    kAudioDeviceTransportTypeVirtual, kAudioDeviceUnsupportedFormatError,
    kAudioHardwareBadObjectError, kAudioHardwareBadPropertySizeError,
    kAudioHardwareIllegalOperationError, kAudioHardwareUnknownPropertyError,
    kAudioHardwareUnspecifiedError, kAudioHardwareUnsupportedOperationError, kAudioObjectClassID,
    kAudioObjectPropertyBaseClass, kAudioObjectPropertyClass, kAudioObjectPropertyControlList,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyManufacturer, kAudioObjectPropertyName,
    kAudioObjectPropertyOwnedObjects, kAudioObjectPropertyOwner, kAudioObjectPropertyScopeGlobal,
    kAudioObjectPropertyScopeInput, kAudioObjectPropertyScopeOutput, kAudioObjectUnknown,
    kAudioPlugInClassID, kAudioPlugInPropertyDeviceList, kAudioPlugInPropertyResourceBundle,
    kAudioPlugInPropertyTranslateUIDToDevice, kAudioStreamClassID,
    kAudioStreamPropertyAvailablePhysicalFormats, kAudioStreamPropertyAvailableVirtualFormats,
    kAudioStreamPropertyDirection, kAudioStreamPropertyIsActive, kAudioStreamPropertyLatency,
    kAudioStreamPropertyPhysicalFormat, kAudioStreamPropertyStartingChannel,
    kAudioStreamPropertyTerminalType, kAudioStreamPropertyVirtualFormat,
    kAudioStreamTerminalTypeMicrophone, kAudioStreamTerminalTypeSpeaker,
};
use objc2_core_audio_types::{
    AudioStreamBasicDescription, kAudioChannelLabel_Left, kAudioChannelLabel_Right,
    kAudioChannelLayoutTag_UseChannelDescriptions,
};

use crate::Status;
use crate::device::{CHANNELS, SUPPORTED_RATES, is_supported_rate, stream_format};
use crate::ids::{
    DEVICE_NAME, DEVICE_OBJECT_ID, DEVICE_UID, INPUT_STREAM_OBJECT_ID, MANUFACTURER, MODEL_UID,
    OUTPUT_STREAM_OBJECT_ID, PLUGIN_OBJECT_ID, ZERO_TIMESTAMP_PERIOD,
};

/// The size of an `AudioStreamBasicDescription`.
pub const ASBD_SIZE: usize = 40;

/// The size of an `AudioValueRange`.
pub const VALUE_RANGE_SIZE: usize = 16;

/// The size of an `AudioStreamRangedDescription`: a format and a rate range.
pub const RANGED_DESCRIPTION_SIZE: usize = ASBD_SIZE + VALUE_RANGE_SIZE;

/// The size of one `AudioChannelDescription`.
const CHANNEL_DESCRIPTION_SIZE: usize = 20;

/// `offsetof(AudioChannelLayout, mChannelDescriptions)`.
const CHANNEL_DESCRIPTIONS_OFFSET: usize = 12;

/// The size of the preferred channel layout: the header and two descriptions.
pub const CHANNEL_LAYOUT_SIZE: usize = CHANNEL_DESCRIPTIONS_OFFSET + 2 * CHANNEL_DESCRIPTION_SIZE;

/// The size of a `CFStringRef` value.
pub const STRING_SIZE: usize = size_of::<*const c_void>();

/// The size of an `AudioObjectID` or an `AudioClassID`.
const ID_SIZE: usize = size_of::<u32>();

/// What the values depend on, read from the device under its lock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Snapshot {
    /// The current nominal rate.
    pub rate: f64,
    /// Whether any client has IO running.
    pub running: bool,
}

/// A property call's qualifier.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Qualifier<'a> {
    /// The raw qualifier bytes; empty for a null qualifier. For `ownd` the
    /// table reads them as an `AudioClassID` array; for `uidd` it checks that
    /// they are exactly one `CFStringRef`.
    pub bytes: &'a [u8],
    /// For `uidd`: the string the qualifier's `CFStringRef` holds, decoded by
    /// the boundary; `None` for a null reference or one that is not a string.
    pub uid: Option<String>,
}

impl<'a> Qualifier<'a> {
    /// No qualifier.
    #[cfg(test)]
    pub fn none() -> Qualifier<'static> {
        Qualifier {
            bytes: &[],
            uid: None,
        }
    }

    /// A raw qualifier, such as the `ownd` class list.
    #[cfg(test)]
    pub fn raw(bytes: &'a [u8]) -> Qualifier<'a> {
        Qualifier { bytes, uid: None }
    }
}

/// What a successful [`set`] asks the caller to do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SetEffect {
    /// Nothing changes (the value is already current).
    None,
    /// Queue a configuration change to this nominal rate.
    RequestRate(f64),
}

/// The kind of an object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    PlugIn,
    Device,
    Stream,
}

/// The kind of `object`, `None` for an unknown object.
fn kind_of(object: AudioObjectID) -> Option<Kind> {
    match object {
        PLUGIN_OBJECT_ID => Some(Kind::PlugIn),
        DEVICE_OBJECT_ID => Some(Kind::Device),
        INPUT_STREAM_OBJECT_ID | OUTPUT_STREAM_OBJECT_ID => Some(Kind::Stream),
        _ => None,
    }
}

/// The class of `object`; every object's base class is `aobj`.
fn class_of(object: AudioObjectID) -> AudioObjectID {
    match kind_of(object) {
        Some(Kind::PlugIn) => kAudioPlugInClassID,
        Some(Kind::Device) => kAudioDeviceClassID,
        Some(Kind::Stream) => kAudioStreamClassID,
        None => kAudioObjectClassID,
    }
}

/// A row's legal scopes. The element is always main.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scopes {
    /// Global only.
    Global,
    /// Global, input and output.
    All,
    /// Input and output only.
    InputOutput,
}

impl Scopes {
    fn allows(self, scope: u32) -> bool {
        let global = scope == kAudioObjectPropertyScopeGlobal;
        let io =
            scope == kAudioObjectPropertyScopeInput || scope == kAudioObjectPropertyScopeOutput;
        match self {
            Scopes::Global => global,
            Scopes::All => global || io,
            Scopes::InputOutput => io,
        }
    }
}

/// What a row's value builder sees.
struct Ctx<'q, 'a> {
    object: AudioObjectID,
    scope: u32,
    snapshot: Snapshot,
    qualifier: &'q Qualifier<'a>,
}

/// A built value.
#[derive(Debug, Clone, PartialEq)]
enum Value {
    /// A value that needs its whole size.
    Whole(Vec<u8>),
    /// A `CFStringRef`, made only once the size check passed.
    String(&'static str),
    /// A list of `entry`-byte entries, truncated to whole entries.
    List { entry: usize, bytes: Vec<u8> },
}

impl Value {
    fn size(&self) -> usize {
        match self {
            Value::Whole(bytes) | Value::List { bytes, .. } => bytes.len(),
            Value::String(_) => STRING_SIZE,
        }
    }
}

/// A row's setter: the exact size it takes and how it validates the data.
struct Setter {
    size: usize,
    apply: fn(&[u8], Snapshot) -> Result<SetEffect, Status>,
}

/// One row of the table.
struct Row {
    kind: Kind,
    selector: u32,
    scopes: Scopes,
    setter: Option<Setter>,
    value: fn(&Ctx<'_, '_>) -> Result<Value, Status>,
}

const fn row(
    kind: Kind,
    selector: u32,
    scopes: Scopes,
    value: fn(&Ctx<'_, '_>) -> Result<Value, Status>,
) -> Row {
    Row {
        kind,
        selector,
        scopes,
        setter: None,
        value,
    }
}

const fn settable(
    kind: Kind,
    selector: u32,
    scopes: Scopes,
    value: fn(&Ctx<'_, '_>) -> Result<Value, Status>,
    size: usize,
    apply: fn(&[u8], Snapshot) -> Result<SetEffect, Status>,
) -> Row {
    Row {
        kind,
        selector,
        scopes,
        setter: Some(Setter { size, apply }),
        value,
    }
}

use Kind::{Device, PlugIn, Stream};
use Scopes::{All, Global, InputOutput};

/// The table. See the module docs and the plan's "Property table".
static ROWS: &[Row] = &[
    // The plug-in.
    row(PlugIn, kAudioObjectPropertyBaseClass, Global, |_| {
        Ok(u32_value(kAudioObjectClassID))
    }),
    row(PlugIn, kAudioObjectPropertyClass, Global, |_| {
        Ok(u32_value(kAudioPlugInClassID))
    }),
    row(PlugIn, kAudioObjectPropertyOwner, Global, |_| {
        Ok(u32_value(kAudioObjectUnknown))
    }),
    row(PlugIn, kAudioObjectPropertyOwnedObjects, Global, |c| {
        Ok(owned(&[DEVICE_OBJECT_ID], c.qualifier))
    }),
    row(PlugIn, kAudioObjectPropertyManufacturer, Global, |_| {
        Ok(Value::String(MANUFACTURER))
    }),
    row(PlugIn, kAudioPlugInPropertyResourceBundle, Global, |_| {
        Ok(Value::String(""))
    }),
    row(PlugIn, kAudioPlugInPropertyDeviceList, Global, |_| {
        Ok(id_list(&[DEVICE_OBJECT_ID]))
    }),
    row(
        PlugIn,
        kAudioPlugInPropertyTranslateUIDToDevice,
        Global,
        translate_uid,
    ),
    // The device.
    row(Device, kAudioObjectPropertyBaseClass, All, |_| {
        Ok(u32_value(kAudioObjectClassID))
    }),
    row(Device, kAudioObjectPropertyClass, All, |_| {
        Ok(u32_value(kAudioDeviceClassID))
    }),
    row(Device, kAudioObjectPropertyOwner, All, |_| {
        Ok(u32_value(PLUGIN_OBJECT_ID))
    }),
    row(Device, kAudioObjectPropertyOwnedObjects, All, |c| {
        Ok(owned(device_streams(c.scope), c.qualifier))
    }),
    row(Device, kAudioObjectPropertyName, All, |_| {
        Ok(Value::String(DEVICE_NAME))
    }),
    row(Device, kAudioObjectPropertyManufacturer, All, |_| {
        Ok(Value::String(MANUFACTURER))
    }),
    row(Device, kAudioDevicePropertyDeviceUID, All, |_| {
        Ok(Value::String(DEVICE_UID))
    }),
    row(Device, kAudioDevicePropertyModelUID, All, |_| {
        Ok(Value::String(MODEL_UID))
    }),
    row(Device, kAudioDevicePropertyTransportType, All, |_| {
        Ok(u32_value(kAudioDeviceTransportTypeVirtual))
    }),
    row(Device, kAudioDevicePropertyRelatedDevices, All, |_| {
        Ok(id_list(&[DEVICE_OBJECT_ID]))
    }),
    row(Device, kAudioDevicePropertyClockDomain, All, |_| {
        Ok(u32_value(0))
    }),
    row(Device, kAudioDevicePropertyClockIsStable, All, |_| {
        Ok(u32_value(1))
    }),
    row(Device, kAudioDevicePropertyDeviceIsAlive, All, |_| {
        Ok(u32_value(1))
    }),
    row(Device, kAudioDevicePropertyDeviceIsRunning, All, |c| {
        Ok(u32_value(u32::from(c.snapshot.running)))
    }),
    row(
        Device,
        kAudioDevicePropertyDeviceCanBeDefaultDevice,
        InputOutput,
        |c| {
            Ok(u32_value(u32::from(
                c.scope == kAudioObjectPropertyScopeInput,
            )))
        },
    ),
    row(
        Device,
        kAudioDevicePropertyDeviceCanBeDefaultSystemDevice,
        InputOutput,
        |_| Ok(u32_value(0)),
    ),
    row(Device, kAudioDevicePropertyIsHidden, All, |_| {
        Ok(u32_value(0))
    }),
    row(Device, kAudioDevicePropertyLatency, InputOutput, |_| {
        Ok(u32_value(0))
    }),
    row(
        Device,
        kAudioDevicePropertySafetyOffset,
        InputOutput,
        |_| Ok(u32_value(0)),
    ),
    row(Device, kAudioDevicePropertyZeroTimeStampPeriod, All, |_| {
        Ok(u32_value(ZERO_TIMESTAMP_PERIOD))
    }),
    settable(
        Device,
        kAudioDevicePropertyNominalSampleRate,
        All,
        |c| Ok(Value::Whole(c.snapshot.rate.to_ne_bytes().to_vec())),
        size_of::<f64>(),
        set_nominal_rate,
    ),
    row(
        Device,
        kAudioDevicePropertyAvailableNominalSampleRates,
        All,
        |_| Ok(rate_ranges()),
    ),
    row(
        Device,
        kAudioDevicePropertyPreferredChannelsForStereo,
        InputOutput,
        |_| {
            let mut bytes = Vec::with_capacity(8);
            push_u32(&mut bytes, 1);
            push_u32(&mut bytes, 2);
            Ok(Value::Whole(bytes))
        },
    ),
    row(
        Device,
        kAudioDevicePropertyPreferredChannelLayout,
        InputOutput,
        |_| Ok(Value::Whole(channel_layout())),
    ),
    row(Device, kAudioDevicePropertyStreams, All, |c| {
        Ok(id_list(device_streams(c.scope)))
    }),
    row(Device, kAudioObjectPropertyControlList, All, |_| {
        Ok(id_list(&[]))
    }),
    // The streams.
    row(Stream, kAudioObjectPropertyBaseClass, Global, |_| {
        Ok(u32_value(kAudioObjectClassID))
    }),
    row(Stream, kAudioObjectPropertyClass, Global, |_| {
        Ok(u32_value(kAudioStreamClassID))
    }),
    row(Stream, kAudioObjectPropertyOwner, Global, |_| {
        Ok(u32_value(DEVICE_OBJECT_ID))
    }),
    row(Stream, kAudioObjectPropertyOwnedObjects, Global, |c| {
        Ok(owned(&[], c.qualifier))
    }),
    row(Stream, kAudioStreamPropertyIsActive, Global, |_| {
        Ok(u32_value(1))
    }),
    row(Stream, kAudioStreamPropertyDirection, Global, |c| {
        Ok(u32_value(u32::from(c.object == INPUT_STREAM_OBJECT_ID)))
    }),
    row(Stream, kAudioStreamPropertyTerminalType, Global, |c| {
        Ok(u32_value(if c.object == INPUT_STREAM_OBJECT_ID {
            kAudioStreamTerminalTypeMicrophone
        } else {
            kAudioStreamTerminalTypeSpeaker
        }))
    }),
    row(Stream, kAudioStreamPropertyStartingChannel, Global, |_| {
        Ok(u32_value(1))
    }),
    row(Stream, kAudioStreamPropertyLatency, Global, |_| {
        Ok(u32_value(0))
    }),
    settable(
        Stream,
        kAudioStreamPropertyVirtualFormat,
        Global,
        |c| Ok(Value::Whole(encode_asbd(&stream_format(c.snapshot.rate)))),
        ASBD_SIZE,
        set_format,
    ),
    settable(
        Stream,
        kAudioStreamPropertyPhysicalFormat,
        Global,
        |c| Ok(Value::Whole(encode_asbd(&stream_format(c.snapshot.rate)))),
        ASBD_SIZE,
        set_format,
    ),
    row(
        Stream,
        kAudioStreamPropertyAvailableVirtualFormats,
        Global,
        |_| Ok(ranged_formats()),
    ),
    row(
        Stream,
        kAudioStreamPropertyAvailablePhysicalFormats,
        Global,
        |_| Ok(ranged_formats()),
    ),
];

/// The row at `address` of `object`: `kAudioHardwareBadObjectError` for an
/// unknown object, `kAudioHardwareUnknownPropertyError` for a selector not in
/// the table, a scope the row does not list or a non-main element.
fn lookup(
    object: AudioObjectID,
    address: &AudioObjectPropertyAddress,
) -> Result<&'static Row, Status> {
    let kind = kind_of(object).ok_or(kAudioHardwareBadObjectError)?;
    if address.mElement != kAudioObjectPropertyElementMain {
        return Err(kAudioHardwareUnknownPropertyError);
    }
    ROWS.iter()
        .find(|row| row.kind == kind && row.selector == address.mSelector)
        .filter(|row| row.scopes.allows(address.mScope))
        .ok_or(kAudioHardwareUnknownPropertyError)
}

/// Builds the value at `address`.
fn value(
    object: AudioObjectID,
    address: &AudioObjectPropertyAddress,
    qualifier: &Qualifier<'_>,
    snapshot: Snapshot,
) -> Result<Value, Status> {
    let row = lookup(object, address)?;
    (row.value)(&Ctx {
        object,
        scope: address.mScope,
        snapshot,
        qualifier,
    })
}

/// `HasProperty`: whether `object` has the property at `address`.
pub fn has(object: AudioObjectID, address: &AudioObjectPropertyAddress) -> bool {
    lookup(object, address).is_ok()
}

/// `IsPropertySettable`.
pub fn is_settable(
    object: AudioObjectID,
    address: &AudioObjectPropertyAddress,
) -> Result<bool, Status> {
    lookup(object, address).map(|row| row.setter.is_some())
}

/// `GetPropertyDataSize`: the whole value's size, honouring the scope and the
/// qualifier.
pub fn data_size(
    object: AudioObjectID,
    address: &AudioObjectPropertyAddress,
    qualifier: &Qualifier<'_>,
    snapshot: Snapshot,
) -> Result<u32, Status> {
    let size = value(object, address, qualifier, snapshot)?.size();
    u32::try_from(size).map_err(|_| kAudioHardwareUnspecifiedError)
}

/// `GetPropertyData` into a buffer of `in_size` bytes: the value's bytes and
/// the size to report. A list is truncated to the whole entries that fit;
/// any other value needs its whole size. `make_string` makes each CFString
/// value (a +1 reference the caller owns); it is called only once the size
/// check passed, and a null result is `kAudioHardwareUnspecifiedError`.
pub fn get(
    object: AudioObjectID,
    address: &AudioObjectPropertyAddress,
    qualifier: &Qualifier<'_>,
    in_size: u32,
    snapshot: Snapshot,
    make_string: &dyn Fn(&str) -> *const c_void,
) -> Result<(Vec<u8>, u32), Status> {
    let in_size = usize::try_from(in_size).unwrap_or(usize::MAX);
    let bytes = match value(object, address, qualifier, snapshot)? {
        Value::Whole(bytes) => {
            if in_size < bytes.len() {
                return Err(kAudioHardwareBadPropertySizeError);
            }
            bytes
        }
        Value::String(text) => {
            if in_size < STRING_SIZE {
                return Err(kAudioHardwareBadPropertySizeError);
            }
            let string = make_string(text);
            if string.is_null() {
                return Err(kAudioHardwareUnspecifiedError);
            }
            (string as usize).to_ne_bytes().to_vec()
        }
        Value::List { entry, mut bytes } => {
            let fit = in_size / entry.max(1) * entry;
            bytes.truncate(fit);
            bytes
        }
    };
    let size = u32::try_from(bytes.len()).map_err(|_| kAudioHardwareUnspecifiedError)?;
    Ok((bytes, size))
}

/// `SetPropertyData` with `data`: validates it and says what to do.
pub fn set(
    object: AudioObjectID,
    address: &AudioObjectPropertyAddress,
    data: &[u8],
    snapshot: Snapshot,
) -> Result<SetEffect, Status> {
    let row = lookup(object, address)?;
    let setter = row
        .setter
        .as_ref()
        .ok_or(kAudioHardwareUnsupportedOperationError)?;
    if data.len() != setter.size {
        return Err(kAudioHardwareBadPropertySizeError);
    }
    (setter.apply)(data, snapshot)
}

/// The effect of a valid request for `rate`.
fn rate_effect(rate: f64, snapshot: Snapshot) -> SetEffect {
    if rate == snapshot.rate {
        SetEffect::None
    } else {
        SetEffect::RequestRate(rate)
    }
}

/// The `nsrt` setter: one `Float64`, 44 100 or 48 000.
fn set_nominal_rate(data: &[u8], snapshot: Snapshot) -> Result<SetEffect, Status> {
    let bytes: [u8; 8] = data
        .try_into()
        .map_err(|_| kAudioHardwareBadPropertySizeError)?;
    let rate = f64::from_ne_bytes(bytes);
    if !is_supported_rate(rate) {
        return Err(kAudioHardwareIllegalOperationError);
    }
    Ok(rate_effect(rate, snapshot))
}

/// The `sfmt` and `pft ` setter: an ASBD matching an available format in
/// every field except `mReserved`.
fn set_format(data: &[u8], snapshot: Snapshot) -> Result<SetEffect, Status> {
    let format = decode_asbd(data).ok_or(kAudioHardwareBadPropertySizeError)?;
    let available = SUPPORTED_RATES
        .iter()
        .map(|&rate| stream_format(rate))
        .find(|candidate| same_format(candidate, &format))
        .ok_or(kAudioDeviceUnsupportedFormatError)?;
    Ok(rate_effect(available.mSampleRate, snapshot))
}

/// Whether two formats agree in every field except `mReserved`.
pub fn same_format(a: &AudioStreamBasicDescription, b: &AudioStreamBasicDescription) -> bool {
    a.mSampleRate == b.mSampleRate
        && a.mFormatID == b.mFormatID
        && a.mFormatFlags == b.mFormatFlags
        && a.mBytesPerPacket == b.mBytesPerPacket
        && a.mFramesPerPacket == b.mFramesPerPacket
        && a.mBytesPerFrame == b.mBytesPerFrame
        && a.mChannelsPerFrame == b.mChannelsPerFrame
        && a.mBitsPerChannel == b.mBitsPerChannel
}

/// The `uidd` value: the device for the device UID, else unknown (0). The
/// qualifier must be exactly one `CFStringRef`.
fn translate_uid(ctx: &Ctx<'_, '_>) -> Result<Value, Status> {
    if ctx.qualifier.bytes.len() != STRING_SIZE {
        return Err(kAudioHardwareBadPropertySizeError);
    }
    let device = match ctx.qualifier.uid.as_deref() {
        Some(DEVICE_UID) => DEVICE_OBJECT_ID,
        _ => kAudioObjectUnknown,
    };
    Ok(u32_value(device))
}

/// The device's streams in `scope`: both globally, the input stream for the
/// input scope, the output stream for the output scope.
fn device_streams(scope: u32) -> &'static [AudioObjectID] {
    if scope == kAudioObjectPropertyScopeInput {
        &[INPUT_STREAM_OBJECT_ID]
    } else if scope == kAudioObjectPropertyScopeOutput {
        &[OUTPUT_STREAM_OBJECT_ID]
    } else {
        &[INPUT_STREAM_OBJECT_ID, OUTPUT_STREAM_OBJECT_ID]
    }
}

/// The `ownd` list: the `objects` whose class or base class is in the
/// qualifier's whole `AudioClassID` entries (all of them for no entries).
fn owned(objects: &[AudioObjectID], qualifier: &Qualifier<'_>) -> Value {
    let classes: Vec<u32> = qualifier
        .bytes
        .as_chunks::<ID_SIZE>()
        .0
        .iter()
        .map(|&chunk| u32::from_ne_bytes(chunk))
        .collect();
    let matching: Vec<AudioObjectID> = objects
        .iter()
        .copied()
        .filter(|&object| {
            classes.is_empty()
                || classes.contains(&class_of(object))
                || classes.contains(&kAudioObjectClassID)
        })
        .collect();
    id_list(&matching)
}

fn push_u32(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend_from_slice(&value.to_ne_bytes());
}

fn push_f64(bytes: &mut Vec<u8>, value: f64) {
    bytes.extend_from_slice(&value.to_ne_bytes());
}

/// A whole `UInt32` (or `AudioObjectID`, `AudioClassID`) value.
fn u32_value(value: u32) -> Value {
    Value::Whole(value.to_ne_bytes().to_vec())
}

/// A truncatable `AudioObjectID[]`.
fn id_list(ids: &[AudioObjectID]) -> Value {
    let mut bytes = Vec::with_capacity(ids.len() * ID_SIZE);
    for &id in ids {
        push_u32(&mut bytes, id);
    }
    Value::List {
        entry: ID_SIZE,
        bytes,
    }
}

/// `AudioValueRange` bytes: minimum, then maximum.
fn push_range(bytes: &mut Vec<u8>, minimum: f64, maximum: f64) {
    push_f64(bytes, minimum);
    push_f64(bytes, maximum);
}

/// The truncatable `AudioValueRange[]` of the supported rates, one point
/// range each.
fn rate_ranges() -> Value {
    let mut bytes = Vec::with_capacity(SUPPORTED_RATES.len() * VALUE_RANGE_SIZE);
    for rate in SUPPORTED_RATES {
        push_range(&mut bytes, rate, rate);
    }
    Value::List {
        entry: VALUE_RANGE_SIZE,
        bytes,
    }
}

/// The truncatable `AudioStreamRangedDescription[]`: the format at each
/// supported rate, with that rate as its range.
fn ranged_formats() -> Value {
    let mut bytes = Vec::with_capacity(SUPPORTED_RATES.len() * RANGED_DESCRIPTION_SIZE);
    for rate in SUPPORTED_RATES {
        bytes.extend_from_slice(&encode_asbd(&stream_format(rate)));
        push_range(&mut bytes, rate, rate);
    }
    Value::List {
        entry: RANGED_DESCRIPTION_SIZE,
        bytes,
    }
}

/// The 52-byte preferred channel layout: channel descriptions, Left then
/// Right, no flags, zero coordinates.
fn channel_layout() -> Vec<u8> {
    let mut bytes = Vec::with_capacity(CHANNEL_LAYOUT_SIZE);
    push_u32(&mut bytes, kAudioChannelLayoutTag_UseChannelDescriptions);
    push_u32(&mut bytes, 0); // mChannelBitmap
    push_u32(&mut bytes, CHANNELS);
    for label in [kAudioChannelLabel_Left, kAudioChannelLabel_Right] {
        push_u32(&mut bytes, label);
        push_u32(&mut bytes, 0); // mChannelFlags
        for _ in 0..3 {
            bytes.extend_from_slice(&0f32.to_ne_bytes());
        }
    }
    bytes
}

/// An ASBD's 40 bytes, in field order, native-endian.
pub fn encode_asbd(format: &AudioStreamBasicDescription) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(ASBD_SIZE);
    push_f64(&mut bytes, format.mSampleRate);
    for field in [
        format.mFormatID,
        format.mFormatFlags,
        format.mBytesPerPacket,
        format.mFramesPerPacket,
        format.mBytesPerFrame,
        format.mChannelsPerFrame,
        format.mBitsPerChannel,
        format.mReserved,
    ] {
        push_u32(&mut bytes, field);
    }
    bytes
}

/// Reads an ASBD from exactly 40 bytes.
pub fn decode_asbd(bytes: &[u8]) -> Option<AudioStreamBasicDescription> {
    if bytes.len() != ASBD_SIZE {
        return None;
    }
    let (rate, rest) = bytes.split_at_checked(8)?;
    let mut fields = rest
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&chunk| u32::from_ne_bytes(chunk));
    let mut next = || fields.next();
    Some(AudioStreamBasicDescription {
        mSampleRate: f64::from_ne_bytes(rate.try_into().ok()?),
        mFormatID: next()?,
        mFormatFlags: next()?,
        mBytesPerPacket: next()?,
        mFramesPerPacket: next()?,
        mBytesPerFrame: next()?,
        mChannelsPerFrame: next()?,
        mBitsPerChannel: next()?,
        mReserved: next()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_audio_types::{AudioChannelDescription, AudioChannelLayout, AudioValueRange};
    use std::cell::RefCell;
    use std::mem::offset_of;

    /// A four-char code, written out so the tests do not lean on the
    /// constants the table uses.
    fn fcc(code: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*code)
    }

    fn glob() -> u32 {
        fcc(b"glob")
    }
    fn inpt() -> u32 {
        fcc(b"inpt")
    }
    fn outp() -> u32 {
        fcc(b"outp")
    }
    fn ptru() -> u32 {
        fcc(b"ptru")
    }

    const PLUGIN: AudioObjectID = 1;
    const DEVICE: AudioObjectID = 2;
    const INPUT: AudioObjectID = 3;
    const OUTPUT: AudioObjectID = 4;

    const SNAP: Snapshot = Snapshot {
        rate: 48_000.0,
        running: false,
    };

    fn addr(selector: u32, scope: u32) -> AudioObjectPropertyAddress {
        addr_at(selector, scope, 0)
    }

    fn addr_at(selector: u32, scope: u32, element: u32) -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress {
            mSelector: selector,
            mScope: scope,
            mElement: element,
        }
    }

    /// A fake `make_string`: records each string and returns its index + 1
    /// as the "reference".
    #[derive(Default)]
    struct Strings(RefCell<Vec<String>>);

    impl Strings {
        fn make(&self, text: &str) -> *const c_void {
            let mut made = self.0.borrow_mut();
            made.push(text.to_owned());
            std::ptr::without_provenance(made.len())
        }
        fn made(&self) -> usize {
            self.0.borrow().len()
        }
        fn text_of(&self, bytes: &[u8]) -> String {
            let index = usize::from_ne_bytes(bytes.try_into().unwrap());
            self.0.borrow()[index - 1].clone()
        }
    }

    fn get_with(
        object: AudioObjectID,
        address: &AudioObjectPropertyAddress,
        qualifier: &Qualifier<'_>,
        in_size: u32,
        snapshot: Snapshot,
        strings: &Strings,
    ) -> Result<(Vec<u8>, u32), Status> {
        get(object, address, qualifier, in_size, snapshot, &|text| {
            strings.make(text)
        })
    }

    fn u32_bytes(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_ne_bytes()).collect()
    }

    fn read_u32s(bytes: &[u8]) -> Vec<u32> {
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&c| u32::from_ne_bytes(c))
            .collect()
    }

    /// Checks a whole value: has, not settable unless `settable`, the exact
    /// size, the value, a larger buffer, and a short buffer refused.
    fn expect_whole(
        object: AudioObjectID,
        selector: &[u8; 4],
        scope: u32,
        settable: bool,
        snapshot: Snapshot,
        expected: &[u8],
    ) {
        let a = addr(fcc(selector), scope);
        let what = format!("{object} {} {scope:x}", String::from_utf8_lossy(selector));
        let strings = Strings::default();
        let q = Qualifier::none();
        assert!(has(object, &a), "{what}");
        assert_eq!(is_settable(object, &a), Ok(settable), "{what}");
        let size = expected.len() as u32;
        assert_eq!(data_size(object, &a, &q, snapshot), Ok(size), "{what}");
        let full = (expected.to_vec(), size);
        assert_eq!(
            get_with(object, &a, &q, size, snapshot, &strings),
            Ok(full.clone()),
            "{what}"
        );
        assert_eq!(
            get_with(object, &a, &q, size + 16, snapshot, &strings),
            Ok(full),
            "{what}"
        );
        assert_eq!(
            get_with(object, &a, &q, size - 1, snapshot, &strings),
            Err(kAudioHardwareBadPropertySizeError),
            "{what}"
        );
        assert_eq!(
            get_with(object, &a, &q, 0, snapshot, &strings),
            Err(kAudioHardwareBadPropertySizeError),
            "{what}"
        );
    }

    fn expect_u32(object: AudioObjectID, selector: &[u8; 4], scope: u32, value: u32) {
        expect_whole(object, selector, scope, false, SNAP, &value.to_ne_bytes());
    }

    /// Checks a list: has, not settable, the size, the value, and
    /// truncation to whole entries (0 entries is success with 0 bytes).
    fn expect_list(
        object: AudioObjectID,
        selector: &[u8; 4],
        scope: u32,
        entry: usize,
        expected: &[u8],
    ) {
        let a = addr(fcc(selector), scope);
        let what = format!("{object} {} {scope:x}", String::from_utf8_lossy(selector));
        let strings = Strings::default();
        let q = Qualifier::none();
        assert!(has(object, &a), "{what}");
        assert_eq!(is_settable(object, &a), Ok(false), "{what}");
        let size = expected.len() as u32;
        assert_eq!(data_size(object, &a, &q, SNAP), Ok(size), "{what}");
        let full = (expected.to_vec(), size);
        assert_eq!(
            get_with(object, &a, &q, size, SNAP, &strings),
            Ok(full.clone()),
            "{what}"
        );
        assert_eq!(
            get_with(object, &a, &q, size + 100, SNAP, &strings),
            Ok(full),
            "{what}"
        );
        if !expected.is_empty() {
            let short = expected.len() - entry;
            assert_eq!(
                get_with(object, &a, &q, size - 1, SNAP, &strings),
                Ok((expected[..short].to_vec(), short as u32)),
                "{what}"
            );
        }
        // Not even one entry fits: success with 0 bytes.
        assert_eq!(
            get_with(object, &a, &q, entry as u32 - 1, SNAP, &strings),
            Ok((Vec::new(), 0)),
            "{what}"
        );
        assert_eq!(
            get_with(object, &a, &q, 0, SNAP, &strings),
            Ok((Vec::new(), 0)),
            "{what}"
        );
    }

    /// Checks a CFString value: made only once the size check passed.
    fn expect_string(object: AudioObjectID, selector: &[u8; 4], scope: u32, text: &str) {
        let a = addr(fcc(selector), scope);
        let what = format!("{object} {} {scope:x}", String::from_utf8_lossy(selector));
        let strings = Strings::default();
        let q = Qualifier::none();
        assert!(has(object, &a), "{what}");
        assert_eq!(is_settable(object, &a), Ok(false), "{what}");
        assert_eq!(data_size(object, &a, &q, SNAP), Ok(8), "{what}");
        assert_eq!(
            get_with(object, &a, &q, 7, SNAP, &strings),
            Err(kAudioHardwareBadPropertySizeError),
            "{what}"
        );
        assert_eq!(strings.made(), 0, "{what}: a refused call made a string");
        let (bytes, size) = get_with(object, &a, &q, 8, SNAP, &strings).unwrap();
        assert_eq!(size, 8, "{what}");
        assert_eq!(strings.text_of(&bytes), text, "{what}");
        assert_eq!(strings.made(), 1, "{what}");
    }

    fn ranged(rate: f64) -> Vec<u8> {
        let mut bytes = encode_asbd(&stream_format(rate));
        bytes.extend_from_slice(&rate.to_ne_bytes());
        bytes.extend_from_slice(&rate.to_ne_bytes());
        bytes
    }

    #[test]
    fn plug_in_rows() {
        let g = glob();
        expect_u32(PLUGIN, b"bcls", g, fcc(b"aobj"));
        expect_u32(PLUGIN, b"clas", g, fcc(b"aplg"));
        expect_u32(PLUGIN, b"stdv", g, 0);
        expect_list(PLUGIN, b"ownd", g, 4, &u32_bytes(&[2]));
        expect_string(PLUGIN, b"lmak", g, "Sound-Babound");
        expect_string(PLUGIN, b"rsrc", g, "");
        expect_list(PLUGIN, b"dev#", g, 4, &u32_bytes(&[2]));
        // uidd: see its own test, since it needs a qualifier.
        let a = addr(fcc(b"uidd"), g);
        assert!(has(PLUGIN, &a));
        assert_eq!(is_settable(PLUGIN, &a), Ok(false));
    }

    #[test]
    fn device_rows() {
        let scopes = [glob(), inpt(), outp()];
        for scope in scopes {
            expect_u32(DEVICE, b"bcls", scope, fcc(b"aobj"));
            expect_u32(DEVICE, b"clas", scope, fcc(b"adev"));
            expect_u32(DEVICE, b"stdv", scope, 1);
            expect_string(DEVICE, b"lnam", scope, "Sound-Babound Mic");
            expect_string(DEVICE, b"lmak", scope, "Sound-Babound");
            expect_string(DEVICE, b"uid ", scope, "SoundBaboundMic_Device_UID");
            expect_string(DEVICE, b"muid", scope, "SoundBaboundMic_Model_UID");
            expect_u32(DEVICE, b"tran", scope, fcc(b"virt"));
            expect_list(DEVICE, b"akin", scope, 4, &u32_bytes(&[2]));
            expect_u32(DEVICE, b"clkd", scope, 0);
            expect_u32(DEVICE, b"cstb", scope, 1);
            expect_u32(DEVICE, b"livn", scope, 1);
            expect_u32(DEVICE, b"goin", scope, 0);
            expect_whole(
                DEVICE,
                b"goin",
                scope,
                false,
                Snapshot {
                    running: true,
                    ..SNAP
                },
                &1u32.to_ne_bytes(),
            );
            expect_u32(DEVICE, b"hidn", scope, 0);
            expect_u32(DEVICE, b"ring", scope, 16_384);
            expect_whole(DEVICE, b"nsrt", scope, true, SNAP, &48_000f64.to_ne_bytes());
            let at_44 = Snapshot {
                rate: 44_100.0,
                ..SNAP
            };
            expect_whole(
                DEVICE,
                b"nsrt",
                scope,
                true,
                at_44,
                &44_100f64.to_ne_bytes(),
            );
            let mut rates = Vec::new();
            for rate in [44_100f64, 48_000.0] {
                rates.extend_from_slice(&rate.to_ne_bytes());
                rates.extend_from_slice(&rate.to_ne_bytes());
            }
            expect_list(DEVICE, b"nsr#", scope, 16, &rates);
            expect_list(DEVICE, b"ctrl", scope, 4, &[]);
        }
        // The streams and the owned objects by scope.
        expect_list(DEVICE, b"stm#", glob(), 4, &u32_bytes(&[3, 4]));
        expect_list(DEVICE, b"stm#", inpt(), 4, &u32_bytes(&[3]));
        expect_list(DEVICE, b"stm#", outp(), 4, &u32_bytes(&[4]));
        expect_list(DEVICE, b"ownd", glob(), 4, &u32_bytes(&[3, 4]));
        expect_list(DEVICE, b"ownd", inpt(), 4, &u32_bytes(&[3]));
        expect_list(DEVICE, b"ownd", outp(), 4, &u32_bytes(&[4]));
        // Input and output only.
        expect_u32(DEVICE, b"dflt", inpt(), 1);
        expect_u32(DEVICE, b"dflt", outp(), 0);
        for scope in [inpt(), outp()] {
            expect_u32(DEVICE, b"sflt", scope, 0);
            expect_u32(DEVICE, b"ltnc", scope, 0);
            expect_u32(DEVICE, b"saft", scope, 0);
            expect_whole(DEVICE, b"dch2", scope, false, SNAP, &u32_bytes(&[1, 2]));
            expect_whole(DEVICE, b"srnd", scope, false, SNAP, &channel_layout());
        }
    }

    #[test]
    fn related_devices_give_zero_bytes_when_one_id_does_not_fit() {
        let strings = Strings::default();
        let a = addr(fcc(b"akin"), glob());
        assert_eq!(
            get_with(DEVICE, &a, &Qualifier::none(), 3, SNAP, &strings),
            Ok((Vec::new(), 0))
        );
    }

    #[test]
    fn stream_rows_on_both_streams() {
        for (stream, direction, terminal) in [(INPUT, 1, b"micr"), (OUTPUT, 0, b"spkr")] {
            let g = glob();
            expect_u32(stream, b"bcls", g, fcc(b"aobj"));
            expect_u32(stream, b"clas", g, fcc(b"astr"));
            expect_u32(stream, b"stdv", g, 2);
            expect_list(stream, b"ownd", g, 4, &[]);
            expect_u32(stream, b"sact", g, 1);
            expect_u32(stream, b"sdir", g, direction);
            expect_u32(stream, b"term", g, fcc(terminal));
            expect_u32(stream, b"schn", g, 1);
            expect_u32(stream, b"ltnc", g, 0);
            for rate in [44_100.0, 48_000.0] {
                let snapshot = Snapshot { rate, ..SNAP };
                let format = encode_asbd(&stream_format(rate));
                expect_whole(stream, b"sfmt", g, true, snapshot, &format);
                expect_whole(stream, b"pft ", g, true, snapshot, &format);
            }
            let mut formats = ranged(44_100.0);
            formats.extend_from_slice(&ranged(48_000.0));
            expect_list(stream, b"sfma", g, 56, &formats);
            expect_list(stream, b"pfta", g, 56, &formats);
        }
    }

    #[test]
    fn the_format_is_two_channels_of_packed_native_float() {
        let f = decode_asbd(&encode_asbd(&stream_format(44_100.0))).unwrap();
        assert_eq!(f.mSampleRate, 44_100.0);
        assert_eq!(f.mFormatID, fcc(b"lpcm"));
        // IsFloat | IsPacked | NativeEndian (0 on little-endian Macs).
        assert_eq!(f.mFormatFlags, 1 | 8);
        assert_eq!(f.mChannelsPerFrame, 2);
        assert_eq!(f.mBitsPerChannel, 32);
        assert_eq!(f.mBytesPerFrame, 8);
        assert_eq!(f.mBytesPerPacket, 8);
        assert_eq!(f.mFramesPerPacket, 1);
    }

    #[test]
    fn encodings_match_the_c_layouts() {
        assert_eq!(size_of::<AudioStreamBasicDescription>(), ASBD_SIZE);
        let format = AudioStreamBasicDescription {
            mReserved: 9,
            ..stream_format(48_000.0)
        };
        // SAFETY: the ASBD is plain old data with no padding (checked above).
        let memory =
            unsafe { std::slice::from_raw_parts((&raw const format).cast::<u8>(), ASBD_SIZE) };
        assert_eq!(encode_asbd(&format), memory);
        assert_eq!(decode_asbd(memory).unwrap(), format);
        assert_eq!(decode_asbd(&memory[..39]), None);

        assert_eq!(size_of::<AudioValueRange>(), VALUE_RANGE_SIZE);
        assert_eq!(
            size_of::<AudioChannelDescription>(),
            CHANNEL_DESCRIPTION_SIZE
        );
        assert_eq!(
            offset_of!(AudioChannelLayout, mChannelDescriptions),
            CHANNEL_DESCRIPTIONS_OFFSET
        );
        assert_eq!(CHANNEL_LAYOUT_SIZE, 52);

        let layout = channel_layout();
        assert_eq!(layout.len(), 52);
        let words = read_u32s(&layout);
        // Tag UseChannelDescriptions, no bitmap, two descriptions.
        assert_eq!(&words[..3], &[0, 0, 2]);
        // Left, no flags, zero coordinates; then Right.
        assert_eq!(&words[3..8], &[1, 0, 0, 0, 0]);
        assert_eq!(&words[8..13], &[2, 0, 0, 0, 0]);
    }

    #[test]
    fn unknown_object_property_scope_and_element() {
        let strings = Strings::default();
        let q = Qualifier::none();
        // An unknown object.
        for object in [0, 5, 99] {
            let a = addr(fcc(b"bcls"), glob());
            assert!(!has(object, &a));
            assert_eq!(is_settable(object, &a), Err(kAudioHardwareBadObjectError));
            assert_eq!(
                data_size(object, &a, &q, SNAP),
                Err(kAudioHardwareBadObjectError)
            );
            assert_eq!(
                get_with(object, &a, &q, 64, SNAP, &strings),
                Err(kAudioHardwareBadObjectError)
            );
            assert_eq!(
                set(object, &a, &[], SNAP),
                Err(kAudioHardwareBadObjectError)
            );
        }
        // An unknown property, a wrong scope and a non-main element.
        for (object, a) in [
            (DEVICE, addr(fcc(b"zzzz"), glob())),
            (PLUGIN, addr(fcc(b"lnam"), glob())),
            (PLUGIN, addr(fcc(b"bcls"), inpt())),
            (DEVICE, addr(fcc(b"bcls"), ptru())),
            (INPUT, addr(fcc(b"bcls"), inpt())),
            (DEVICE, addr_at(fcc(b"bcls"), glob(), 1)),
            (DEVICE, addr_at(fcc(b"nsrt"), glob(), u32::MAX)),
        ] {
            assert!(!has(object, &a));
            assert_eq!(
                is_settable(object, &a),
                Err(kAudioHardwareUnknownPropertyError)
            );
            assert_eq!(
                data_size(object, &a, &q, SNAP),
                Err(kAudioHardwareUnknownPropertyError)
            );
            assert_eq!(
                get_with(object, &a, &q, 64, SNAP, &strings),
                Err(kAudioHardwareUnknownPropertyError)
            );
            assert_eq!(
                set(object, &a, &48_000f64.to_ne_bytes(), SNAP),
                Err(kAudioHardwareUnknownPropertyError)
            );
        }
    }

    #[test]
    fn device_list_only_on_global_and_main() {
        let dev = fcc(b"dev#");
        assert!(has(PLUGIN, &addr(dev, glob())));
        for scope in [inpt(), outp(), ptru()] {
            assert!(!has(PLUGIN, &addr(dev, scope)));
        }
        assert!(!has(PLUGIN, &addr_at(dev, glob(), 1)));
    }

    #[test]
    fn stream_properties_only_on_global_also_on_the_input_stream() {
        for stream in [INPUT, OUTPUT] {
            for selector in [b"sfmt", b"sdir", b"term", b"ltnc", b"sfma"] {
                assert!(has(stream, &addr(fcc(selector), glob())));
                for scope in [inpt(), outp(), ptru()] {
                    assert!(!has(stream, &addr(fcc(selector), scope)));
                }
            }
        }
    }

    #[test]
    fn input_output_only_device_properties() {
        for selector in [b"dflt", b"sflt", b"ltnc", b"saft", b"dch2", b"srnd"] {
            assert!(!has(DEVICE, &addr(fcc(selector), glob())));
            assert!(!has(DEVICE, &addr(fcc(selector), ptru())));
            assert!(has(DEVICE, &addr(fcc(selector), inpt())));
            assert!(has(DEVICE, &addr(fcc(selector), outp())));
        }
    }

    fn owned_with(object: AudioObjectID, scope: u32, classes: &[u8]) -> Vec<u32> {
        let a = addr(fcc(b"ownd"), scope);
        let q = Qualifier::raw(classes);
        let size = data_size(object, &a, &q, SNAP).unwrap();
        let (bytes, out) = get_with(object, &a, &q, 1024, SNAP, &Strings::default()).unwrap();
        assert_eq!(out, size, "the size honours the qualifier");
        read_u32s(&bytes)
    }

    #[test]
    fn the_class_qualifier() {
        let classes = |codes: &[&[u8; 4]]| -> Vec<u8> {
            codes.iter().flat_map(|c| fcc(c).to_ne_bytes()).collect()
        };
        // Empty means all.
        assert_eq!(owned_with(PLUGIN, glob(), &[]), [2]);
        assert_eq!(owned_with(DEVICE, glob(), &[]), [3, 4]);
        // The class.
        assert_eq!(owned_with(PLUGIN, glob(), &classes(&[b"adev"])), [2]);
        assert_eq!(
            owned_with(PLUGIN, glob(), &classes(&[b"astr"])),
            Vec::<u32>::new()
        );
        assert_eq!(owned_with(DEVICE, glob(), &classes(&[b"astr"])), [3, 4]);
        assert_eq!(
            owned_with(DEVICE, glob(), &classes(&[b"adev"])),
            Vec::<u32>::new()
        );
        // Several classes.
        assert_eq!(
            owned_with(DEVICE, glob(), &classes(&[b"aplg", b"astr"])),
            [3, 4]
        );
        assert_eq!(
            owned_with(DEVICE, glob(), &classes(&[b"aplg", b"adev"])),
            Vec::<u32>::new()
        );
        // The base class matches all.
        assert_eq!(owned_with(PLUGIN, glob(), &classes(&[b"aobj"])), [2]);
        assert_eq!(owned_with(DEVICE, glob(), &classes(&[b"aobj"])), [3, 4]);
        // With the scope.
        assert_eq!(owned_with(DEVICE, inpt(), &classes(&[b"astr"])), [3]);
        assert_eq!(owned_with(DEVICE, outp(), &classes(&[b"aobj"])), [4]);
        // Only whole entries count.
        let mut partial = classes(&[b"adev"]);
        partial.extend_from_slice(&fcc(b"aobj").to_ne_bytes()[..3]);
        assert_eq!(owned_with(PLUGIN, glob(), &partial), [2]);
        let mut partial = classes(&[b"aplg"]);
        partial.extend_from_slice(&fcc(b"aobj").to_ne_bytes()[..3]);
        assert_eq!(owned_with(PLUGIN, glob(), &partial), Vec::<u32>::new());
        // A qualifier shorter than one entry is no entry: all.
        assert_eq!(owned_with(PLUGIN, glob(), &[1, 2]), [2]);
    }

    #[test]
    fn the_uid_qualifier() {
        let a = addr(fcc(b"uidd"), glob());
        let reference = [0xAB; 8];
        let strings = Strings::default();
        let translate = |uid: Option<&str>, bytes: &[u8]| {
            let q = Qualifier {
                bytes,
                uid: uid.map(str::to_owned),
            };
            let size = data_size(PLUGIN, &a, &q, SNAP);
            let got = get_with(PLUGIN, &a, &q, 4, SNAP, &strings);
            (size, got)
        };
        // Known.
        assert_eq!(
            translate(Some("SoundBaboundMic_Device_UID"), &reference),
            (Ok(4), Ok((u32_bytes(&[2]), 4)))
        );
        // Unknown, or no string.
        for uid in [Some("BlackHole2ch_UID"), Some(""), None] {
            assert_eq!(
                translate(uid, &reference),
                (Ok(4), Ok((u32_bytes(&[0]), 4)))
            );
        }
        // Badly sized.
        for bytes in [&[][..], &reference[..4], &[0xAB; 16][..]] {
            assert_eq!(
                translate(Some("SoundBaboundMic_Device_UID"), bytes),
                (
                    Err(kAudioHardwareBadPropertySizeError),
                    Err(kAudioHardwareBadPropertySizeError)
                )
            );
        }
        // A short output buffer.
        let q = Qualifier {
            bytes: &reference,
            uid: Some(DEVICE_UID.into()),
        };
        assert_eq!(
            get_with(PLUGIN, &a, &q, 3, SNAP, &strings),
            Err(kAudioHardwareBadPropertySizeError)
        );
    }

    #[test]
    fn the_rate_setter() {
        let a = addr(fcc(b"nsrt"), glob());
        // Wrong sizes.
        for data in [&[0u8; 4][..], &[0u8; 9][..], &[][..]] {
            assert_eq!(
                set(DEVICE, &a, data, SNAP),
                Err(kAudioHardwareBadPropertySizeError)
            );
        }
        // Unsupported rates.
        for rate in [96_000.0, 0.0, -48_000.0, f64::NAN, f64::INFINITY, 48_000.5] {
            assert_eq!(
                set(DEVICE, &a, &f64::to_ne_bytes(rate), SNAP),
                Err(kAudioHardwareIllegalOperationError),
                "{rate}"
            );
        }
        // Another rate, on every legal scope.
        for scope in [glob(), inpt(), outp()] {
            assert_eq!(
                set(
                    DEVICE,
                    &addr(fcc(b"nsrt"), scope),
                    &44_100f64.to_ne_bytes(),
                    SNAP
                ),
                Ok(SetEffect::RequestRate(44_100.0))
            );
        }
        // The current rate changes nothing.
        assert_eq!(
            set(DEVICE, &a, &48_000f64.to_ne_bytes(), SNAP),
            Ok(SetEffect::None)
        );
        let at_44 = Snapshot {
            rate: 44_100.0,
            ..SNAP
        };
        assert_eq!(
            set(DEVICE, &a, &48_000f64.to_ne_bytes(), at_44),
            Ok(SetEffect::RequestRate(48_000.0))
        );
    }

    #[test]
    fn the_format_setters() {
        for stream in [INPUT, OUTPUT] {
            for selector in [b"sfmt", b"pft "] {
                let a = addr(fcc(selector), glob());
                let at_48 = stream_format(48_000.0);
                // Wrong sizes.
                let bytes = encode_asbd(&at_48);
                assert_eq!(
                    set(stream, &a, &bytes[..39], SNAP),
                    Err(kAudioHardwareBadPropertySizeError)
                );
                let mut long = bytes.clone();
                long.push(0);
                assert_eq!(
                    set(stream, &a, &long, SNAP),
                    Err(kAudioHardwareBadPropertySizeError)
                );
                // The current format, also with another mReserved.
                assert_eq!(set(stream, &a, &bytes, SNAP), Ok(SetEffect::None));
                let reserved = AudioStreamBasicDescription {
                    mReserved: 7,
                    ..at_48
                };
                assert_eq!(
                    set(stream, &a, &encode_asbd(&reserved), SNAP),
                    Ok(SetEffect::None)
                );
                // The other available format requests its rate.
                assert_eq!(
                    set(stream, &a, &encode_asbd(&stream_format(44_100.0)), SNAP),
                    Ok(SetEffect::RequestRate(44_100.0))
                );
                // Every other field must match.
                let unsupported = [
                    AudioStreamBasicDescription {
                        mSampleRate: 96_000.0,
                        ..at_48
                    },
                    AudioStreamBasicDescription {
                        mSampleRate: f64::NAN,
                        ..at_48
                    },
                    AudioStreamBasicDescription {
                        mFormatID: fcc(b"aac "),
                        ..at_48
                    },
                    AudioStreamBasicDescription {
                        mFormatFlags: 4,
                        ..at_48
                    },
                    AudioStreamBasicDescription {
                        mBytesPerPacket: 4,
                        ..at_48
                    },
                    AudioStreamBasicDescription {
                        mFramesPerPacket: 2,
                        ..at_48
                    },
                    AudioStreamBasicDescription {
                        mBytesPerFrame: 4,
                        ..at_48
                    },
                    AudioStreamBasicDescription {
                        mChannelsPerFrame: 1,
                        ..at_48
                    },
                    AudioStreamBasicDescription {
                        mBitsPerChannel: 16,
                        ..at_48
                    },
                ];
                for format in unsupported {
                    assert_eq!(
                        set(stream, &a, &encode_asbd(&format), SNAP),
                        Err(kAudioDeviceUnsupportedFormatError),
                        "{format:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_property_that_is_not_settable() {
        for (object, selector, scope) in [
            (DEVICE, b"lnam", glob()),
            (DEVICE, b"dflt", inpt()),
            (PLUGIN, b"dev#", glob()),
            (INPUT, b"sfma", glob()),
        ] {
            let a = addr(fcc(selector), scope);
            assert_eq!(
                set(object, &a, &48_000f64.to_ne_bytes(), SNAP),
                Err(kAudioHardwareUnsupportedOperationError)
            );
        }
    }

    #[test]
    fn a_failed_string_is_the_unspecified_error() {
        let a = addr(fcc(b"lnam"), glob());
        assert_eq!(
            get(
                DEVICE,
                &a,
                &Qualifier::none(),
                8,
                SNAP,
                &|_| std::ptr::null()
            ),
            Err(kAudioHardwareUnspecifiedError)
        );
    }

    /// The expected scopes per (object, selector), written from the plan's
    /// table independently of [`ROWS`].
    fn expected(object: AudioObjectID, selector: u32) -> Option<(&'static str, bool)> {
        const PLUGIN_G: [&[u8; 4]; 8] = [
            b"bcls", b"clas", b"stdv", b"ownd", b"lmak", b"rsrc", b"dev#", b"uidd",
        ];
        const DEVICE_GIO: [&[u8; 4]; 20] = [
            b"bcls", b"clas", b"stdv", b"ownd", b"lnam", b"lmak", b"uid ", b"muid", b"tran",
            b"akin", b"clkd", b"cstb", b"livn", b"goin", b"hidn", b"ring", b"nsrt", b"nsr#",
            b"stm#", b"ctrl",
        ];
        const DEVICE_IO: [&[u8; 4]; 6] = [b"dflt", b"sflt", b"ltnc", b"saft", b"dch2", b"srnd"];
        const STREAM_G: [&[u8; 4]; 13] = [
            b"bcls", b"clas", b"stdv", b"ownd", b"sact", b"sdir", b"term", b"schn", b"ltnc",
            b"sfmt", b"pft ", b"sfma", b"pfta",
        ];
        let is = |list: &[&[u8; 4]]| list.iter().any(|code| fcc(code) == selector);
        let settable = [b"nsrt", b"sfmt", b"pft "]
            .iter()
            .any(|c| fcc(c) == selector);
        match object {
            PLUGIN if is(&PLUGIN_G) => Some(("G", false)),
            DEVICE if is(&DEVICE_GIO) => Some(("GIO", settable)),
            DEVICE if is(&DEVICE_IO) => Some(("IO", false)),
            INPUT | OUTPUT if is(&STREAM_G) => Some(("G", settable)),
            _ => None,
        }
    }

    #[test]
    fn the_agreement_sweep() {
        let mut selectors: Vec<u32> = ROWS.iter().map(|row| row.selector).collect();
        selectors.push(fcc(b"zzzz"));
        selectors.sort_unstable();
        selectors.dedup();
        let scopes = [("G", glob()), ("I", inpt()), ("O", outp()), ("P", ptru())];
        let strings = Strings::default();
        let uid_reference = [0xAB; 8];
        let mut checked = 0;
        for object in [0, PLUGIN, DEVICE, INPUT, OUTPUT, 5] {
            for &selector in &selectors {
                for (scope_name, scope) in scopes {
                    for element in [0, 1] {
                        let a = addr_at(selector, scope, element);
                        let what = format!(
                            "{object} {} {scope_name} {element}",
                            String::from_utf8_lossy(&selector.to_be_bytes())
                        );
                        let row = expected(object, selector)
                            .filter(|(legal, _)| element == 0 && legal.contains(scope_name));
                        let q = if selector == fcc(b"uidd") {
                            Qualifier {
                                bytes: &uid_reference,
                                uid: Some(DEVICE_UID.into()),
                            }
                        } else {
                            Qualifier::none()
                        };
                        let present = row.is_some();
                        assert_eq!(has(object, &a), present, "{what}");
                        let size = data_size(object, &a, &q, SNAP);
                        assert_eq!(size.is_ok(), present, "{what}");
                        let full = size.unwrap_or(1024);
                        let got = get_with(object, &a, &q, full, SNAP, &strings);
                        assert_eq!(got.is_ok(), present, "{what}");
                        if let Ok((bytes, out)) = &got {
                            assert_eq!(*out, full, "{what}");
                            assert_eq!(bytes.len() as u32, full, "{what}");
                        }
                        let settable = is_settable(object, &a);
                        let refused = set(object, &a, &[], SNAP)
                            == Err(kAudioHardwareUnsupportedOperationError);
                        match row {
                            Some((_, expect_settable)) => {
                                assert_eq!(settable, Ok(expect_settable), "{what}");
                                assert_eq!(refused, !expect_settable, "{what}");
                            }
                            None => {
                                let error = if kind_of(object).is_none() {
                                    kAudioHardwareBadObjectError
                                } else {
                                    kAudioHardwareUnknownPropertyError
                                };
                                assert_eq!(settable, Err(error), "{what}");
                                assert_eq!(size, Err(error), "{what}");
                                assert_eq!(got, Err(error), "{what}");
                                assert!(!refused, "{what}");
                            }
                        }
                        checked += 1;
                    }
                }
            }
        }
        assert!(checked > 0);
        // Every expected (object, selector) pair is a row, and no other.
        let mut rows = 0;
        for object in [PLUGIN, DEVICE, INPUT] {
            for &selector in &selectors {
                if expected(object, selector).is_some() {
                    rows += 1;
                }
            }
        }
        assert_eq!(rows, ROWS.len());
    }
}
