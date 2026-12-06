//! macOS device watcher built on CoreAudio property listeners.
//!
//! Listeners are registered on `kAudioObjectSystemObject` for the default
//! output device, the default input device, the device list and the audio
//! server's restart. CoreAudio calls them on one of its own threads; the
//! listener only maps the changed selectors to [`DeviceEvent`]s and sends
//! them, which never blocks.
//!
//! Listeners do not survive a restart of `coreaudiod` (CoreAudio requires
//! them to be re-established after a service reset), so on
//! [`DeviceEvent::ServiceRestarted`] the supervisor calls
//! [`WatcherGuard::reestablish`], which removes every listener and adds them
//! again.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Mutex, PoisonError};

use objc2_core_audio::{
    AudioObjectAddPropertyListener, AudioObjectID, AudioObjectPropertyAddress,
    AudioObjectPropertySelector, AudioObjectRemovePropertyListener,
    kAudioHardwarePropertyDefaultInputDevice, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioHardwarePropertyDevices, kAudioHardwarePropertyServiceRestarted,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject,
};
use tracing::{Level, debug, warn};

use super::{DeviceEvent, DeviceWatcher, EventSender, WatcherGuard};
use crate::error::WatcherError;

/// The properties of the system object the watcher listens to.
const SELECTORS: [AudioObjectPropertySelector; 4] = [
    kAudioHardwarePropertyDefaultOutputDevice,
    kAudioHardwarePropertyDefaultInputDevice,
    kAudioHardwarePropertyDevices,
    kAudioHardwarePropertyServiceRestarted,
];

const SYSTEM_OBJECT: AudioObjectID = kAudioObjectSystemObject as AudioObjectID;

/// Map a changed system-object property to the event it reports.
///
/// `Devices` covers both plugging and unplugging; it maps to
/// [`DeviceEvent::DeviceListChanged`], which the supervisor only acts on when
/// the default output's identity changed. `ServiceRestarted` maps to
/// [`DeviceEvent::ServiceRestarted`], which rebuilds every role and
/// re-establishes the listeners.
// The CoreAudio constant names are matched as-is.
#[allow(non_upper_case_globals)]
pub(crate) fn event_for_selector(selector: AudioObjectPropertySelector) -> Option<DeviceEvent> {
    match selector {
        kAudioHardwarePropertyDefaultOutputDevice => Some(DeviceEvent::DefaultOutputChanged),
        kAudioHardwarePropertyDefaultInputDevice => Some(DeviceEvent::DefaultInputChanged),
        kAudioHardwarePropertyDevices => Some(DeviceEvent::DeviceListChanged),
        kAudioHardwarePropertyServiceRestarted => Some(DeviceEvent::ServiceRestarted),
        _ => None,
    }
}

