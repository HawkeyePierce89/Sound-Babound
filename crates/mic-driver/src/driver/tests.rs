//! The C boundary, tested in-process through a test [`Driver`]'s function
//! table, with a fake clock and a Rust [`FakeHostBox`] behind the host
//! interface.

use super::*;

use std::sync::atomic::AtomicU64;
use std::sync::{Mutex, Once};

use objc2_core_audio::{
    kAudioDevicePropertyDeviceIsRunning, kAudioDevicePropertyNominalSampleRate,
    kAudioDevicePropertyStreams, kAudioDevicePropertyZeroTimeStampPeriod,
    kAudioHardwareBadPropertySizeError, kAudioHardwareUnknownPropertyError,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyName, kAudioObjectPropertyOwnedObjects,
    kAudioObjectPropertyScopeGlobal, kAudioPlugInPropertyTranslateUIDToDevice,
};

use crate::abi::HostInterface;
use crate::ids::{DEVICE_NAME, DEVICE_UID, PLUGIN_OBJECT_ID, RING_FRAMES, ZERO_TIMESTAMP_PERIOD};

// ---------------------------------------------------------------------------
// Fixtures

struct FakeClock {
    now: AtomicU64,
}

impl HostClock for FakeClock {
    fn now(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
    fn timebase(&self) -> (u32, u32) {
        (1, 1)
    }
}

/// What the fake host recorded.
#[derive(Debug, Clone, PartialEq)]
enum HostCall {
    Changed(AudioObjectID, Vec<AudioObjectPropertyAddress>),
    Request(AudioObjectID, u64),
}

/// The host interface first, so a `HostRef` is a pointer to the box, then the
/// recorder.
#[repr(C)]
struct FakeHostBox {
    interface: HostInterface,
    calls: Mutex<Vec<HostCall>>,
}

impl FakeHostBox {
    fn leaked() -> &'static FakeHostBox {
        Box::leak(Box::new(FakeHostBox {
            interface: HostInterface {
                PropertiesChanged: Some(fake_properties_changed),
                CopyFromStorage: None,
                WriteToStorage: None,
                DeleteFromStorage: None,
                RequestDeviceConfigurationChange: Some(fake_request_change),
            },
            calls: Mutex::new(Vec::new()),
        }))
    }

    fn host_ref(&'static self) -> HostRef {
        ptr::from_ref(self).cast()
    }

    fn calls(&self) -> Vec<HostCall> {
        self.calls.lock().unwrap().clone()
    }

    fn record(host: HostRef, call: HostCall) {
        // SAFETY: every host ref the tests pass is a leaked `FakeHostBox`.
        let fake = unsafe { &*host.cast::<FakeHostBox>() };
        fake.calls.lock().unwrap().push(call);
    }
}

unsafe extern "C" fn fake_properties_changed(
    host: HostRef,
    object: AudioObjectID,
    count: u32,
    addresses: *const AudioObjectPropertyAddress,
) -> Status {
    // SAFETY: the driver passes `count` addresses.
    let addresses = unsafe { slice::from_raw_parts(addresses, count as usize) }.to_vec();
    FakeHostBox::record(host, HostCall::Changed(object, addresses));
    0
}

unsafe extern "C" fn fake_request_change(
    host: HostRef,
    device: AudioObjectID,
    action: u64,
    _info: *mut c_void,
) -> Status {
    FakeHostBox::record(host, HostCall::Request(device, action));
    0
}

struct Fixture {
    driver: &'static Driver,
    clock: &'static FakeClock,
}

impl Fixture {
    fn new() -> Fixture {
        let clock: &'static FakeClock = Box::leak(Box::new(FakeClock {
            now: AtomicU64::new(1_000),
        }));
        let driver = Box::leak(Box::new(Driver::new(clock).unwrap()));
        Fixture { driver, clock }
    }

    /// A fixture initialized over a fresh fake host.
    fn initialized() -> (Fixture, &'static FakeHostBox) {
        let fixture = Fixture::new();
        let host = FakeHostBox::leaked();
        assert_eq!(
            unsafe { (fixture.table().Initialize)(fixture.r(), host.host_ref()) },
            0
        );
        (fixture, host)
    }

    fn r(&self) -> DriverRef {
        self.driver.driver_ref()
    }

    fn unknown(&self) -> *mut c_void {
        self.r().cast()
    }

    /// The table, reached through the driver reference as the HAL does.
    fn table(&self) -> &'static DriverInterface {
        // SAFETY: a driver reference points to the table pointer.
        unsafe { &**self.r() }
    }

    fn get_bytes(
        &self,
        object: AudioObjectID,
        address: &AudioObjectPropertyAddress,
        qualifier: &[u8],
        in_size: u32,
    ) -> Result<Vec<u8>, Status> {
        let mut out = vec![0u8; in_size as usize];
        let mut out_size = 0u32;
        let status = unsafe {
            (self.table().GetPropertyData)(
                self.r(),
                object,
                0,
                address,
                qualifier.len() as u32,
                if qualifier.is_empty() {
                    ptr::null()
                } else {
                    qualifier.as_ptr().cast()
                },
                in_size,
                &mut out_size,
                out.as_mut_ptr().cast(),
            )
        };
        if status != 0 {
            return Err(status);
        }
        out.truncate(out_size as usize);
        Ok(out)
    }

    fn rate(&self) -> f64 {
        let bytes = self
            .get_bytes(
                DEVICE_OBJECT_ID,
                &global(kAudioDevicePropertyNominalSampleRate),
                &[],
                8,
            )
            .unwrap();
        f64::from_ne_bytes(bytes.try_into().unwrap())
    }

    fn do_io(
        &self,
        stream: AudioObjectID,
        operation: AudioServerPlugInIOOperation,
        sample_time: f64,
        buffer: &mut [f32],
    ) -> Status {
        let cycle = cycle_for(operation, sample_time);
        unsafe {
            (self.table().DoIOOperation)(
                self.r(),
                DEVICE_OBJECT_ID,
                stream,
                0,
                operation.0,
                (buffer.len() / 2) as u32,
                &cycle,
                buffer.as_mut_ptr().cast(),
                ptr::null_mut(),
            )
        }
    }
}

