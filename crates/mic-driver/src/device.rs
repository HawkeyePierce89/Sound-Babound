//! The device's state: IO start and stop, the nominal rate and its change, and
//! the worker thread that makes every call into the HAL's host.
//!
//! # State and locking
//!
//! [`DeviceCore`] owns the loopback [`Ring`], the [`TimelineCell`], the host
//! clock and a `Mutex<State>` with the start count, the rate and whether the
//! device is initialized. Realtime code (WriteMix, ReadInput, the timestamp)
//! touches only the ring and the timeline cell, never the mutex. The mutex is
//! never held across a host call: every host call goes through the
//! [`Worker`], a thread that owns the [`Host`] and runs the queued
//! [`HostCall`]s in order with no lock held. So a host that calls back into
//! the driver synchronously (Perform from inside a configuration change
//! request, a property read from inside a notification) cannot deadlock. A
//! poisoned mutex is recovered with `PoisonError::into_inner`: every update
//! of the state leaves it consistent.
//!
//! # Start and stop
//!
//! The first start (0 → 1) publishes a new timeline (anchor = now, the next
//! seed, the ratio of the current rate) and invalidates the ring, under the
//! lock, then queues the `goin` (DeviceIsRunning) notification. The last stop
//! (1 → 0) queues the same notification. Other starts and stops only change
//! the count; a stop at 0 is refused and changes nothing.
//!
//! # The rate change
//!
//! [`DeviceCore::request_rate`] only queues the host's
//! `RequestDeviceConfigurationChange` with the rate as the action, and never
//! waits for the worker or the host. No shared pending rate exists: the
//! action carries the rate, and [`DeviceCore::perform_change`] validates it
//! again and applies exactly that rate with a new timeline, whether running or
//! not, then invalidates the ring. Both stream formats derive from the one
//! rate ([`stream_format`]), so they are always in sync.
//! [`DeviceCore::abort_change`] applies nothing.

use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};

use objc2_core_audio::{
    AudioObjectID, AudioObjectPropertyAddress, kAudioDevicePropertyDeviceIsRunning,
    kAudioHardwareIllegalOperationError, kAudioHardwareNoError, kAudioHardwareUnspecifiedError,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal,
};
use objc2_core_audio_types::{
    AudioStreamBasicDescription, kAudioFormatFlagIsFloat, kAudioFormatFlagIsPacked,
    kAudioFormatFlagsNativeEndian, kAudioFormatLinearPCM,
};

use crate::Status;
use crate::clock::{HostClock, PeriodRatio, TimelineCell};
use crate::ids::{DEVICE_OBJECT_ID, RING_FRAMES};
use crate::properties::Snapshot;
use crate::ring::Ring;

/// The nominal sample rates the device supports.
pub const SUPPORTED_RATES: [f64; 2] = [44_100.0, 48_000.0];

/// The rate the device starts with.
pub const DEFAULT_RATE: f64 = 48_000.0;

/// The channels of both streams.
pub const CHANNELS: u32 = 2;

/// Whether `rate` is one of [`SUPPORTED_RATES`], exactly.
pub fn is_supported_rate(rate: f64) -> bool {
    SUPPORTED_RATES.contains(&rate)
}

/// The format of both streams at `rate`: 2 channels of packed, native-endian,
/// interleaved `f32`.
pub fn stream_format(rate: f64) -> AudioStreamBasicDescription {
    let bytes_per_frame = CHANNELS * 4;
    AudioStreamBasicDescription {
        mSampleRate: rate,
        mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: kAudioFormatFlagIsFloat
            | kAudioFormatFlagIsPacked
            | kAudioFormatFlagsNativeEndian,
        mBytesPerPacket: bytes_per_frame,
        mFramesPerPacket: 1,
        mBytesPerFrame: bytes_per_frame,
        mChannelsPerFrame: CHANNELS,
        mBitsPerChannel: 32,
        mReserved: 0,
    }
}

