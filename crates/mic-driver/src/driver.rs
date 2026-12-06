//! The C boundary: the driver object the HAL holds, its function table, every
//! entry point, the host adapter and the CFPlugIn factory.
//!
//! # The driver object
//!
//! [`Driver`] is `#[repr(C)]` and starts with the pointer to the one static
//! function table, so a pointer to it is an `AudioServerPlugInDriverRef`.
//! Every entry point recovers `&Driver` from `inDriver` by a pointer cast,
//! after checking that the pointer is not null and that its first word is the
//! address of [`DRIVER_TABLE`]: a null or foreign pointer gives
//! `kAudioHardwareBadObjectError` (false for `HasProperty`, 0 for `AddRef` and
//! `Release`, `E_POINTER` for `QueryInterface`, which returns COM codes and
//! clears its out-pointer on every failure). Production has one driver in a
//! `OnceLock`, over the mach clock; tests build and leak their own, over a
//! fake clock, so they never share state.
//!
//! # Panics
//!
//! Every entry point runs its body inside `catch_unwind` and returns its
//! signature's failure value on a panic: `kAudioHardwareUnspecifiedError` for
//! a status, `E_UNEXPECTED` for `QueryInterface`, false for `HasProperty`,
//! null for the factory and the unchanged count for `AddRef` and `Release`.
//! Unwinding stays enabled (no `panic = "abort"`), so a panic never crosses
//! the C boundary. The realtime
//! bodies (`do_io_inner`, the zero timestamp, Begin, End and WillDo) carry
//! `no_panic` and have no panic path at all; the clock is read before the
//! timestamp's body, so that body makes no dynamic call.
//!
//! # Lifetime
//!
//! The factory hands out the one static driver and adds a reference; the
//! first creation also registers an instance of the factory with
//! `CFPlugInAddInstanceForFactory`, which is never removed. `Release` saturates
//! at 0 and never frees. So CFPlugIn never unloads the plug-in, and no unload
//! path exists that could outlive the host worker thread.

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::slice;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use objc2_core_audio::{
    AudioObjectID, AudioObjectPropertyAddress, AudioServerPlugInIOOperation,
    kAudioHardwareBadDeviceError, kAudioHardwareBadObjectError, kAudioHardwareBadStreamError,
    kAudioHardwareIllegalOperationError, kAudioHardwareNoError, kAudioHardwareUnspecifiedError,
    kAudioHardwareUnsupportedOperationError, kAudioPlugInPropertyTranslateUIDToDevice,
};
use objc2_core_foundation::{
    CFAllocator, CFDictionary, CFRetained, CFString, CFType, CFUUID, CFUUIDBytes,
};

use crate::Status;
use crate::abi::{
    ClientInfo, DRIVER_INTERFACE_UUID, DriverInterface, DriverRef, E_NOINTERFACE, E_POINTER,
    E_UNEXPECTED, HResult, HostRef, IOCycleInfo, IUNKNOWN_UUID, PLUGIN_TYPE_UUID, S_OK, uuid_bytes,
    uuid_from_bytes,
};
use crate::clock::{HostClock, MachClock};
use crate::device::{CHANNELS, DeviceCore, Host};
use crate::ids::{
    DEVICE_OBJECT_ID, FACTORY_UUID_BYTES, INPUT_STREAM_OBJECT_ID, OUTPUT_STREAM_OBJECT_ID,
    RING_FRAMES,
};
use crate::properties::{self, Qualifier, STRING_SIZE, SetEffect};

/// The most frames one IO operation touches. The HAL's IO buffer is far
/// smaller; the ring cannot hold more anyway.
const MAX_IO_FRAMES: usize = RING_FRAMES;

/// The driver's function table, shared by every [`Driver`].
pub static DRIVER_TABLE: DriverInterface = DriverInterface {
    _reserved: ptr::null_mut(),
    QueryInterface: query_interface,
    AddRef: add_ref,
    Release: release,
    Initialize: initialize,
    CreateDevice: create_device,
    DestroyDevice: destroy_device,
    AddDeviceClient: add_device_client,
    RemoveDeviceClient: remove_device_client,
    PerformDeviceConfigurationChange: perform_device_configuration_change,
    AbortDeviceConfigurationChange: abort_device_configuration_change,
    HasProperty: has_property,
    IsPropertySettable: is_property_settable,
    GetPropertyDataSize: get_property_data_size,
    GetPropertyData: get_property_data,
    SetPropertyData: set_property_data,
    StartIO: start_io,
    StopIO: stop_io,
    GetZeroTimeStamp: get_zero_time_stamp,
    WillDoIOOperation: will_do_io_operation,
    BeginIOOperation: begin_io_operation,
    DoIOOperation: do_io_operation,
    EndIOOperation: end_io_operation,
};