fn global(selector: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// How far a cycle's output time runs ahead of its input time, in frames:
/// more than a ring, so an IO that used the other time would miss entirely.
const OUTPUT_AHEAD: f64 = 2.0 * RING_FRAMES as f64;

/// A cycle whose time for `operation` is `sample_time` (the input time of a
/// ReadInput, the output time of a WriteMix), with the output time
/// `OUTPUT_AHEAD` frames after the input time, as in the HAL.
fn cycle_for(operation: AudioServerPlugInIOOperation, sample_time: f64) -> IOCycleInfo {
    // SAFETY: an all-zero `AudioServerPlugInIOCycleInfo` is valid.
    let mut cycle: IOCycleInfo = unsafe { std::mem::zeroed() };
    let input = if operation == AudioServerPlugInIOOperation::WriteMix {
        sample_time - OUTPUT_AHEAD
    } else {
        sample_time
    };
    cycle.mInputTime.mSampleTime = input;
    cycle.mOutputTime.mSampleTime = input + OUTPUT_AHEAD;
    cycle
}

fn cf_uuid(bytes: [u8; 16]) -> CFRetained<CFUUID> {
    CFUUID::from_uuid_bytes(None, uuid_from_bytes(bytes)).unwrap()
}

/// Silences the panic message of the forced faults only.
fn quiet_forced_faults() {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let forced = info
                .payload()
                .downcast_ref::<String>()
                .is_some_and(|message| message == FORCED_FAULT);
            if !forced {
                previous(info);
            }
        }));
    });
}

#[derive(Default)]
struct FakeRegistrar {
    added: Mutex<Vec<[u8; 16]>>,
    panics: bool,
}

impl Registrar for FakeRegistrar {
    fn add_instance_for_factory(&self, factory: [u8; 16]) {
        if self.panics {
            panic!("{FORCED_FAULT}");
        }
        self.added.lock().unwrap().push(factory);
    }
}

fn leaked_cell() -> &'static OnceLock<Option<Driver>> {
    Box::leak(Box::new(OnceLock::new()))
}

fn test_driver() -> Option<Driver> {
    let clock: &'static FakeClock = Box::leak(Box::new(FakeClock {
        now: AtomicU64::new(0),
    }));
    Driver::new(clock)
}

// ---------------------------------------------------------------------------
// The factory

#[test]
fn the_factory_answers_only_the_plug_in_type() {
    let cell = leaked_cell();
    let registrar = FakeRegistrar::default();
    let right = cf_uuid(PLUGIN_TYPE_UUID);
    let wrong = cf_uuid(DRIVER_INTERFACE_UUID);

    let none = unsafe {
        create(
            cell,
            test_driver,
            &registrar,
            CFRetained::as_ptr(&wrong).as_ptr(),
        )
    };
    assert!(none.is_null());
    let none = unsafe { create(cell, test_driver, &registrar, ptr::null()) };
    assert!(none.is_null());
    assert!(cell.get().is_none(), "a refused type makes no driver");

    let instance = unsafe {
        factory(
            cell,
            test_driver,
            &registrar,
            CFRetained::as_ptr(&right).as_ptr(),
        )
    };
    let driver = cell.get().unwrap().as_ref().unwrap();
    assert_eq!(instance, driver.driver_ref().cast());
    assert_eq!(driver.ref_count(), 1);

    // The exported factory refuses a wrong type and a null one without
    // touching the production driver.
    let exported =
        unsafe { SoundBaboundMicFactory(ptr::null(), CFRetained::as_ptr(&wrong).as_ptr()) };
    assert!(exported.is_null());
    assert!(unsafe { SoundBaboundMicFactory(ptr::null(), ptr::null()) }.is_null());
    assert!(DRIVER.get().is_none());
}

#[test]
fn the_instance_is_registered_once_and_never_removed() {
    let cell = leaked_cell();
    let registrar = FakeRegistrar::default();
    let right = cf_uuid(PLUGIN_TYPE_UUID);
    let first = unsafe {
        factory(
            cell,
            test_driver,
            &registrar,
            CFRetained::as_ptr(&right).as_ptr(),
        )
    };
    let second = unsafe {
        factory(
            cell,
            test_driver,
            &registrar,
            CFRetained::as_ptr(&right).as_ptr(),
        )
    };
    assert_eq!(first, second, "one static instance");
    assert_eq!(*registrar.added.lock().unwrap(), [FACTORY_UUID_BYTES]);
    let driver = cell.get().unwrap().as_ref().unwrap();
    assert_eq!(driver.ref_count(), 2);
    // Releasing every reference removes nothing and frees nothing.
    unsafe {
        (driver.vtable.as_ref().unwrap().Release)(first);
        (driver.vtable.as_ref().unwrap().Release)(first);
    }
    assert_eq!(driver.ref_count(), 0);
    assert_eq!(registrar.added.lock().unwrap().len(), 1);
    assert_eq!(driver.core().rate(), 48_000.0, "still usable");
}