/// The global, main-element address of `selector`.
fn global_address(selector: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// The calls the driver makes into the HAL's host. Production implements it
/// over the `AudioServerPlugInHostInterface` given at `Initialize`; tests
/// record the calls.
pub trait Host: Send {
    /// `PropertiesChanged`: the properties at `addresses` of `object` changed.
    fn properties_changed(
        &self,
        object: AudioObjectID,
        addresses: &[AudioObjectPropertyAddress],
    ) -> Status;

    /// `RequestDeviceConfigurationChange`: asks the host to call Perform (or
    /// Abort) with `action` for `device`.
    fn request_config_change(&self, device: AudioObjectID, action: u64) -> Status;
}

/// One queued call into the host.
#[derive(Debug)]
pub enum HostCall {
    /// [`Host::properties_changed`].
    PropertiesChanged {
        object: AudioObjectID,
        addresses: Vec<AudioObjectPropertyAddress>,
    },
    /// [`Host::request_config_change`].
    RequestConfigChange { device: AudioObjectID, action: u64 },
    /// Answers once every earlier call has run.
    #[cfg(test)]
    Flush(Sender<()>),
}

impl HostCall {
    fn run(self, host: &dyn Host) {
        // The worker has nobody to report a host's failure to: the HAL logs
        // its own errors, and a failed request leaves the state unchanged.
        match self {
            HostCall::PropertiesChanged { object, addresses } => {
                let _ = host.properties_changed(object, &addresses);
            }
            HostCall::RequestConfigChange { device, action } => {
                let _ = host.request_config_change(device, action);
            }
            #[cfg(test)]
            HostCall::Flush(done) => {
                let _ = done.send(());
            }
        }
    }
}

/// The worker's queue no longer accepts calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueClosed;

/// The thread that owns the [`Host`] and runs [`HostCall`]s in order, with no
/// lock held.
pub struct Worker {
    sender: Sender<HostCall>,
    // Production's worker lives as long as the process; only tests join it.
    #[cfg_attr(not(test), allow(dead_code))]
    thread: JoinHandle<()>,
}

impl Worker {
    /// Starts the worker thread over `host`.
    pub fn spawn(host: Box<dyn Host>) -> io::Result<Worker> {
        let (sender, receiver) = mpsc::channel::<HostCall>();
        let thread = thread::Builder::new()
            .name("sound-babound-mic-host".into())
            .spawn(move || {
                for call in receiver {
                    // A panicking host call must not end the worker, or every
                    // later call would fail to queue.
                    let _ = catch_unwind(AssertUnwindSafe(|| call.run(&*host)));
                }
            })?;
        Ok(Worker { sender, thread })
    }

    /// Queues `call`, or reports that the worker is gone.
    pub fn send(&self, call: HostCall) -> Result<(), QueueClosed> {
        self.sender.send(call).map_err(|_| QueueClosed)
    }

    /// Closes the queue and waits for the thread to run every queued call.
    #[cfg(test)]
    pub(crate) fn shutdown(self) {
        drop(self.sender);
        let _ = self.thread.join();
    }

    /// A worker whose queue is already closed.
    #[cfg(test)]
    pub(crate) fn closed() -> Worker {
        let (sender, receiver) = mpsc::channel::<HostCall>();
        drop(receiver);
        let thread = thread::spawn(|| {});
        Worker { sender, thread }
    }
}

/// The non-realtime state, under [`DeviceCore`]'s mutex.
#[derive(Debug)]
struct State {
    /// How many clients started IO.
    start_count: u64,
    /// The nominal rate, always one of [`SUPPORTED_RATES`].
    rate: f64,
    /// Set once by [`DeviceCore::initialize`].
    initialized: bool,
    /// The host clock's timebase, read at `initialize`.
    timebase: (u32, u32),
}

/// The device: its ring, its timeline, its clock and its state. See the
/// module docs.
pub struct DeviceCore {
    ring: Ring,
    timeline: TimelineCell,
    clock: &'static dyn HostClock,
    state: Mutex<State>,
    worker: OnceLock<Worker>,
}

impl DeviceCore {
    /// A device at [`DEFAULT_RATE`], stopped, not yet initialized, over a
    /// [`RING_FRAMES`] ring.
    pub fn new(clock: &'static dyn HostClock) -> Option<DeviceCore> {
        Some(DeviceCore {
            ring: Ring::new(RING_FRAMES)?,
            timeline: TimelineCell::new(),
            clock,
            state: Mutex::new(State {
                start_count: 0,
                rate: DEFAULT_RATE,
                initialized: false,
                timebase: (0, 0),
            }),
            worker: OnceLock::new(),
        })
    }

    /// The loopback ring.
    pub fn ring(&self) -> &Ring {
        &self.ring
    }

    /// The published timeline.
    pub fn timeline(&self) -> &TimelineCell {
        &self.timeline
    }

    /// The host clock.
    pub fn clock(&self) -> &'static dyn HostClock {
        self.clock
    }

    /// The current nominal rate.
    pub fn rate(&self) -> f64 {
        self.lock().rate
    }

    /// Whether any client has IO running.
    #[cfg(test)]
    pub fn is_running(&self) -> bool {
        self.lock().start_count > 0
    }

    /// The rate and the running state, read together under the lock, for the
    /// property table.
    pub fn snapshot(&self) -> Snapshot {
        let state = self.lock();
        Snapshot {
            rate: state.rate,
            running: state.start_count > 0,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `Initialize`: reads the clock's timebase, starts the worker over
    /// `host` and publishes the first timeline. A second call, or a timebase
    /// whose ratio does not fit for a supported rate, is refused.
    pub fn initialize(&self, host: Box<dyn Host>) -> Status {
        self.initialize_with(|| Worker::spawn(host))
    }

    fn initialize_with(&self, worker: impl FnOnce() -> io::Result<Worker>) -> Status {
        let mut state = self.lock();
        if state.initialized {
            return kAudioHardwareIllegalOperationError;
        }
        let timebase = self.clock.timebase();
        if SUPPORTED_RATES
            .iter()
            .any(|&rate| PeriodRatio::new(timebase, rate).is_none())
        {
            return kAudioHardwareUnspecifiedError;
        }
        let Some(ratio) = PeriodRatio::new(timebase, state.rate) else {
            return kAudioHardwareUnspecifiedError;
        };
        let Ok(worker) = worker() else {
            return kAudioHardwareUnspecifiedError;
        };
        if self.worker.set(worker).is_err() {
            return kAudioHardwareIllegalOperationError;
        }
        state.timebase = timebase;
        self.timeline.publish(self.clock.now(), ratio);
        state.initialized = true;
        kAudioHardwareNoError
    }

    /// Initializes over an already built worker.
    #[cfg(test)]
    pub(crate) fn initialize_with_worker(&self, worker: Worker) -> Status {
        self.initialize_with(|| Ok(worker))
    }

    /// Queues `call` on the worker.
    fn queue(&self, call: HostCall) -> Result<(), QueueClosed> {
        self.worker.get().ok_or(QueueClosed)?.send(call)
    }

    /// Queues the `goin` notification.
    fn notify_running(&self) {
        // The start or stop itself succeeded; a notification that cannot be
        // queued only means the host is gone.
        let _ = self.queue(HostCall::PropertiesChanged {
            object: DEVICE_OBJECT_ID,
            addresses: vec![global_address(kAudioDevicePropertyDeviceIsRunning)],
        });
    }

    /// `StartIO`. See the module docs.
    pub fn start_io(&self) -> Status {
        let first = {
            let mut state = self.lock();
            if !state.initialized {
                return kAudioHardwareIllegalOperationError;
            }
            let Some(count) = state.start_count.checked_add(1) else {
                return kAudioHardwareIllegalOperationError;
            };
            if state.start_count == 0 {
                let Some(ratio) = PeriodRatio::new(state.timebase, state.rate) else {
                    return kAudioHardwareUnspecifiedError;
                };
                self.timeline.publish(self.clock.now(), ratio);
                self.ring.invalidate();
            }
            state.start_count = count;
            count == 1
        };
        if first {
            self.notify_running();
        }
        kAudioHardwareNoError
    }

    /// `StopIO`. See the module docs.
    pub fn stop_io(&self) -> Status {
        let last = {
            let mut state = self.lock();
            let Some(count) = state.start_count.checked_sub(1) else {
                return kAudioHardwareIllegalOperationError;
            };
            state.start_count = count;
            count == 0
        };
        if last {
            self.notify_running();
        }
        kAudioHardwareNoError
    }

    /// A client sets the nominal rate: an unsupported rate is refused, the
    /// current one does nothing, any other is requested from the host with
    /// the rate as the action. Never waits for the worker or the host.
    pub fn request_rate(&self, rate: f64) -> Status {
        if !is_supported_rate(rate) {
            return kAudioHardwareIllegalOperationError;
        }
        if self.rate() == rate {
            return kAudioHardwareNoError;
        }
        // A supported rate is a whole number, so the cast is exact.
        let call = HostCall::RequestConfigChange {
            device: DEVICE_OBJECT_ID,
            action: rate as u64,
        };
        match self.queue(call) {
            Ok(()) => kAudioHardwareNoError,
            Err(QueueClosed) => kAudioHardwareUnspecifiedError,
        }
    }

    /// `PerformDeviceConfigurationChange`: applies the rate `action` carries,
    /// with a new timeline, and invalidates the ring.
    pub fn perform_change(&self, action: u64) -> Status {
        let rate = action as f64;
        if !is_supported_rate(rate) {
            return kAudioHardwareIllegalOperationError;
        }
        let mut state = self.lock();
        if !state.initialized {
            return kAudioHardwareIllegalOperationError;
        }
        let Some(ratio) = PeriodRatio::new(state.timebase, rate) else {
            return kAudioHardwareUnspecifiedError;
        };
        state.rate = rate;
        self.timeline.publish(self.clock.now(), ratio);
        drop(state);
        self.ring.invalidate();
        kAudioHardwareNoError
    }

    /// `AbortDeviceConfigurationChange`: applies nothing.
    pub fn abort_change(&self, _action: u64) -> Status {
        kAudioHardwareNoError
    }

    /// Waits until the worker has run every call queued so far. Panics if
    /// the worker is gone or does not answer within 10 s, so a test that
    /// checks the calls made never passes on a dead worker.
    #[cfg(test)]
    pub(crate) fn flush(&self) {
        let (done, wait) = mpsc::channel();
        assert!(
            self.queue(HostCall::Flush(done)).is_ok(),
            "the worker's queue is closed"
        );
        assert!(
            wait.recv_timeout(std::time::Duration::from_secs(10))
                .is_ok(),
            "the worker did not run the queued calls"
        );
    }

    /// Closes the worker's queue and joins it.
    #[cfg(test)]
    pub(crate) fn shutdown_worker(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::Timeline;
    use crate::ids::{INPUT_STREAM_OBJECT_ID, OUTPUT_STREAM_OBJECT_ID};
    use objc2_core_audio::kAudioHardwareBadDeviceError;
    use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
    use std::sync::{Arc, Weak};

    const APPLE_SILICON: (u32, u32) = (125, 3);
    const INTEL: (u32, u32) = (1, 1);

    struct FakeClock {
        now: AtomicU64,
        timebase: (u32, u32),
    }

    impl HostClock for FakeClock {
        fn now(&self) -> u64 {
            self.now.load(Ordering::SeqCst)
        }
        fn timebase(&self) -> (u32, u32) {
            self.timebase
        }
    }

    impl FakeClock {
        fn leaked(timebase: (u32, u32), now: u64) -> &'static FakeClock {
            Box::leak(Box::new(FakeClock {
                now: AtomicU64::new(now),
                timebase,
            }))
        }
        fn set(&self, now: u64) {
            self.now.store(now, Ordering::SeqCst);
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    enum Call {
        Changed(AudioObjectID, Vec<AudioObjectPropertyAddress>),
        Request(AudioObjectID, u64),
    }

    #[derive(Default)]
    struct Recorder {
        calls: Mutex<Vec<Call>>,
        /// What `request_config_change` and `properties_changed` return.
        status: AtomicI32,
        /// Set: `request_config_change` performs the action synchronously.
        perform_on: OnceLock<Weak<DeviceCore>>,
    }

    impl Recorder {
        fn calls(&self) -> Vec<Call> {
            self.calls.lock().unwrap().clone()
        }
        fn clear(&self) {
            self.calls.lock().unwrap().clear();
        }
    }

    struct FakeHost(Arc<Recorder>);

    impl Host for FakeHost {
        fn properties_changed(
            &self,
            object: AudioObjectID,
            addresses: &[AudioObjectPropertyAddress],
        ) -> Status {
            self.0
                .calls
                .lock()
                .unwrap()
                .push(Call::Changed(object, addresses.to_vec()));
            self.0.status.load(Ordering::SeqCst)
        }

        fn request_config_change(&self, device: AudioObjectID, action: u64) -> Status {
            self.0
                .calls
                .lock()
                .unwrap()
                .push(Call::Request(device, action));
            if let Some(core) = self.0.perform_on.get().and_then(Weak::upgrade) {
                assert_eq!(core.perform_change(action), 0);
            }
            self.0.status.load(Ordering::SeqCst)
        }
    }

    struct Fixture {
        core: Arc<DeviceCore>,
        clock: &'static FakeClock,
        host: Arc<Recorder>,
    }

    fn fixture_with(timebase: (u32, u32)) -> Fixture {
        let clock = FakeClock::leaked(timebase, 1_000);
        let core = Arc::new(DeviceCore::new(clock).unwrap());
        let host = Arc::new(Recorder::default());
        assert_eq!(core.initialize(Box::new(FakeHost(host.clone()))), 0);
        Fixture { core, clock, host }
    }

    fn fixture() -> Fixture {
        fixture_with(APPLE_SILICON)
    }

    fn goin() -> Call {
        Call::Changed(
            DEVICE_OBJECT_ID,
            vec![AudioObjectPropertyAddress {
                mSelector: kAudioDevicePropertyDeviceIsRunning,
                mScope: kAudioObjectPropertyScopeGlobal,
                mElement: kAudioObjectPropertyElementMain,
            }],
        )
    }

    fn timeline(core: &DeviceCore) -> Timeline {
        core.timeline().timeline().unwrap()
    }

    /// A stereo block whose frame `i` is `(base + i, -(base + i) - 1)`.
    fn block(base: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| {
                let t = base + i as f32;
                [t, -t - 1.0]
            })
            .collect()
    }

    fn read(core: &DeviceCore, t: f64, frames: usize) -> Vec<f32> {
        let mut out = vec![f32::NAN; frames * 2];
        core.ring().read(t, &mut out);
        out
    }

    #[test]
    fn the_core_is_shareable() {
        fn shareable<T: Send + Sync>() {}
        shareable::<DeviceCore>();
        shareable::<Worker>();
    }

    #[test]
    fn a_new_device_is_stopped_at_the_default_rate_without_a_timeline() {
        let clock = FakeClock::leaked(APPLE_SILICON, 5);
        let core = DeviceCore::new(clock).unwrap();
        assert_eq!(core.rate(), DEFAULT_RATE);
        assert!(!core.is_running());
        assert!(core.timeline().timeline().is_none());
        assert_eq!(core.ring().capacity(), RING_FRAMES);
        // Nothing works before Initialize.
        assert_eq!(core.start_io(), kAudioHardwareIllegalOperationError);
        assert_eq!(
            core.perform_change(44_100),
            kAudioHardwareIllegalOperationError
        );
        assert_eq!(core.request_rate(44_100.0), kAudioHardwareUnspecifiedError);
        assert_eq!(core.rate(), DEFAULT_RATE);
    }

    #[test]
    fn initialize_publishes_the_first_timeline_and_a_second_is_refused() {
        let f = fixture();
        let first = timeline(&f.core);
        assert_eq!(first.anchor, 1_000);
        assert_eq!(
            first.ratio,
            PeriodRatio::new(APPLE_SILICON, DEFAULT_RATE).unwrap()
        );
        let other = Arc::new(Recorder::default());
        assert_eq!(
            f.core.initialize(Box::new(FakeHost(other))),
            kAudioHardwareIllegalOperationError
        );
        assert_eq!(timeline(&f.core), first);
    }

    #[test]
    fn initialize_refuses_a_timebase_without_a_ratio() {
        for timebase in [(0, 1), (1, 0), (0, 0)] {
            let clock = FakeClock::leaked(timebase, 0);
            let core = DeviceCore::new(clock).unwrap();
            let host = Arc::new(Recorder::default());
            assert_eq!(
                core.initialize(Box::new(FakeHost(host))),
                kAudioHardwareUnspecifiedError
            );
            assert!(core.timeline().timeline().is_none());
            assert_eq!(core.start_io(), kAudioHardwareIllegalOperationError);
        }
    }

    #[test]
    fn initialize_reports_a_worker_that_cannot_start() {
        let clock = FakeClock::leaked(INTEL, 0);
        let core = DeviceCore::new(clock).unwrap();
        assert_eq!(
            core.initialize_with(|| Err(io::Error::other("no thread"))),
            kAudioHardwareUnspecifiedError
        );
        // Not initialized, so a later Initialize may still succeed.
        let host = Arc::new(Recorder::default());
        assert_eq!(core.initialize(Box::new(FakeHost(host))), 0);
    }

    #[test]
    fn several_clients_anchor_only_on_the_first_start() {
        let f = fixture();
        let initial = timeline(&f.core);

        f.clock.set(50_000);
        assert_eq!(f.core.start_io(), 0);
        let started = timeline(&f.core);
        assert_eq!(started.anchor, 50_000);
        assert_eq!(started.seed, initial.seed + 1);
        assert!(f.core.is_running());

        f.clock.set(90_000);
        assert_eq!(f.core.start_io(), 0);
        assert_eq!(f.core.start_io(), 0);
        assert_eq!(timeline(&f.core), started);

        assert_eq!(f.core.stop_io(), 0);
        assert_eq!(f.core.stop_io(), 0);
        assert!(f.core.is_running());
        assert_eq!(f.core.stop_io(), 0);
        assert!(!f.core.is_running());
        assert_eq!(timeline(&f.core), started);

        // A new first start anchors again.
        f.clock.set(120_000);
        assert_eq!(f.core.start_io(), 0);
        let restarted = timeline(&f.core);
        assert_eq!(restarted.anchor, 120_000);
        assert_eq!(restarted.seed, started.seed + 1);
        let (sample, host, seed) = f.core.timeline().zero_timestamp(120_000).unwrap();
        assert_eq!((sample, host, seed), (0.0, 120_000, restarted.seed));
    }

    #[test]
    fn the_range_is_reset_only_on_the_first_start() {
        let f = fixture();
        f.core.ring().write(0.0, &block(0.0, 64));
        assert_eq!(read(&f.core, 0.0, 64), block(0.0, 64));

        assert_eq!(f.core.start_io(), 0);
        assert_eq!(read(&f.core, 0.0, 64), vec![0.0; 128]);

        f.core.ring().write(64.0, &block(64.0, 32));
        assert_eq!(f.core.start_io(), 0);
        assert_eq!(read(&f.core, 64.0, 32), block(64.0, 32));
        assert_eq!(f.core.stop_io(), 0);
        assert_eq!(read(&f.core, 64.0, 32), block(64.0, 32));
    }

    #[test]
    fn a_stop_at_zero_is_refused_and_changes_nothing() {
        let f = fixture();
        let before = timeline(&f.core);
        assert_eq!(f.core.stop_io(), kAudioHardwareIllegalOperationError);
        assert!(!f.core.is_running());
        assert_eq!(timeline(&f.core), before);

        assert_eq!(f.core.start_io(), 0);
        assert_eq!(f.core.stop_io(), 0);
        assert_eq!(f.core.stop_io(), kAudioHardwareIllegalOperationError);
        assert!(!f.core.is_running());
        // The underflow left the count at 0: one start runs again.
        assert_eq!(f.core.start_io(), 0);
        assert!(f.core.is_running());
        f.core.flush();
        assert_eq!(f.host.calls(), vec![goin(), goin(), goin()]);
    }

    #[test]
    fn goin_is_notified_exactly_on_zero_to_one_and_back() {
        let f = fixture();
        f.core.flush();
        assert!(f.host.calls().is_empty());

        assert_eq!(f.core.start_io(), 0);
        f.core.flush();
        assert_eq!(f.host.calls(), vec![goin()]);

        assert_eq!(f.core.start_io(), 0);
        assert_eq!(f.core.start_io(), 0);
        assert_eq!(f.core.stop_io(), 0);
        assert_eq!(f.core.stop_io(), 0);
        f.core.flush();
        assert_eq!(f.host.calls(), vec![goin()]);

        assert_eq!(f.core.stop_io(), 0);
        f.core.flush();
        assert_eq!(f.host.calls(), vec![goin(), goin()]);
    }

    #[test]
    fn a_rate_request_is_recorded_and_nothing_is_applied_before_perform() {
        let f = fixture();
        let before = timeline(&f.core);
        assert_eq!(f.core.request_rate(44_100.0), 0);
        f.core.flush();
        assert_eq!(
            f.host.calls(),
            vec![Call::Request(DEVICE_OBJECT_ID, 44_100)]
        );
        assert_eq!(f.core.rate(), 48_000.0);
        assert_eq!(timeline(&f.core), before);
        assert_eq!(
            reported_format(&f.core, INPUT_STREAM_OBJECT_ID).mSampleRate,
            48_000.0
        );
    }

    /// The virtual format of `stream`, as the property table reports it from
    /// the core's snapshot.
    fn reported_format(core: &DeviceCore, stream: AudioObjectID) -> AudioStreamBasicDescription {
        let address = AudioObjectPropertyAddress {
            mSelector: objc2_core_audio::kAudioStreamPropertyVirtualFormat,
            mScope: objc2_core_audio::kAudioObjectPropertyScopeGlobal,
            mElement: objc2_core_audio::kAudioObjectPropertyElementMain,
        };
        let (bytes, _) = crate::properties::get(
            stream,
            &address,
            &crate::properties::Qualifier::none(),
            40,
            core.snapshot(),
            &|_| std::ptr::null(),
        )
        .unwrap();
        crate::properties::decode_asbd(&bytes).unwrap()
    }

    fn assert_agrees(core: &DeviceCore, timebase: (u32, u32), rate: f64, seed: u64) {
        assert_eq!(core.rate(), rate);
        let now = timeline(core);
        assert_eq!(now.ratio, PeriodRatio::new(timebase, rate).unwrap());
        assert_eq!(now.seed, seed);
        for stream in [INPUT_STREAM_OBJECT_ID, OUTPUT_STREAM_OBJECT_ID] {
            assert_eq!(reported_format(core, stream), stream_format(rate));
        }
    }

    #[test]
    fn after_perform_the_rate_the_ratio_the_seed_and_both_formats_agree() {
        for timebase in [APPLE_SILICON, INTEL] {
            let f = fixture_with(timebase);
            assert_eq!(f.core.start_io(), 0);
            let started = timeline(&f.core);
            f.core.ring().write(0.0, &block(0.0, 16));

            assert_eq!(f.core.request_rate(44_100.0), 0);
            f.clock.set(777_777);
            assert_eq!(f.core.perform_change(44_100), 0);
            assert_agrees(&f.core, timebase, 44_100.0, started.seed + 1);
            assert_eq!(timeline(&f.core).anchor, 777_777);
            // The change invalidated the ring and restarted the sample origin.
            assert_eq!(read(&f.core, 0.0, 16), vec![0.0; 32]);
            assert_eq!(f.core.timeline().zero_timestamp(777_777).unwrap().0, 0.0);
            assert!(f.core.is_running());

            // Performing while stopped applies too.
            assert_eq!(f.core.stop_io(), 0);
            assert_eq!(f.core.perform_change(48_000), 0);
            assert_agrees(&f.core, timebase, 48_000.0, started.seed + 2);
        }
    }

    #[test]
    fn the_format_is_two_channels_of_packed_f32() {
        let format = stream_format(44_100.0);
        assert_eq!(format.mSampleRate, 44_100.0);
        assert_eq!(format.mFormatID, kAudioFormatLinearPCM);
        assert_eq!(
            format.mFormatFlags,
            kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked
        );
        assert_eq!(format.mBytesPerPacket, 8);
        assert_eq!(format.mFramesPerPacket, 1);
        assert_eq!(format.mBytesPerFrame, 8);
        assert_eq!(format.mChannelsPerFrame, 2);
        assert_eq!(format.mBitsPerChannel, 32);
        assert_eq!(format.mReserved, 0);
    }

    #[test]
    fn abort_applies_nothing_also_after_a_newer_request() {
        let f = fixture();
        let before = timeline(&f.core);
        assert_eq!(f.core.request_rate(44_100.0), 0);
        assert_eq!(f.core.abort_change(44_100), 0);
        assert_eq!(f.core.rate(), 48_000.0);
        assert_eq!(timeline(&f.core), before);

        // A newer request, then the abort of the older one: still nothing,
        // and the newer one's perform applies its own rate.
        assert_eq!(f.core.request_rate(44_100.0), 0);
        assert_eq!(f.core.abort_change(44_100), 0);
        assert_eq!(f.core.rate(), 48_000.0);
        assert_eq!(f.core.perform_change(44_100), 0);
        assert_eq!(f.core.rate(), 44_100.0);
        assert_eq!(f.core.request_rate(48_000.0), 0);
        assert_eq!(f.core.abort_change(44_100), 0);
        assert_eq!(f.core.rate(), 44_100.0);
        assert_eq!(timeline(&f.core).seed, before.seed + 1);
        f.core.flush();
        assert_eq!(
            f.host.calls(),
            vec![
                Call::Request(DEVICE_OBJECT_ID, 44_100),
                Call::Request(DEVICE_OBJECT_ID, 44_100),
                Call::Request(DEVICE_OBJECT_ID, 48_000),
            ]
        );
    }

    #[test]
    fn overlapping_setters_each_perform_their_own_rate() {
        let f = fixture();
        // Two setters request before any perform.
        assert_eq!(f.core.request_rate(44_100.0), 0);
        assert_eq!(f.core.request_rate(44_100.0), 0);
        f.core.flush();
        let actions: Vec<u64> = f
            .host
            .calls()
            .into_iter()
            .map(|call| match call {
                Call::Request(DEVICE_OBJECT_ID, action) => action,
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(actions, vec![44_100, 44_100]);

        // The first perform applies its rate; a third setter then asks for
        // 48 000; the host performs the second and the third in order.
        assert_eq!(f.core.perform_change(actions[0]), 0);
        assert_eq!(f.core.rate(), 44_100.0);
        assert_eq!(f.core.request_rate(48_000.0), 0);
        assert_eq!(f.core.perform_change(actions[1]), 0);
        assert_eq!(f.core.rate(), 44_100.0);
        assert_eq!(f.core.perform_change(48_000), 0);
        assert_eq!(f.core.rate(), 48_000.0);
        // Performs out of request order still apply exactly their action.
        assert_eq!(f.core.perform_change(44_100), 0);
        assert_eq!(f.core.rate(), 44_100.0);
    }

    #[test]
    fn a_host_that_performs_inside_the_request_does_not_deadlock() {
        let f = fixture();
        f.host.perform_on.set(Arc::downgrade(&f.core)).unwrap();
        assert_eq!(f.core.start_io(), 0);
        let seed = timeline(&f.core).seed;
        assert_eq!(f.core.request_rate(44_100.0), 0);
        f.core.flush();
        assert_agrees(&f.core, APPLE_SILICON, 44_100.0, seed + 1);
        assert_eq!(f.core.request_rate(48_000.0), 0);
        f.core.flush();
        assert_agrees(&f.core, APPLE_SILICON, 48_000.0, seed + 2);
        assert_eq!(
            f.host.calls(),
            vec![
                goin(),
                Call::Request(DEVICE_OBJECT_ID, 44_100),
                Call::Request(DEVICE_OBJECT_ID, 48_000),
            ]
        );
    }

    #[test]
    fn an_immediate_host_failure_leaves_the_state_unchanged() {
        let f = fixture();
        f.host
            .status
            .store(kAudioHardwareBadDeviceError, Ordering::SeqCst);
        let before = timeline(&f.core);
        assert_eq!(f.core.request_rate(44_100.0), 0);
        f.core.flush();
        assert_eq!(
            f.host.calls(),
            vec![Call::Request(DEVICE_OBJECT_ID, 44_100)]
        );
        assert_eq!(f.core.rate(), 48_000.0);
        assert_eq!(timeline(&f.core), before);
        assert!(!f.core.is_running());

        // A failing notification does not undo the start either, and the
        // worker keeps running later calls.
        f.host.clear();
        assert_eq!(f.core.start_io(), 0);
        f.core.flush();
        assert!(f.core.is_running());
        assert_eq!(f.host.calls(), vec![goin()]);
    }

    #[test]
    fn a_panicking_host_call_does_not_end_the_worker() {
        struct PanickyHost(Arc<Recorder>);
        impl Host for PanickyHost {
            fn properties_changed(
                &self,
                object: AudioObjectID,
                addresses: &[AudioObjectPropertyAddress],
            ) -> Status {
                FakeHost(self.0.clone()).properties_changed(object, addresses)
            }
            fn request_config_change(&self, _: AudioObjectID, _: u64) -> Status {
                panic!("host failure");
            }
        }
        let clock = FakeClock::leaked(INTEL, 0);
        let core = DeviceCore::new(clock).unwrap();
        let host = Arc::new(Recorder::default());
        assert_eq!(core.initialize(Box::new(PanickyHost(host.clone()))), 0);
        assert_eq!(core.request_rate(44_100.0), 0);
        assert_eq!(core.start_io(), 0);
        core.flush();
        assert_eq!(host.calls(), vec![goin()]);
        assert_eq!(core.rate(), 48_000.0);
    }

    #[test]
    fn a_closed_queue_returns_the_error() {
        let clock = FakeClock::leaked(APPLE_SILICON, 0);
        let core = DeviceCore::new(clock).unwrap();
        assert_eq!(core.initialize_with_worker(Worker::closed()), 0);
        let before = timeline(&core);
        assert_eq!(core.request_rate(44_100.0), kAudioHardwareUnspecifiedError);
        assert_eq!(core.rate(), 48_000.0);
        assert_eq!(timeline(&core), before);
        // Start and stop still work: only their notification is lost.
        assert_eq!(core.start_io(), 0);
        assert!(core.is_running());
        assert_eq!(core.stop_io(), 0);
        assert!(!core.is_running());

        // The same after a worker was shut down.
        let mut f = fixture();
        Arc::get_mut(&mut f.core).unwrap().shutdown_worker();
        assert_eq!(
            f.core.request_rate(44_100.0),
            kAudioHardwareUnspecifiedError
        );
    }

    #[test]
    fn the_current_rate_does_nothing_and_an_unsupported_rate_is_refused() {
        let f = fixture();
        let before = timeline(&f.core);
        assert_eq!(f.core.request_rate(48_000.0), 0);
        for rate in [
            0.0,
            -48_000.0,
            22_050.0,
            44_100.5,
            96_000.0,
            f64::NAN,
            f64::INFINITY,
        ] {
            assert_eq!(
                f.core.request_rate(rate),
                kAudioHardwareIllegalOperationError,
                "{rate}"
            );
        }
        for action in [0, 1, 22_050, 96_000, u64::MAX] {
            assert_eq!(
                f.core.perform_change(action),
                kAudioHardwareIllegalOperationError,
                "{action}"
            );
        }
        f.core.flush();
        assert!(f.host.calls().is_empty());
        assert_eq!(f.core.rate(), 48_000.0);
        assert_eq!(timeline(&f.core), before);

        // After a change, the new rate is the current one.
        assert_eq!(f.core.perform_change(44_100), 0);
        assert_eq!(f.core.request_rate(44_100.0), 0);
        f.core.flush();
        assert!(f.host.calls().is_empty());
    }

    #[test]
    fn the_worker_runs_calls_in_order_and_shutdown_drains_it() {
        let host = Arc::new(Recorder::default());
        let worker = Worker::spawn(Box::new(FakeHost(host.clone()))).unwrap();
        for action in 0..100 {
            worker
                .send(HostCall::RequestConfigChange { device: 9, action })
                .unwrap();
        }
        worker.shutdown();
        let expected: Vec<Call> = (0..100).map(|a| Call::Request(9, a)).collect();
        assert_eq!(host.calls(), expected);

        let closed = Worker::closed();
        assert_eq!(
            closed.send(HostCall::RequestConfigChange {
                device: 9,
                action: 0
            }),
            Err(QueueClosed)
        );
    }

    #[test]
    fn supported_rates() {
        assert!(is_supported_rate(44_100.0));
        assert!(is_supported_rate(48_000.0));
        assert!(is_supported_rate(DEFAULT_RATE));
        assert!(!is_supported_rate(f64::NAN));
        assert!(!is_supported_rate(44_100.000_1));
    }
}