/// The driver object behind an `AudioServerPlugInDriverRef`. See the module
/// docs.
#[repr(C)]
pub struct Driver {
    /// Always [`DRIVER_TABLE`]; first, so a `*const Driver` is a driver
    /// reference.
    vtable: *const DriverInterface,
    /// The COM reference count, which never frees anything.
    refs: AtomicU32,
    /// Set by the first factory creation, which registers the instance.
    registered: AtomicBool,
    core: DeviceCore,
    /// Makes the non-realtime entry points panic, for the failure tests.
    #[cfg(test)]
    fault: AtomicBool,
}

// SAFETY: `vtable` points to the immutable static table; everything else is
// `Sync` and `Send` on its own.
unsafe impl Sync for Driver {}
// SAFETY: as above.
unsafe impl Send for Driver {}

impl Driver {
    /// A driver over a new [`DeviceCore`] on `clock`, with no reference yet.
    pub fn new(clock: &'static dyn HostClock) -> Option<Driver> {
        Some(Driver {
            vtable: &DRIVER_TABLE,
            refs: AtomicU32::new(0),
            registered: AtomicBool::new(false),
            core: DeviceCore::new(clock)?,
            #[cfg(test)]
            fault: AtomicBool::new(false),
        })
    }

    /// The driver reference the HAL holds.
    pub fn driver_ref(&self) -> DriverRef {
        ptr::from_ref(self).cast_mut().cast()
    }

    /// The device.
    #[cfg(test)]
    pub fn core(&self) -> &DeviceCore {
        &self.core
    }

    /// The current reference count.
    pub fn ref_count(&self) -> u32 {
        self.refs.load(Ordering::Acquire)
    }

    /// Adds a reference, saturating, and returns the new count.
    fn add_ref(&self) -> u32 {
        match self
            .refs
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
        {
            Ok(previous) => previous.saturating_add(1),
            Err(count) => count,
        }
    }

    /// Drops a reference, saturating at 0, and returns the new count. Never
    /// frees.
    fn release(&self) -> u32 {
        match self
            .refs
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
        {
            Ok(previous) => previous.saturating_sub(1),
            Err(count) => count,
        }
    }

    /// The forced panic of the failure tests; nothing in production.
    #[cfg(test)]
    fn fault_point(&self) {
        if self.fault.load(Ordering::SeqCst) {
            panic!("{FORCED_FAULT}");
        }
    }

    #[cfg(not(test))]
    #[inline(always)]
    fn fault_point(&self) {}
}

#[cfg(test)]
const FORCED_FAULT: &str = "sound-babound-mic: forced fault";

/// The driver behind `pointer`, or `None` for a null pointer or one whose
/// first word is not [`DRIVER_TABLE`].
///
/// # Safety
///
/// A non-null `pointer` must be readable for one pointer-sized word, as every
/// `AudioServerPlugInDriverRef` is.
unsafe fn lookup<'a>(pointer: *const c_void) -> Option<&'a Driver> {
    let first = pointer.cast::<*const DriverInterface>();
    if first.is_null() || !first.is_aligned() {
        return None;
    }
    // SAFETY: the caller guarantees one readable, and we checked aligned,
    // word.
    let table = unsafe { first.read() };
    if !ptr::eq(table, &DRIVER_TABLE) {
        return None;
    }
    // SAFETY: only a `Driver` starts with the address of `DRIVER_TABLE`, and
    // every driver lives for the rest of the process.
    Some(unsafe { &*pointer.cast::<Driver>() })
}

/// Runs `body`, giving `failure` if it panics.
fn guarded<T>(failure: T, body: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or(failure)
}

/// Runs a status-returning `body`, giving `kAudioHardwareUnspecifiedError`
/// if it panics.
fn status(body: impl FnOnce() -> Status) -> Status {
    guarded(kAudioHardwareUnspecifiedError, body)
}

/// Reads `*pointer`, or `None` for a null pointer.
///
/// # Safety
///
/// A non-null `pointer` must be readable for a `T`.
unsafe fn read<T: Copy>(pointer: *const T) -> Option<T> {
    if pointer.is_null() {
        None
    } else {
        // SAFETY: non-null and readable, by the caller.
        Some(unsafe { pointer.read_unaligned() })
    }
}