// ---------------------------------------------------------------------------
// IUnknown

#[test]
fn query_interface_answers_iunknown_and_the_driver_interface() {
    let f = Fixture::new();
    let query = f.table().QueryInterface;
    for uuid in [IUNKNOWN_UUID, DRIVER_INTERFACE_UUID] {
        let before = f.driver.ref_count();
        let mut out: *mut c_void = ptr::null_mut();
        assert_eq!(
            unsafe { query(f.unknown(), uuid_from_bytes(uuid), &mut out) },
            S_OK
        );
        assert_eq!(out, f.unknown(), "the same pointer");
        assert_eq!(f.driver.ref_count(), before + 1);
    }

    let before = f.driver.ref_count();
    let mut out: *mut c_void = f.unknown();
    let random = [
        0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0x4D, 0xEF, 0x80, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06,
        0x07,
    ];
    assert_eq!(
        unsafe { query(f.unknown(), uuid_from_bytes(random), &mut out) },
        E_NOINTERFACE
    );
    assert!(out.is_null());
    assert_eq!(f.driver.ref_count(), before);

    assert_eq!(
        unsafe { query(f.unknown(), uuid_from_bytes(IUNKNOWN_UUID), ptr::null_mut()) },
        E_POINTER
    );
}

#[test]
fn add_ref_and_release_count_and_saturate() {
    let f = Fixture::new();
    let t = f.table();
    unsafe {
        assert_eq!((t.AddRef)(f.unknown()), 1);
        assert_eq!((t.AddRef)(f.unknown()), 2);
        assert_eq!((t.Release)(f.unknown()), 1);
        assert_eq!((t.Release)(f.unknown()), 0);
        assert_eq!((t.Release)(f.unknown()), 0, "saturates at 0");
        assert_eq!((t.AddRef)(f.unknown()), 1);
    }
    f.driver.refs.store(u32::MAX, Ordering::SeqCst);
    assert_eq!(
        unsafe { (t.AddRef)(f.unknown()) },
        u32::MAX,
        "saturates at the top"
    );
}

#[test]
fn null_and_foreign_driver_pointers_are_bad_objects() {
    let f = Fixture::new();
    let t = f.table();
    // A foreign object whose first word is some other table.
    let other_table = 0usize;
    let foreign_word: *const usize = &other_table;
    let foreign: Box<*const usize> = Box::new(foreign_word);
    let foreign: DriverRef = Box::into_raw(foreign).cast();
    for bad in [ptr::null_mut(), foreign] {
        unsafe {
            assert_eq!(
                (t.StartIO)(bad, DEVICE_OBJECT_ID, 0),
                kAudioHardwareBadObjectError
            );
            assert_eq!(
                (t.Initialize)(bad, FakeHostBox::leaked().host_ref()),
                kAudioHardwareBadObjectError
            );
            assert_eq!(
                (t.HasProperty)(bad, DEVICE_OBJECT_ID, 0, &global(kAudioObjectPropertyName)),
                0
            );
            assert_eq!((t.AddRef)(bad.cast()), 0);
            assert_eq!((t.Release)(bad.cast()), 0);
            let (mut s, mut h, mut seed) = (0.0, 0, 0);
            assert_eq!(
                (t.GetZeroTimeStamp)(bad, DEVICE_OBJECT_ID, 0, &mut s, &mut h, &mut seed),
                kAudioHardwareBadObjectError
            );
            // `QueryInterface` speaks COM: `E_POINTER`, and `out` cleared.
            let mut out: *mut c_void = f.unknown();
            assert_eq!(
                (t.QueryInterface)(bad.cast(), uuid_from_bytes(IUNKNOWN_UUID), &mut out),
                E_POINTER
            );
            assert!(out.is_null());
            // A null `out` with a bad driver too.
            assert_eq!(
                (t.QueryInterface)(bad.cast(), uuid_from_bytes(IUNKNOWN_UUID), ptr::null_mut()),
                E_POINTER
            );
        }
    }
    // SAFETY: made by `Box::into_raw` above.
    drop(unsafe { Box::from_raw(foreign.cast::<*const usize>()) });
}

// ---------------------------------------------------------------------------
// Basic operations

#[test]
fn initialize_twice_is_refused() {
    let (f, host) = Fixture::initialized();
    assert_eq!(
        unsafe { (f.table().Initialize)(f.r(), host.host_ref()) },
        kAudioHardwareIllegalOperationError
    );
    let fresh = Fixture::new();
    assert_eq!(
        unsafe { (fresh.table().Initialize)(fresh.r(), ptr::null()) },
        kAudioHardwareIllegalOperationError
    );
}

#[test]
fn create_and_destroy_are_unsupported_and_clients_are_ignored() {
    let f = Fixture::new();
    let t = f.table();
    let mut device = 0;
    unsafe {
        assert_eq!(
            (t.CreateDevice)(f.r(), ptr::null(), ptr::null(), &mut device),
            kAudioHardwareUnsupportedOperationError
        );
        assert_eq!(
            (t.DestroyDevice)(f.r(), DEVICE_OBJECT_ID),
            kAudioHardwareUnsupportedOperationError
        );
        assert_eq!((t.AddDeviceClient)(f.r(), DEVICE_OBJECT_ID, ptr::null()), 0);
        assert_eq!(
            (t.RemoveDeviceClient)(f.r(), DEVICE_OBJECT_ID, ptr::null()),
            0
        );
        assert_eq!(
            (t.AddDeviceClient)(f.r(), PLUGIN_OBJECT_ID, ptr::null()),
            kAudioHardwareBadDeviceError
        );
    }
}