fn address(selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// The context CoreAudio passes to [`listener`].
///
/// CoreAudio does not promise that a callback already running has returned
/// once `AudioObjectRemovePropertyListener` succeeds, so the context is
/// leaked and never freed. On shutdown the guard only takes the sender out,
/// which closes the channel; the leaked remainder is an empty `Mutex`, once
/// per started watcher.
struct ListenerContext(Mutex<Option<EventSender>>);

impl ListenerContext {
    /// Send `event` if the guard has not taken the sender yet.
    fn send(&self, event: DeviceEvent) {
        let sender = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(events) = sender.as_ref() {
            // A send failure means the supervisor is shutting down; the guard
            // will unregister shortly. The send never blocks.
            let _ = events.send(event);
        }
    }

    /// Drop the sender. Later callbacks find nothing to send to.
    fn close(&self) {
        drop(self.0.lock().unwrap_or_else(PoisonError::into_inner).take());
    }

    fn as_client_data(&'static self) -> *mut c_void {
        std::ptr::from_ref(self).cast_mut().cast()
    }
}

/// The CoreAudio listener. `client_data` is the leaked [`ListenerContext`]
/// registered by [`CoreAudioWatcher::start`], valid for the whole process.
unsafe extern "C-unwind" fn listener(
    _object: AudioObjectID,
    count: u32,
    addresses: NonNull<AudioObjectPropertyAddress>,
    client_data: *mut c_void,
) -> i32 {
    if client_data.is_null() {
        return 0;
    }
    // SAFETY: client_data is the `&'static ListenerContext` registered in
    // `start`; it is leaked, so it outlives every callback, even one still
    // running after its listener was removed.
    let context = unsafe { &*(client_data as *const ListenerContext) };
    // SAFETY: CoreAudio passes `count` valid addresses.
    let addresses = unsafe { std::slice::from_raw_parts(addresses.as_ptr(), count as usize) };
    for address in addresses {
        if let Some(event) = event_for_selector(address.mSelector) {
            context.send(event);
        }
    }
    0
}

/// Watches CoreAudio's system object for device changes.
#[derive(Debug, Default, Clone, Copy)]
pub struct CoreAudioWatcher;

struct CoreAudioGuard {
    /// The leaked context passed to CoreAudio as client data.
    context: &'static ListenerContext,
    /// The selectors whose listener was added successfully.
    registered: Vec<AudioObjectPropertySelector>,
}

/// Adds a listener for every selector in `selectors` through `add` (which
/// returns CoreAudio's status), pushing each one that was added onto
/// `registered`. A failure does not stop the rest: every selector is tried,
/// so one refused property never costs the others (the restart listener
/// included, which is what triggers the next re-registration). Returns the
/// first failure.
fn add_each(
    selectors: &[AudioObjectPropertySelector],
    registered: &mut Vec<AudioObjectPropertySelector>,
    mut add: impl FnMut(AudioObjectPropertySelector) -> i32,
) -> Result<(), WatcherError> {
    let mut first_error = None;
    for &selector in selectors {
        let status = add(selector);
        if status == 0 {
            registered.push(selector);
        } else if first_error.is_none() {
            first_error = Some(WatcherError(format!(
                "AudioObjectAddPropertyListener({selector:#x}) failed with status {status}"
            )));
        }
    }
    first_error.map_or(Ok(()), Err)
}

impl CoreAudioGuard {
    /// Add the listener for every selector; called with none registered (a
    /// new guard, or right after `remove_all`). Tries every selector even
    /// after a failure and returns the first one; the selectors added stay
    /// registered (and are removed by `remove_all`).
    fn add_all(&mut self) -> Result<(), WatcherError> {
        let client_data = self.context.as_client_data();
        add_each(&SELECTORS, &mut self.registered, |selector| {
            let address = address(selector);
            // SAFETY: the address is valid for the call; the client data is
            // leaked, so it stays valid for every callback.
            unsafe {
                AudioObjectAddPropertyListener(
                    SYSTEM_OBJECT,
                    NonNull::from(&address),
                    Some(listener),
                    client_data,
                )
            }
        })
    }

    /// Remove every registered listener, logging any removal that fails at
    /// `level`.
    fn remove_all(&mut self, level: Level) {
        for selector in self.registered.drain(..) {
            let address = address(selector);
            // SAFETY: the address is valid for the call, and the listener and
            // client data are the pair that was registered.
            let status = unsafe {
                AudioObjectRemovePropertyListener(
                    SYSTEM_OBJECT,
                    NonNull::from(&address),
                    Some(listener),
                    self.context.as_client_data(),
                )
            };
            if status != 0 {
                if level == Level::DEBUG {
                    debug!(selector, status, "removing CoreAudio listener failed");
                } else {
                    warn!(selector, status, "removing CoreAudio listener failed");
                }
            }
        }
    }
}

impl WatcherGuard for CoreAudioGuard {
    /// Remove every listener and add them again. After a restart the old
    /// server's registrations may already be gone, so a failed removal is
    /// expected and only logged at debug. Every listener is tried even after
    /// one fails, so a single refused property keeps the others (and the
    /// restart listener, which tries again on the next restart); the failure
    /// is logged, and the stall heartbeat and stream errors still rebuild a
    /// dead stream.
    fn reestablish(&mut self) {
        self.remove_all(Level::DEBUG);
        match self.add_all() {
            Ok(()) => debug!("CoreAudio listeners re-established"),
            Err(err) => warn!(
                error = %err,
                registered = self.registered.len(),
                "re-establishing CoreAudio listeners failed"
            ),
        }
    }
}

impl Drop for CoreAudioGuard {
    fn drop(&mut self) {
        self.remove_all(Level::WARN);
        // The context itself stays leaked: a callback may still be running,
        // or, after a failed removal, may still be called.
        self.context.close();
    }
}

impl DeviceWatcher for CoreAudioWatcher {
    fn start(&mut self, events: EventSender) -> Result<Box<dyn WatcherGuard>, WatcherError> {
        let context: &'static ListenerContext =
            Box::leak(Box::new(ListenerContext(Mutex::new(Some(events)))));
        let mut guard = CoreAudioGuard {
            context,
            registered: Vec::with_capacity(SELECTORS.len()),
        };
        // On a failure, dropping the guard removes the listeners added so far.
        guard.add_all()?;
        Ok(Box::new(guard))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sink::StreamRole;
    use crate::watcher::RebuildPolicy;
    use crate::watcher::tests::table_event;

    #[test]
    fn selectors_map_to_events() {
        assert_eq!(
            event_for_selector(kAudioHardwarePropertyDefaultOutputDevice),
            Some(DeviceEvent::DefaultOutputChanged)
        );
        assert_eq!(
            event_for_selector(kAudioHardwarePropertyDefaultInputDevice),
            Some(DeviceEvent::DefaultInputChanged)
        );
        assert_eq!(
            event_for_selector(kAudioHardwarePropertyDevices),
            Some(DeviceEvent::DeviceListChanged)
        );
        assert_eq!(
            event_for_selector(kAudioHardwarePropertyServiceRestarted),
            Some(DeviceEvent::ServiceRestarted)
        );
        assert_eq!(event_for_selector(0), None);
    }

    #[test]
    fn selectors_match_the_platform_event_table() {
        let named = [
            (
                kAudioHardwarePropertyDefaultOutputDevice,
                "macos:DefaultOutputDevice",
            ),
            (
                kAudioHardwarePropertyDefaultInputDevice,
                "macos:DefaultInputDevice",
            ),
            (kAudioHardwarePropertyDevices, "macos:Devices"),
            (
                kAudioHardwarePropertyServiceRestarted,
                "macos:ServiceRestarted",
            ),
        ];
        assert_eq!(named.len(), SELECTORS.len());
        for (selector, source) in named {
            assert!(SELECTORS.contains(&selector));
            assert_eq!(event_for_selector(selector), Some(table_event(source)));
        }
        assert_eq!(
            event_for_selector(kAudioHardwarePropertyDevices)
                .map(|e| e.rebuild_policy(StreamRole::Monitor)),
            Some(RebuildPolicy::IfIdentityChanged)
        );
        for role in StreamRole::ALL {
            assert_eq!(
                event_for_selector(kAudioHardwarePropertyServiceRestarted)
                    .map(|e| e.rebuild_policy(role)),
                Some(RebuildPolicy::Always),
                "{role}"
            );
        }
    }

    #[test]
    fn listener_forwards_every_address() {
        let (tx, rx) = std::sync::mpsc::channel();
        let context: &'static ListenerContext = Box::leak(Box::new(ListenerContext(Mutex::new(
            Some(EventSender::new(tx)),
        ))));
        let addresses = [
            address(kAudioHardwarePropertyDefaultOutputDevice),
            address(0x1234),
            address(kAudioHardwarePropertyDevices),
        ];
        let status = unsafe {
            listener(
                SYSTEM_OBJECT,
                addresses.len() as u32,
                NonNull::from(&addresses[0]),
                context.as_client_data(),
            )
        };
        assert_eq!(status, 0);
        let got: Vec<_> = rx
            .try_iter()
            .map(|msg| match msg {
                crate::supervisor::SupervisorMsg::Device(event) => event,
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(
            got,
            vec![
                DeviceEvent::DefaultOutputChanged,
                DeviceEvent::DeviceListChanged
            ]
        );
    }

    #[test]
    fn listener_after_close_sends_nothing() {
        let (tx, rx) = std::sync::mpsc::channel();
        let context: &'static ListenerContext = Box::leak(Box::new(ListenerContext(Mutex::new(
            Some(EventSender::new(tx)),
        ))));
        context.close();
        // A callback still in flight after removal finds a valid, empty
        // context: no use-after-free, nothing sent.
        let addresses = [address(kAudioHardwarePropertyDefaultOutputDevice)];
        let status = unsafe {
            listener(
                SYSTEM_OBJECT,
                1,
                NonNull::from(&addresses[0]),
                context.as_client_data(),
            )
        };
        assert_eq!(status, 0);
        assert!(matches!(
            rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));
    }

    #[test]
    fn start_and_drop_guard() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut watcher = CoreAudioWatcher;
        let guard = watcher.start(EventSender::new(tx)).unwrap();
        drop(guard);
        // The guard took the sender out of the leaked context, so the
        // channel is disconnected.
        assert!(matches!(
            rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));
    }

    #[test]
    fn start_twice_and_drop_in_any_order() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut watcher = CoreAudioWatcher;
        let first = watcher.start(EventSender::new(tx.clone())).unwrap();
        let second = watcher.start(EventSender::new(tx)).unwrap();
        drop(first);
        drop(second);
    }

    #[test]
    fn reestablish_registers_every_listener_again() {
        let (tx, rx) = std::sync::mpsc::channel();
        let context: &'static ListenerContext = Box::leak(Box::new(ListenerContext(Mutex::new(
            Some(EventSender::new(tx)),
        ))));
        let mut guard = CoreAudioGuard {
            context,
            registered: Vec::new(),
        };
        guard.add_all().unwrap();
        assert_eq!(guard.registered, SELECTORS);
        guard.reestablish();
        guard.reestablish();
        assert_eq!(guard.registered, SELECTORS);
        // The context keeps its sender across re-registrations.
        context.send(DeviceEvent::ServiceRestarted);
        assert!(matches!(
            rx.try_recv(),
            Ok(crate::supervisor::SupervisorMsg::Device(
                DeviceEvent::ServiceRestarted
            ))
        ));
        drop(guard);
        assert!(guard_closed(&rx));
    }

    #[test]
    fn a_failed_listener_does_not_stop_the_others() {
        let mut registered = Vec::new();
        let mut tried = Vec::new();
        let result = add_each(&SELECTORS, &mut registered, |selector| {
            tried.push(selector);
            if selector == SELECTORS[0] || selector == SELECTORS[2] {
                -1
            } else {
                0
            }
        });
        assert_eq!(tried, SELECTORS);
        assert_eq!(registered, vec![SELECTORS[1], SELECTORS[3]]);
        assert!(registered.contains(&kAudioHardwarePropertyServiceRestarted));
        let err = result.unwrap_err();
        assert!(
            err.0.contains(&format!("{:#x}", SELECTORS[0])),
            "the first failure is reported: {err}"
        );

        let mut all = Vec::new();
        assert!(add_each(&SELECTORS, &mut all, |_| 0).is_ok());
        assert_eq!(all, SELECTORS);
    }

    fn guard_closed(rx: &std::sync::mpsc::Receiver<crate::supervisor::SupervisorMsg>) -> bool {
        matches!(
            rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        )
    }
}