/// Writes `value` to `pointer`, which must be non-null and writable.
///
/// # Safety
///
/// `pointer` must be writable for a `T`.
unsafe fn write<T>(pointer: *mut T, value: T) {
    // SAFETY: by the caller.
    unsafe { pointer.write_unaligned(value) }
}

// ---------------------------------------------------------------------------
// IUnknown

unsafe extern "C" fn query_interface(
    driver: *mut c_void,
    uuid: CFUUIDBytes,
    out: *mut *mut c_void,
) -> HResult {
    if !out.is_null() {
        // SAFETY: a non-null out-pointer is writable (COM's contract).
        unsafe { write(out, ptr::null_mut()) };
    }
    // A COM call, so COM codes: `E_UNEXPECTED` for a panic, never an
    // `OSStatus` (the `status` helper is for the HAL callbacks only).
    let result = guarded(E_UNEXPECTED, || {
        // SAFETY: the HAL passes its driver reference.
        let Some(d) = (unsafe { lookup(driver) }) else {
            return E_POINTER;
        };
        d.fault_point();
        if out.is_null() {
            return E_POINTER;
        }
        let requested = uuid_bytes(&uuid);
        if requested == IUNKNOWN_UUID || requested == DRIVER_INTERFACE_UUID {
            d.add_ref();
            // SAFETY: checked non-null above.
            unsafe { write(out, driver) };
            S_OK
        } else {
            E_NOINTERFACE
        }
    });
    if result != S_OK && !out.is_null() {
        // SAFETY: as above.
        unsafe { write(out, ptr::null_mut()) };
    }
    result
}

unsafe extern "C" fn add_ref(driver: *mut c_void) -> u32 {
    // SAFETY: the HAL passes its driver reference.
    let found = unsafe { lookup(driver) };
    guarded(found.map_or(0, Driver::ref_count), || {
        let Some(d) = found else { return 0 };
        d.fault_point();
        d.add_ref()
    })
}

unsafe extern "C" fn release(driver: *mut c_void) -> u32 {
    // SAFETY: the HAL passes its driver reference.
    let found = unsafe { lookup(driver) };
    guarded(found.map_or(0, Driver::ref_count), || {
        let Some(d) = found else { return 0 };
        d.fault_point();
        d.release()
    })
}

// ---------------------------------------------------------------------------
// Basic operations

/// Runs `body` on the driver behind `driver`, inside `catch_unwind`, after
/// the fault point: `kAudioHardwareBadObjectError` for a null or foreign
/// pointer.
fn with_driver(driver: DriverRef, body: impl FnOnce(&Driver) -> Status) -> Status {
    status(|| {
        // SAFETY: the HAL passes its driver reference.
        let Some(d) = (unsafe { lookup(driver.cast_const().cast()) }) else {
            return kAudioHardwareBadObjectError;
        };
        d.fault_point();
        body(d)
    })
}

/// [`with_driver`] for an operation on the device `device`:
/// `kAudioHardwareBadDeviceError` for any other object.
fn with_device(
    driver: DriverRef,
    device: AudioObjectID,
    body: impl FnOnce(&Driver) -> Status,
) -> Status {
    with_driver(driver, |d| {
        if device != DEVICE_OBJECT_ID {
            return kAudioHardwareBadDeviceError;
        }
        body(d)
    })
}

unsafe extern "C" fn initialize(driver: DriverRef, host: HostRef) -> Status {
    with_driver(driver, |d| {
        if host.is_null() {
            return kAudioHardwareIllegalOperationError;
        }
        d.core.initialize(Box::new(CHost { host }))
    })
}

unsafe extern "C" fn create_device(
    driver: DriverRef,
    _description: *const CFDictionary,
    _client: *const ClientInfo,
    _out_device: *mut AudioObjectID,
) -> Status {
    with_driver(driver, |_| kAudioHardwareUnsupportedOperationError)
}

unsafe extern "C" fn destroy_device(driver: DriverRef, _device: AudioObjectID) -> Status {
    with_driver(driver, |_| kAudioHardwareUnsupportedOperationError)
}

unsafe extern "C" fn add_device_client(
    driver: DriverRef,
    device: AudioObjectID,
    _client: *const ClientInfo,
) -> Status {
    with_device(driver, device, |_| kAudioHardwareNoError)
}