// ---------------------------------------------------------------------------
// Properties

#[test]
fn property_calls_for_a_scalar_a_list_and_a_string() {
    let f = Fixture::new();
    let t = f.table();

    // A scalar.
    let period = global(kAudioDevicePropertyZeroTimeStampPeriod);
    assert_eq!(
        unsafe { (t.HasProperty)(f.r(), DEVICE_OBJECT_ID, 0, &period) },
        1
    );
    let mut size = 0;
    assert_eq!(
        unsafe {
            (t.GetPropertyDataSize)(
                f.r(),
                DEVICE_OBJECT_ID,
                0,
                &period,
                0,
                ptr::null(),
                &mut size,
            )
        },
        0
    );
    assert_eq!(size, 4);
    let bytes = f.get_bytes(DEVICE_OBJECT_ID, &period, &[], 4).unwrap();
    assert_eq!(bytes, ZERO_TIMESTAMP_PERIOD.to_ne_bytes());
    assert_eq!(
        f.get_bytes(DEVICE_OBJECT_ID, &period, &[], 3),
        Err(kAudioHardwareBadPropertySizeError)
    );
    let mut settable = 9;
    assert_eq!(
        unsafe { (t.IsPropertySettable)(f.r(), DEVICE_OBJECT_ID, 0, &period, &mut settable) },
        0
    );
    assert_eq!(settable, 0);
    let rate = global(kAudioDevicePropertyNominalSampleRate);
    assert_eq!(
        unsafe { (t.IsPropertySettable)(f.r(), DEVICE_OBJECT_ID, 0, &rate, &mut settable) },
        0
    );
    assert_eq!(settable, 1);

    // A list, whole and truncated.
    let streams = global(kAudioDevicePropertyStreams);
    let ids = |bytes: Vec<u8>| -> Vec<u32> {
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_ne_bytes(*c))
            .collect()
    };
    assert_eq!(
        ids(f.get_bytes(DEVICE_OBJECT_ID, &streams, &[], 8).unwrap()),
        [INPUT_STREAM_OBJECT_ID, OUTPUT_STREAM_OBJECT_ID]
    );
    assert_eq!(
        ids(f.get_bytes(DEVICE_OBJECT_ID, &streams, &[], 7).unwrap()),
        [INPUT_STREAM_OBJECT_ID]
    );
    assert_eq!(f.get_bytes(DEVICE_OBJECT_ID, &streams, &[], 0).unwrap(), []);

    // A string: a real, new CFString the caller releases.
    let name = global(kAudioObjectPropertyName);
    let bytes = f.get_bytes(DEVICE_OBJECT_ID, &name, &[], 8).unwrap();
    let pointer = usize::from_ne_bytes(bytes.try_into().unwrap()) as *mut CFString;
    // SAFETY: a +1 CFString the call handed over.
    let string = unsafe { CFRetained::from_raw(ptr::NonNull::new(pointer).unwrap()) };
    assert_eq!(string.to_string(), DEVICE_NAME);
    drop(string);

    // An unknown property.
    assert_eq!(
        f.get_bytes(
            DEVICE_OBJECT_ID,
            &global(u32::from_be_bytes(*b"zzzz")),
            &[],
            8
        ),
        Err(kAudioHardwareUnknownPropertyError)
    );
}

#[test]
fn the_uid_qualifier_is_borrowed_and_decoded() {
    let f = Fixture::new();
    let t = f.table();
    let translate = global(kAudioPlugInPropertyTranslateUIDToDevice);
    let lookup_uid = |uid: &str| -> Result<u32, Status> {
        let string = CFString::from_str(uid);
        let reference = CFRetained::as_ptr(&string).as_ptr() as usize;
        let bytes = f.get_bytes(PLUGIN_OBJECT_ID, &translate, &reference.to_ne_bytes(), 4)?;
        Ok(u32::from_ne_bytes(bytes.try_into().unwrap()))
    };
    assert_eq!(lookup_uid(DEVICE_UID), Ok(DEVICE_OBJECT_ID));
    assert_eq!(lookup_uid("SomeOtherDevice_UID"), Ok(0));

    // A null reference, and a CF object that is not a string, name no device.
    let lookup_reference = |reference: usize| -> Result<u32, Status> {
        let bytes = f.get_bytes(PLUGIN_OBJECT_ID, &translate, &reference.to_ne_bytes(), 4)?;
        Ok(u32::from_ne_bytes(bytes.try_into().unwrap()))
    };
    assert_eq!(lookup_reference(0), Ok(0));
    let uuid = cf_uuid(FACTORY_UUID_BYTES);
    assert_eq!(
        lookup_reference(CFRetained::as_ptr(&uuid).as_ptr() as usize),
        Ok(0)
    );

    // A badly sized qualifier.
    assert_eq!(
        f.get_bytes(PLUGIN_OBJECT_ID, &translate, &[0u8; 4], 4),
        Err(kAudioHardwareBadPropertySizeError)
    );
    let mut size = 0;
    let short = [0u8; 4];
    assert_eq!(
        unsafe {
            (t.GetPropertyDataSize)(
                f.r(),
                PLUGIN_OBJECT_ID,
                0,
                &translate,
                4,
                short.as_ptr().cast(),
                &mut size,
            )
        },
        kAudioHardwareBadPropertySizeError
    );
}

#[test]
fn a_list_read_with_no_room_and_no_buffer_is_empty() {
    let f = Fixture::new();
    let mut out_size = 99u32;
    let status = unsafe {
        (f.table().GetPropertyData)(
            f.r(),
            PLUGIN_OBJECT_ID,
            0,
            &global(kAudioObjectPropertyOwnedObjects),
            0,
            ptr::null(),
            0,
            &mut out_size,
            ptr::null_mut(),
        )
    };
    assert_eq!(status, 0);
    assert_eq!(out_size, 0);
}

#[test]
fn a_host_without_its_routines_is_never_called() {
    let f = Fixture::new();
    let host: &'static HostInterface = Box::leak(Box::new(HostInterface {
        PropertiesChanged: None,
        CopyFromStorage: None,
        WriteToStorage: None,
        DeleteFromStorage: None,
        RequestDeviceConfigurationChange: None,
    }));
    let t = f.table();
    let rate = 44_100.0f64.to_ne_bytes();
    unsafe {
        assert_eq!((t.Initialize)(f.r(), ptr::from_ref(host).cast()), 0);
        assert_eq!((t.StartIO)(f.r(), DEVICE_OBJECT_ID, 1), 0);
        // The request is queued; the worker finds no routine to call.
        assert_eq!(
            (t.SetPropertyData)(
                f.r(),
                DEVICE_OBJECT_ID,
                0,
                &global(kAudioDevicePropertyNominalSampleRate),
                0,
                ptr::null(),
                8,
                rate.as_ptr().cast(),
            ),
            0
        );
        assert_eq!((t.StopIO)(f.r(), DEVICE_OBJECT_ID, 1), 0);
    }
    f.driver.core().flush();
    assert_eq!(f.rate(), 48_000.0);
}

#[test]
fn a_null_address_is_refused() {
    let f = Fixture::new();
    let t = f.table();
    let mut size = 0;
    let mut settable = 0;
    let mut out = [0u8; 8];
    let rate = 48_000.0f64.to_ne_bytes();
    unsafe {
        assert_eq!((t.HasProperty)(f.r(), DEVICE_OBJECT_ID, 0, ptr::null()), 0);
        assert_eq!(
            (t.IsPropertySettable)(f.r(), DEVICE_OBJECT_ID, 0, ptr::null(), &mut settable),
            kAudioHardwareIllegalOperationError
        );
        assert_eq!(
            (t.GetPropertyDataSize)(
                f.r(),
                DEVICE_OBJECT_ID,
                0,
                ptr::null(),
                0,
                ptr::null(),
                &mut size
            ),
            kAudioHardwareIllegalOperationError
        );
        assert_eq!(
            (t.GetPropertyData)(
                f.r(),
                DEVICE_OBJECT_ID,
                0,
                ptr::null(),
                0,
                ptr::null(),
                8,
                &mut size,
                out.as_mut_ptr().cast()
            ),
            kAudioHardwareIllegalOperationError
        );
        assert_eq!(
            (t.SetPropertyData)(
                f.r(),
                DEVICE_OBJECT_ID,
                0,
                ptr::null(),
                0,
                ptr::null(),
                8,
                rate.as_ptr().cast()
            ),
            kAudioHardwareIllegalOperationError
        );
        // A null out-pointer that is needed.
        let address = global(kAudioDevicePropertyNominalSampleRate);
        assert_eq!(
            (t.GetPropertyDataSize)(
                f.r(),
                DEVICE_OBJECT_ID,
                0,
                &address,
                0,
                ptr::null(),
                ptr::null_mut()
            ),
            kAudioHardwareIllegalOperationError
        );
        assert_eq!(
            (t.GetPropertyData)(
                f.r(),
                DEVICE_OBJECT_ID,
                0,
                &address,
                0,
                ptr::null(),
                8,
                &mut size,
                ptr::null_mut()
            ),
            kAudioHardwareIllegalOperationError
        );
        assert_eq!(
            (t.SetPropertyData)(
                f.r(),
                DEVICE_OBJECT_ID,
                0,
                &address,
                0,
                ptr::null(),
                8,
                ptr::null()
            ),
            kAudioHardwareIllegalOperationError
        );
    }
}

#[test]
fn setting_the_rate_goes_through_the_host_and_perform() {
    let (f, host) = Fixture::initialized();
    let t = f.table();
    let address = global(kAudioDevicePropertyNominalSampleRate);
    let rate = 44_100.0f64.to_ne_bytes();
    let status = unsafe {
        (t.SetPropertyData)(
            f.r(),
            DEVICE_OBJECT_ID,
            0,
            &address,
            0,
            ptr::null(),
            8,
            rate.as_ptr().cast(),
        )
    };
    assert_eq!(status, 0);
    f.driver.core().flush();
    assert_eq!(host.calls(), [HostCall::Request(DEVICE_OBJECT_ID, 44_100)]);
    assert_eq!(f.rate(), 48_000.0, "nothing applied before Perform");

    let status = unsafe {
        (t.PerformDeviceConfigurationChange)(f.r(), DEVICE_OBJECT_ID, 44_100, ptr::null_mut())
    };
    assert_eq!(status, 0);
    assert_eq!(f.rate(), 44_100.0);

    // Abort applies nothing; a wrong device is refused.
    unsafe {
        assert_eq!(
            (t.AbortDeviceConfigurationChange)(f.r(), DEVICE_OBJECT_ID, 48_000, ptr::null_mut()),
            0
        );
        assert_eq!(
            (t.PerformDeviceConfigurationChange)(f.r(), 9, 48_000, ptr::null_mut()),
            kAudioHardwareBadDeviceError
        );
    }
    assert_eq!(f.rate(), 44_100.0);
}