unsafe extern "C" fn remove_device_client(
    driver: DriverRef,
    device: AudioObjectID,
    _client: *const ClientInfo,
) -> Status {
    with_device(driver, device, |_| kAudioHardwareNoError)
}

unsafe extern "C" fn perform_device_configuration_change(
    driver: DriverRef,
    device: AudioObjectID,
    action: u64,
    _info: *mut c_void,
) -> Status {
    with_device(driver, device, |d| d.core.perform_change(action))
}

unsafe extern "C" fn abort_device_configuration_change(
    driver: DriverRef,
    device: AudioObjectID,
    action: u64,
    _info: *mut c_void,
) -> Status {
    with_device(driver, device, |d| d.core.abort_change(action))
}

// ---------------------------------------------------------------------------
// Properties

/// The qualifier of a property call at `selector`: its raw bytes (empty for
/// a null qualifier) and, for `uidd`, the string its `CFStringRef` holds.
/// The reference is borrowed, never released.
///
/// # Safety
///
/// A non-null `data` must be readable for `size` bytes, and for `uidd` an
/// 8-byte qualifier must hold a null or valid CF object reference.
unsafe fn qualifier<'a>(selector: u32, size: u32, data: *const c_void) -> Qualifier<'a> {
    let bytes: &[u8] = match usize::try_from(size) {
        Ok(len) if len > 0 && !data.is_null() => {
            // SAFETY: readable for `size` bytes, by the caller.
            unsafe { slice::from_raw_parts(data.cast::<u8>(), len) }
        }
        _ => &[],
    };
    let uid = if selector == kAudioPlugInPropertyTranslateUIDToDevice && bytes.len() == STRING_SIZE
    {
        // SAFETY: 8 readable bytes holding a CF reference, by the caller.
        let string = unsafe { data.cast::<*const CFType>().read_unaligned() };
        // SAFETY: a non-null reference is a valid CF object, by the caller.
        unsafe { string.as_ref() }
            .and_then(|object| object.downcast_ref::<CFString>())
            .map(|text| text.to_string())
    } else {
        None
    };
    Qualifier { bytes, uid }
}

/// A new (+1) CFString holding `text`, which the caller releases.
fn make_string(text: &str) -> *const c_void {
    CFRetained::into_raw(CFString::from_str(text))
        .as_ptr()
        .cast_const()
        .cast()
}

unsafe extern "C" fn has_property(
    driver: DriverRef,
    object: AudioObjectID,
    _client_pid: i32,
    address: *const AudioObjectPropertyAddress,
) -> u8 {
    guarded(0, || {
        // SAFETY: the HAL passes its driver reference.
        let Some(d) = (unsafe { lookup(driver.cast_const().cast()) }) else {
            return 0;
        };
        d.fault_point();
        // SAFETY: a non-null address is readable (the HAL's contract).
        let Some(address) = (unsafe { read(address) }) else {
            return 0;
        };
        u8::from(properties::has(object, &address))
    })
}

unsafe extern "C" fn is_property_settable(
    driver: DriverRef,
    object: AudioObjectID,
    _client_pid: i32,
    address: *const AudioObjectPropertyAddress,
    out_settable: *mut u8,
) -> Status {
    with_driver(driver, |_| {
        // SAFETY: a non-null address is readable (the HAL's contract).
        let Some(address) = (unsafe { read(address) }) else {
            return kAudioHardwareIllegalOperationError;
        };
        if out_settable.is_null() {
            return kAudioHardwareIllegalOperationError;
        }
        match properties::is_settable(object, &address) {
            Ok(settable) => {
                // SAFETY: checked non-null; writable (the HAL's contract).
                unsafe { write(out_settable, u8::from(settable)) };
                kAudioHardwareNoError
            }
            Err(error) => error,
        }
    })
}