// ---------------------------------------------------------------------------
// IO

#[test]
fn start_io_notifies_the_host_on_the_first_start_and_last_stop() {
    let (f, host) = Fixture::initialized();
    let t = f.table();
    let running = HostCall::Changed(
        DEVICE_OBJECT_ID,
        vec![global(kAudioDevicePropertyDeviceIsRunning)],
    );
    unsafe {
        assert_eq!((t.StartIO)(f.r(), DEVICE_OBJECT_ID, 1), 0);
        assert_eq!((t.StartIO)(f.r(), DEVICE_OBJECT_ID, 2), 0);
        assert_eq!((t.StopIO)(f.r(), DEVICE_OBJECT_ID, 2), 0);
    }
    f.driver.core().flush();
    assert_eq!(host.calls(), std::slice::from_ref(&running));
    unsafe {
        assert_eq!((t.StopIO)(f.r(), DEVICE_OBJECT_ID, 1), 0);
        assert_eq!(
            (t.StopIO)(f.r(), DEVICE_OBJECT_ID, 1),
            kAudioHardwareIllegalOperationError
        );
        assert_eq!(
            (t.StartIO)(f.r(), INPUT_STREAM_OBJECT_ID, 1),
            kAudioHardwareBadDeviceError
        );
    }
    f.driver.core().flush();
    assert_eq!(host.calls(), [running.clone(), running]);
}

#[test]
fn write_mix_and_read_input_round_trip_through_do_io() {
    let (f, _host) = Fixture::initialized();
    assert_eq!(
        unsafe { (f.table().StartIO)(f.r(), DEVICE_OBJECT_ID, 1) },
        0
    );
    let mut mix: Vec<f32> = (0..1024).map(|i| i as f32 / 1024.0).collect();
    let written = mix.clone();
    assert_eq!(
        f.do_io(
            OUTPUT_STREAM_OBJECT_ID,
            AudioServerPlugInIOOperation::WriteMix,
            100.0,
            &mut mix
        ),
        0
    );
    let mut input = vec![7.0f32; 1024];
    assert_eq!(
        f.do_io(
            INPUT_STREAM_OBJECT_ID,
            AudioServerPlugInIOOperation::ReadInput,
            100.0,
            &mut input
        ),
        0
    );
    assert_eq!(input, written);

    // A read past the written range is silent there.
    let mut later = vec![7.0f32; 1024];
    assert_eq!(
        f.do_io(
            INPUT_STREAM_OBJECT_ID,
            AudioServerPlugInIOOperation::ReadInput,
            356.0,
            &mut later
        ),
        0
    );
    assert_eq!(later[..512], written[512..]);
    assert!(later[512..].iter().all(|&s| s == 0.0));

    // A write longer than the ring is clamped to it: its first
    // `MAX_IO_FRAMES` frames are kept.
    let max = MAX_IO_FRAMES;
    let mut long_mix: Vec<f32> = (0..2 * (max + 16)).map(|i| i as f32).collect();
    let long_written = long_mix.clone();
    assert_eq!(
        f.do_io(
            OUTPUT_STREAM_OBJECT_ID,
            AudioServerPlugInIOOperation::WriteMix,
            1_000_000.0,
            &mut long_mix
        ),
        0
    );
    // A read of exactly `MAX_IO_FRAMES` is answered with the written frames.
    let mut full_input = vec![7.0f32; 2 * max];
    assert_eq!(
        f.do_io(
            INPUT_STREAM_OBJECT_ID,
            AudioServerPlugInIOOperation::ReadInput,
            1_000_000.0,
            &mut full_input
        ),
        0
    );
    assert_eq!(full_input[..], long_written[..2 * max]);
    // One frame more is refused, and the buffer is left as it was.
    let mut long_input = vec![7.0f32; 2 * (max + 1)];
    assert_eq!(
        f.do_io(
            INPUT_STREAM_OBJECT_ID,
            AudioServerPlugInIOOperation::ReadInput,
            1_000_000.0,
            &mut long_input
        ),
        kAudioHardwareIllegalOperationError
    );
    assert!(long_input.iter().all(|&s| s == 7.0));

    // An unaligned buffer is refused.
    let mut floats = [0.0f32; 9];
    let unaligned = unsafe { floats.as_mut_ptr().cast::<u8>().add(1) };
    let read_cycle = cycle_for(AudioServerPlugInIOOperation::ReadInput, 0.0);
    assert_eq!(
        unsafe {
            (f.table().DoIOOperation)(
                f.r(),
                DEVICE_OBJECT_ID,
                INPUT_STREAM_OBJECT_ID,
                0,
                AudioServerPlugInIOOperation::ReadInput.0,
                2,
                &read_cycle,
                unaligned.cast(),
                ptr::null_mut(),
            )
        },
        kAudioHardwareIllegalOperationError
    );
    assert!(floats.iter().all(|&s| s == 0.0));

    // Errors: a wrong device, a wrong stream, a null buffer or cycle.
    let t = f.table();
    let cycle = cycle_for(AudioServerPlugInIOOperation::ReadInput, 0.0);
    let mut buffer = [0.0f32; 8];
    unsafe {
        let call = |device, stream, op: AudioServerPlugInIOOperation, cycle, buffer| {
            (t.DoIOOperation)(
                f.r(),
                device,
                stream,
                0,
                op.0,
                4,
                cycle,
                buffer,
                ptr::null_mut(),
            )
        };
        let b: *mut c_void = buffer.as_mut_ptr().cast();
        assert_eq!(
            call(
                OUTPUT_STREAM_OBJECT_ID,
                OUTPUT_STREAM_OBJECT_ID,
                AudioServerPlugInIOOperation::WriteMix,
                &cycle,
                b
            ),
            kAudioHardwareBadDeviceError
        );
        assert_eq!(
            call(
                DEVICE_OBJECT_ID,
                INPUT_STREAM_OBJECT_ID,
                AudioServerPlugInIOOperation::WriteMix,
                &cycle,
                b
            ),
            kAudioHardwareBadStreamError
        );
        assert_eq!(
            call(
                DEVICE_OBJECT_ID,
                OUTPUT_STREAM_OBJECT_ID,
                AudioServerPlugInIOOperation::ReadInput,
                &cycle,
                b
            ),
            kAudioHardwareBadStreamError
        );
        assert_eq!(
            call(
                DEVICE_OBJECT_ID,
                INPUT_STREAM_OBJECT_ID,
                AudioServerPlugInIOOperation::ReadInput,
                &cycle,
                ptr::null_mut()
            ),
            kAudioHardwareIllegalOperationError
        );
        assert_eq!(
            call(
                DEVICE_OBJECT_ID,
                OUTPUT_STREAM_OBJECT_ID,
                AudioServerPlugInIOOperation::WriteMix,
                ptr::null(),
                b
            ),
            kAudioHardwareIllegalOperationError
        );
        // Other operations do nothing.
        assert_eq!(
            call(
                DEVICE_OBJECT_ID,
                INPUT_STREAM_OBJECT_ID,
                AudioServerPlugInIOOperation::ProcessMix,
                ptr::null(),
                ptr::null_mut()
            ),
            0
        );
    }
}

#[test]
fn get_zero_time_stamp_follows_the_fake_clock() {
    let (f, _host) = Fixture::initialized();
    let t = f.table();
    f.clock.now.store(5_000, Ordering::SeqCst);
    assert_eq!(unsafe { (t.StartIO)(f.r(), DEVICE_OBJECT_ID, 1) }, 0);
    let seed = f.driver.core().timeline().timeline().unwrap().seed;
    let stamp = || {
        let (mut sample, mut host, mut seed) = (-1.0, 0u64, 0u64);
        let status = unsafe {
            (t.GetZeroTimeStamp)(
                f.r(),
                DEVICE_OBJECT_ID,
                1,
                &mut sample,
                &mut host,
                &mut seed,
            )
        };
        (status, sample, host, seed)
    };
    assert_eq!(stamp(), (0, 0.0, 5_000, seed));

    // At 48 kHz on a 1:1 timebase a period is 16384e9 / 48000 ns.
    let period = 16_384_000_000_000u64 / 48_000;
    f.clock.now.store(5_000 + period + 10, Ordering::SeqCst);
    assert_eq!(stamp(), (0, 16_384.0, 5_000 + period, seed));

    unsafe {
        let (mut sample, mut host, mut out_seed) = (0.0, 0, 0);
        assert_eq!(
            (t.GetZeroTimeStamp)(f.r(), 9, 1, &mut sample, &mut host, &mut out_seed),
            kAudioHardwareBadDeviceError
        );
        assert_eq!(
            (t.GetZeroTimeStamp)(
                f.r(),
                DEVICE_OBJECT_ID,
                1,
                ptr::null_mut(),
                &mut host,
                &mut out_seed
            ),
            kAudioHardwareIllegalOperationError
        );
    }
}

#[test]
fn will_do_answers_every_operation() {
    let f = Fixture::new();
    let t = f.table();
    let operations = [
        (AudioServerPlugInIOOperation::Thread, false),
        (AudioServerPlugInIOOperation::Cycle, false),
        (AudioServerPlugInIOOperation::ReadInput, true),
        (AudioServerPlugInIOOperation::ConvertInput, false),
        (AudioServerPlugInIOOperation::ProcessInput, false),
        (AudioServerPlugInIOOperation::ProcessOutput, false),
        (AudioServerPlugInIOOperation::MixOutput, false),
        (AudioServerPlugInIOOperation::ProcessMix, false),
        (AudioServerPlugInIOOperation::ConvertMix, false),
        (AudioServerPlugInIOOperation::WriteMix, true),
    ];
    for (operation, expected) in operations {
        let (mut will_do, mut in_place) = (9u8, 9u8);
        let status = unsafe {
            (t.WillDoIOOperation)(
                f.r(),
                DEVICE_OBJECT_ID,
                0,
                operation.0,
                &mut will_do,
                &mut in_place,
            )
        };
        assert_eq!(status, 0, "{operation:?}");
        assert_eq!(
            (will_do, in_place),
            (u8::from(expected), 1),
            "{operation:?}"
        );
    }
    let mut in_place = 0;
    unsafe {
        assert_eq!(
            (t.WillDoIOOperation)(
                f.r(),
                DEVICE_OBJECT_ID,
                0,
                0,
                ptr::null_mut(),
                &mut in_place
            ),
            kAudioHardwareIllegalOperationError
        );
        assert_eq!(
            (t.WillDoIOOperation)(f.r(), 9, 0, 0, &mut in_place, &mut in_place.clone()),
            kAudioHardwareBadDeviceError
        );
        assert_eq!(
            (t.BeginIOOperation)(f.r(), DEVICE_OBJECT_ID, 0, 0, 512, ptr::null()),
            0
        );
        assert_eq!(
            (t.EndIOOperation)(f.r(), DEVICE_OBJECT_ID, 0, 0, 512, ptr::null()),
            0
        );
        assert_eq!(
            (t.BeginIOOperation)(f.r(), 9, 0, 0, 512, ptr::null()),
            kAudioHardwareBadDeviceError
        );
        assert_eq!(
            (t.EndIOOperation)(ptr::null_mut(), DEVICE_OBJECT_ID, 0, 0, 512, ptr::null()),
            kAudioHardwareBadObjectError
        );
    }
}