unsafe extern "C" fn get_property_data_size(
    driver: DriverRef,
    object: AudioObjectID,
    _client_pid: i32,
    address: *const AudioObjectPropertyAddress,
    qualifier_size: u32,
    qualifier_data: *const c_void,
    out_size: *mut u32,
) -> Status {
    with_driver(driver, |d| {
        // SAFETY: a non-null address is readable (the HAL's contract).
        let Some(address) = (unsafe { read(address) }) else {
            return kAudioHardwareIllegalOperationError;
        };
        if out_size.is_null() {
            return kAudioHardwareIllegalOperationError;
        }
        // SAFETY: the qualifier is as the HAL passed it.
        let qualifier = unsafe { qualifier(address.mSelector, qualifier_size, qualifier_data) };
        match properties::data_size(object, &address, &qualifier, d.core.snapshot()) {
            Ok(size) => {
                // SAFETY: checked non-null; writable (the HAL's contract).
                unsafe { write(out_size, size) };
                kAudioHardwareNoError
            }
            Err(error) => error,
        }
    })
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn get_property_data(
    driver: DriverRef,
    object: AudioObjectID,
    _client_pid: i32,
    address: *const AudioObjectPropertyAddress,
    qualifier_size: u32,
    qualifier_data: *const c_void,
    in_size: u32,
    out_size: *mut u32,
    out_data: *mut c_void,
) -> Status {
    with_driver(driver, |d| {
        // SAFETY: a non-null address is readable (the HAL's contract).
        let Some(address) = (unsafe { read(address) }) else {
            return kAudioHardwareIllegalOperationError;
        };
        if out_size.is_null() || (out_data.is_null() && in_size > 0) {
            return kAudioHardwareIllegalOperationError;
        }
        // SAFETY: the qualifier is as the HAL passed it.
        let qualifier = unsafe { qualifier(address.mSelector, qualifier_size, qualifier_data) };
        let result = properties::get(
            object,
            &address,
            &qualifier,
            in_size,
            d.core.snapshot(),
            &make_string,
        );
        match result {
            Ok((bytes, size)) => {
                if !bytes.is_empty() {
                    // SAFETY: `get` returns at most `in_size` bytes, and
                    // `out_data` is writable for `in_size` bytes (the HAL's
                    // contract); a non-empty result means `in_size > 0`, so
                    // `out_data` was checked non-null.
                    unsafe {
                        ptr::copy_nonoverlapping(
                            bytes.as_ptr(),
                            out_data.cast::<u8>(),
                            bytes.len(),
                        );
                    }
                }
                // SAFETY: checked non-null; writable (the HAL's contract).
                unsafe { write(out_size, size) };
                kAudioHardwareNoError
            }
            Err(error) => error,
        }
    })
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn set_property_data(
    driver: DriverRef,
    object: AudioObjectID,
    _client_pid: i32,
    address: *const AudioObjectPropertyAddress,
    _qualifier_size: u32,
    _qualifier_data: *const c_void,
    in_size: u32,
    in_data: *const c_void,
) -> Status {
    with_driver(driver, |d| {
        // SAFETY: a non-null address is readable (the HAL's contract).
        let Some(address) = (unsafe { read(address) }) else {
            return kAudioHardwareIllegalOperationError;
        };
        let data: &[u8] = match usize::try_from(in_size) {
            Ok(0) => &[],
            Ok(len) if !in_data.is_null() => {
                // SAFETY: readable for `in_size` bytes (the HAL's contract).
                unsafe { slice::from_raw_parts(in_data.cast::<u8>(), len) }
            }
            _ => return kAudioHardwareIllegalOperationError,
        };
        match properties::set(object, &address, data, d.core.snapshot()) {
            Ok(SetEffect::None) => kAudioHardwareNoError,
            Ok(SetEffect::RequestRate(rate)) => d.core.request_rate(rate),
            Err(error) => error,
        }
    })
}

// ---------------------------------------------------------------------------
// IO

unsafe extern "C" fn start_io(driver: DriverRef, device: AudioObjectID, _client: u32) -> Status {
    with_device(driver, device, |d| d.core.start_io())
}

unsafe extern "C" fn stop_io(driver: DriverRef, device: AudioObjectID, _client: u32) -> Status {
    with_device(driver, device, |d| d.core.stop_io())
}

unsafe extern "C" fn get_zero_time_stamp(
    driver: DriverRef,
    device: AudioObjectID,
    _client: u32,
    out_sample_time: *mut f64,
    out_host_time: *mut u64,
    out_seed: *mut u64,
) -> Status {
    status(|| {
        // SAFETY: the HAL passes its driver reference.
        let Some(d) = (unsafe { lookup(driver.cast_const().cast()) }) else {
            return kAudioHardwareBadObjectError;
        };
        let now = d.core.clock().now();
        // SAFETY: the out-pointers are as the HAL passed them.
        unsafe { zero_time_stamp_inner(d, device, now, out_sample_time, out_host_time, out_seed) }
    })
}

/// GetZeroTimeStamp's body at host time `now`. Realtime: no lock, no
/// allocation, no panic path.
///
/// # Safety
///
/// Non-null out-pointers must be writable.
#[cfg_attr(no_panic_check, no_panic::no_panic)]
unsafe fn zero_time_stamp_inner(
    d: &Driver,
    device: AudioObjectID,
    now: u64,
    out_sample_time: *mut f64,
    out_host_time: *mut u64,
    out_seed: *mut u64,
) -> Status {
    if device != DEVICE_OBJECT_ID {
        return kAudioHardwareBadDeviceError;
    }
    if out_sample_time.is_null() || out_host_time.is_null() || out_seed.is_null() {
        return kAudioHardwareIllegalOperationError;
    }
    match d.core.timeline().zero_timestamp(now) {
        Ok((sample_time, host_time, seed)) => {
            // SAFETY: checked non-null; writable, by the caller.
            unsafe {
                write(out_sample_time, sample_time);
                write(out_host_time, host_time);
                write(out_seed, seed);
            }
            kAudioHardwareNoError
        }
        Err(error) => error,
    }
}

unsafe extern "C" fn will_do_io_operation(
    driver: DriverRef,
    device: AudioObjectID,
    _client: u32,
    operation: u32,
    out_will_do: *mut u8,
    out_in_place: *mut u8,
) -> Status {
    status(|| {
        // SAFETY: the HAL passes its driver reference.
        let Some(d) = (unsafe { lookup(driver.cast_const().cast()) }) else {
            return kAudioHardwareBadObjectError;
        };
        // SAFETY: the out-pointers are as the HAL passed them.
        unsafe { will_do_inner(d, device, operation, out_will_do, out_in_place) }
    })
}

/// WillDoIOOperation's body: ReadInput and WriteMix are done in place,
/// nothing else is done.
///
/// # Safety
///
/// Non-null out-pointers must be writable.
#[cfg_attr(no_panic_check, no_panic::no_panic)]
unsafe fn will_do_inner(
    _d: &Driver,
    device: AudioObjectID,
    operation: u32,
    out_will_do: *mut u8,
    out_in_place: *mut u8,
) -> Status {
    if device != DEVICE_OBJECT_ID {
        return kAudioHardwareBadDeviceError;
    }
    if out_will_do.is_null() || out_in_place.is_null() {
        return kAudioHardwareIllegalOperationError;
    }
    let operation = AudioServerPlugInIOOperation(operation);
    let will_do = operation == AudioServerPlugInIOOperation::ReadInput
        || operation == AudioServerPlugInIOOperation::WriteMix;
    // SAFETY: checked non-null; writable, by the caller.
    unsafe {
        write(out_will_do, u8::from(will_do));
        write(out_in_place, 1);
    }
    kAudioHardwareNoError
}

unsafe extern "C" fn begin_io_operation(
    driver: DriverRef,
    device: AudioObjectID,
    _client: u32,
    _operation: u32,
    _frames: u32,
    _cycle: *const IOCycleInfo,
) -> Status {
    status(|| {
        // SAFETY: the HAL passes its driver reference.
        let Some(d) = (unsafe { lookup(driver.cast_const().cast()) }) else {
            return kAudioHardwareBadObjectError;
        };
        begin_end_inner(d, device)
    })
}

unsafe extern "C" fn end_io_operation(
    driver: DriverRef,
    device: AudioObjectID,
    _client: u32,
    _operation: u32,
    _frames: u32,
    _cycle: *const IOCycleInfo,
) -> Status {
    status(|| {
        // SAFETY: the HAL passes its driver reference.
        let Some(d) = (unsafe { lookup(driver.cast_const().cast()) }) else {
            return kAudioHardwareBadObjectError;
        };
        begin_end_inner(d, device)
    })
}

/// Begin and End: nothing to do after the device check.
#[cfg_attr(no_panic_check, no_panic::no_panic)]
fn begin_end_inner(_d: &Driver, device: AudioObjectID) -> Status {
    if device != DEVICE_OBJECT_ID {
        return kAudioHardwareBadDeviceError;
    }
    kAudioHardwareNoError
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn do_io_operation(
    driver: DriverRef,
    device: AudioObjectID,
    stream: AudioObjectID,
    _client: u32,
    operation: u32,
    frames: u32,
    cycle: *const IOCycleInfo,
    main_buffer: *mut c_void,
    _secondary_buffer: *mut c_void,
) -> Status {
    status(|| {
        // SAFETY: the HAL passes its driver reference.
        let Some(d) = (unsafe { lookup(driver.cast_const().cast()) }) else {
            return kAudioHardwareBadObjectError;
        };
        // SAFETY: the cycle info and the buffer are as the HAL passed them.
        unsafe { do_io_inner(d, device, stream, operation, frames, cycle, main_buffer) }
    })
}

/// DoIOOperation's body: ReadInput on the input stream reads the ring at the
/// cycle's input time, WriteMix on the output stream writes it at the output
/// time, over `frames` interleaved stereo frames of the main buffer. A read
/// of more than [`MAX_IO_FRAMES`] is refused with
/// `kAudioHardwareIllegalOperationError` and leaves the buffer untouched; a
/// longer write keeps its first [`MAX_IO_FRAMES`]. Other operations do
/// nothing. Realtime: no lock, no
/// allocation, no panic path.
///
/// # Safety
///
/// A non-null `cycle` must be readable, and a non-null `buffer` must be
/// readable and writable for `frames` stereo `f32` frames.
#[cfg_attr(no_panic_check, no_panic::no_panic)]
unsafe fn do_io_inner(
    d: &Driver,
    device: AudioObjectID,
    stream: AudioObjectID,
    operation: u32,
    frames: u32,
    cycle: *const IOCycleInfo,
    buffer: *mut c_void,
) -> Status {
    if device != DEVICE_OBJECT_ID {
        return kAudioHardwareBadDeviceError;
    }
    let operation = AudioServerPlugInIOOperation(operation);
    let reading = if operation == AudioServerPlugInIOOperation::ReadInput {
        if stream != INPUT_STREAM_OBJECT_ID {
            return kAudioHardwareBadStreamError;
        }
        true
    } else if operation == AudioServerPlugInIOOperation::WriteMix {
        if stream != OUTPUT_STREAM_OBJECT_ID {
            return kAudioHardwareBadStreamError;
        }
        false
    } else {
        return kAudioHardwareNoError;
    };
    let buffer = buffer.cast::<f32>();
    if cycle.is_null() || buffer.is_null() || !buffer.is_aligned() {
        return kAudioHardwareIllegalOperationError;
    }
    // SAFETY: checked non-null; readable, by the caller.
    let cycle = unsafe { cycle.read_unaligned() };
    let frames = usize::try_from(frames).unwrap_or(usize::MAX);
    // A read longer than the ring cannot be answered with the frames of its
    // sample times, so it is refused, leaving the buffer as it was; a longer
    // write keeps only what the ring holds.
    if reading && frames > MAX_IO_FRAMES {
        return kAudioHardwareIllegalOperationError;
    }
    let frames = frames.min(MAX_IO_FRAMES);
    let Some(samples) = frames.checked_mul(CHANNELS as usize) else {
        return kAudioHardwareIllegalOperationError;
    };
    if reading {
        // SAFETY: non-null, aligned, and writable for `frames` stereo frames
        // by the caller; nothing else aliases the HAL's buffer during the call.
        let out = unsafe { slice::from_raw_parts_mut(buffer, samples) };
        d.core.ring().read(cycle.mInputTime.mSampleTime, out);
    } else {
        // SAFETY: non-null, aligned, and readable for `frames` stereo frames
        // by the caller.
        let mix = unsafe { slice::from_raw_parts(buffer.cast_const(), samples) };
        d.core.ring().write(cycle.mOutputTime.mSampleTime, mix);
    }
    kAudioHardwareNoError
}

// ---------------------------------------------------------------------------
// The host

/// [`Host`] over the `AudioServerPlugInHostInterface` given at `Initialize`.
struct CHost {
    host: HostRef,
}

// SAFETY: the host table is immutable and lives as long as the plug-in; the
// HAL's host routines may be called from any thread.
unsafe impl Send for CHost {}

impl Host for CHost {
    fn properties_changed(
        &self,
        object: AudioObjectID,
        addresses: &[AudioObjectPropertyAddress],
    ) -> Status {
        let Ok(count) = u32::try_from(addresses.len()) else {
            return kAudioHardwareUnspecifiedError;
        };
        // SAFETY: the host table outlives the driver (the HAL's contract).
        let Some(routine) = (unsafe { (*self.host).PropertiesChanged }) else {
            return kAudioHardwareUnspecifiedError;
        };
        // SAFETY: `addresses` holds `count` addresses.
        unsafe { routine(self.host, object, count, addresses.as_ptr()) }
    }

    fn request_config_change(&self, device: AudioObjectID, action: u64) -> Status {
        // SAFETY: the host table outlives the driver (the HAL's contract).
        let Some(routine) = (unsafe { (*self.host).RequestDeviceConfigurationChange }) else {
            return kAudioHardwareUnspecifiedError;
        };
        // SAFETY: a null change info is allowed.
        unsafe { routine(self.host, device, action, ptr::null_mut()) }
    }
}

// ---------------------------------------------------------------------------
// The factory

/// Registers the plug-in's instance with CFPlugIn; fakeable for tests.
pub trait Registrar {
    /// `CFPlugInAddInstanceForFactory` for the factory `factory`.
    fn add_instance_for_factory(&self, factory: [u8; 16]);
}

// CoreFoundation, declared by hand: `objc2-core-foundation` puts it behind
// the `CFBundle` feature, which the driver needs nothing else from.
unsafe extern "C" {
    fn CFPlugInAddInstanceForFactory(factory_id: *const CFUUID);
}

/// The real [`Registrar`].
struct CFPlugInRegistrar;

impl Registrar for CFPlugInRegistrar {
    fn add_instance_for_factory(&self, factory: [u8; 16]) {
        if let Some(uuid) = CFUUID::from_uuid_bytes(None, uuid_from_bytes(factory)) {
            // SAFETY: `uuid` is a valid CFUUID for the duration of the call.
            unsafe { CFPlugInAddInstanceForFactory(CFRetained::as_ptr(&uuid).as_ptr()) };
        }
    }
}

/// The mach host clock of the production driver.
static MACH_CLOCK: MachClock = MachClock;

/// The production driver, made by the first factory call.
static DRIVER: OnceLock<Option<Driver>> = OnceLock::new();

/// The factory's body: the driver in `cell` (made by `make` on the first
/// call) with one reference added, only for the AudioServerPlugIn type; on
/// the first creation the instance is registered through `registrar`, and
/// never removed. Null for a null or other type.
///
/// # Safety
///
/// A non-null `type_uuid` must be a valid `CFUUIDRef`.
unsafe fn create(
    cell: &'static OnceLock<Option<Driver>>,
    make: impl FnOnce() -> Option<Driver>,
    registrar: &dyn Registrar,
    type_uuid: *const CFUUID,
) -> *mut c_void {
    // SAFETY: a non-null pointer is a valid CFUUID, by the caller.
    let Some(type_uuid) = (unsafe { type_uuid.as_ref() }) else {
        return ptr::null_mut();
    };
    if uuid_bytes(&type_uuid.uuid_bytes()) != PLUGIN_TYPE_UUID {
        return ptr::null_mut();
    }
    let Some(driver) = cell.get_or_init(make).as_ref() else {
        return ptr::null_mut();
    };
    if !driver.registered.swap(true, Ordering::AcqRel) {
        registrar.add_instance_for_factory(FACTORY_UUID_BYTES);
    }
    driver.add_ref();
    driver.driver_ref().cast()
}

/// The CFPlugIn factory named in `Info.plist`: the one driver instance for
/// the AudioServerPlugIn type UUID, null otherwise.
///
/// # Safety
///
/// A non-null `type_uuid` must be a valid `CFUUIDRef`.
#[unsafe(no_mangle)]
#[allow(non_snake_case)]
pub unsafe extern "C" fn SoundBaboundMicFactory(
    _allocator: *const CFAllocator,
    type_uuid: *const CFUUID,
) -> *mut c_void {
    // SAFETY: CFPlugIn passes a valid type UUID.
    unsafe {
        factory(
            &DRIVER,
            || Driver::new(&MACH_CLOCK),
            &CFPlugInRegistrar,
            type_uuid,
        )
    }
}

/// The factory: [`create`] inside `catch_unwind`, null on a panic.
///
/// # Safety
///
/// As for [`create`].
unsafe fn factory(
    cell: &'static OnceLock<Option<Driver>>,
    make: impl FnOnce() -> Option<Driver>,
    registrar: &dyn Registrar,
    type_uuid: *const CFUUID,
) -> *mut c_void {
    // SAFETY: by the caller.
    guarded(ptr::null_mut(), || unsafe {
        create(cell, make, registrar, type_uuid)
    })
}

#[cfg(test)]
mod tests;