// ---------------------------------------------------------------------------
// Panics

#[test]
fn a_panic_in_any_entry_point_returns_its_failure_value() {
    quiet_forced_faults();
    let (f, host) = Fixture::initialized();
    let t = f.table();
    unsafe {
        assert_eq!((t.AddRef)(f.unknown()), 1);
    }
    f.driver.fault.store(true, Ordering::SeqCst);
    let failed = kAudioHardwareUnspecifiedError;
    let rate = global(kAudioDevicePropertyNominalSampleRate);
    let value = 44_100.0f64.to_ne_bytes();
    let mut out = [0u8; 8];
    let (mut size, mut flag, mut device) = (0u32, 0u8, 0u32);
    unsafe {
        let mut interface: *mut c_void = f.unknown();
        assert_eq!(
            (t.QueryInterface)(f.unknown(), uuid_from_bytes(IUNKNOWN_UUID), &mut interface),
            E_UNEXPECTED,
            "a COM code, not an OSStatus"
        );
        assert!(interface.is_null(), "a pre-filled out is cleared");
        assert_eq!((t.AddRef)(f.unknown()), 1, "the unchanged count");
        assert_eq!((t.Release)(f.unknown()), 1, "the unchanged count");
        assert_eq!((t.Initialize)(f.r(), host.host_ref()), failed);
        assert_eq!(
            (t.CreateDevice)(f.r(), ptr::null(), ptr::null(), &mut device),
            failed
        );
        assert_eq!((t.DestroyDevice)(f.r(), DEVICE_OBJECT_ID), failed);
        assert_eq!(
            (t.AddDeviceClient)(f.r(), DEVICE_OBJECT_ID, ptr::null()),
            failed
        );
        assert_eq!(
            (t.RemoveDeviceClient)(f.r(), DEVICE_OBJECT_ID, ptr::null()),
            failed
        );
        assert_eq!(
            (t.PerformDeviceConfigurationChange)(f.r(), DEVICE_OBJECT_ID, 44_100, ptr::null_mut()),
            failed
        );
        assert_eq!(
            (t.AbortDeviceConfigurationChange)(f.r(), DEVICE_OBJECT_ID, 44_100, ptr::null_mut()),
            failed
        );
        assert_eq!((t.HasProperty)(f.r(), DEVICE_OBJECT_ID, 0, &rate), 0);
        assert_eq!(
            (t.IsPropertySettable)(f.r(), DEVICE_OBJECT_ID, 0, &rate, &mut flag),
            failed
        );
        assert_eq!(
            (t.GetPropertyDataSize)(f.r(), DEVICE_OBJECT_ID, 0, &rate, 0, ptr::null(), &mut size),
            failed
        );
        assert_eq!(
            (t.GetPropertyData)(
                f.r(),
                DEVICE_OBJECT_ID,
                0,
                &rate,
                0,
                ptr::null(),
                8,
                &mut size,
                out.as_mut_ptr().cast()
            ),
            failed
        );
        assert_eq!(
            (t.SetPropertyData)(
                f.r(),
                DEVICE_OBJECT_ID,
                0,
                &rate,
                0,
                ptr::null(),
                8,
                value.as_ptr().cast()
            ),
            failed
        );
        assert_eq!((t.StartIO)(f.r(), DEVICE_OBJECT_ID, 1), failed);
        assert_eq!((t.StopIO)(f.r(), DEVICE_OBJECT_ID, 1), failed);
    }
    f.driver.fault.store(false, Ordering::SeqCst);
    assert_eq!(f.driver.ref_count(), 1);
    assert!(!f.driver.core().is_running());
    assert_eq!(f.rate(), 48_000.0);

    // The factory gives null.
    let cell = leaked_cell();
    let registrar = FakeRegistrar {
        panics: true,
        ..FakeRegistrar::default()
    };
    let right = cf_uuid(PLUGIN_TYPE_UUID);
    let instance = unsafe {
        factory(
            cell,
            test_driver,
            &registrar,
            CFRetained::as_ptr(&right).as_ptr(),
        )
    };
    assert!(instance.is_null());
}

#[test]
fn unwinding_is_enabled() {
    const { assert!(cfg!(panic = "unwind")) };
}
