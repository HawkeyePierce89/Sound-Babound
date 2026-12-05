#![cfg(target_os = "macos")]
//! Sound-Babound Mic: a CoreAudio AudioServerPlugIn that macOS shows as the
//! loopback device "Sound-Babound Mic".
//!
//! The app plays the call mix into the device's output stream, and a call app
//! picks the same device as its microphone, reading the mix back from the
//! device's input stream. Between the two sits a preallocated lock-free ring
//! ([`ring`]), keyed by the HAL's sample times, so a read returns exactly the
//! frames written for its sample times, or silence.
//!
//! The crate builds a `cdylib` that is packed as `SoundBaboundMic.driver` and
//! loaded by `coreaudiod` through its CFPlugIn factory. Every item is macOS
//! only: on other targets this library is empty.
//!
//! # Sources
//!
//! The design follows these references, read for design only:
//!
//! - Apple's NullAudio sample driver and the `AudioServerPlugIn.h` header of
//!   the macOS SDK;
//! - libASPL, roc-vad and proxy-audio-device.
//!
//! BlackHole and Background Music were read for design only too. No code is
//! copied or translated from any of them.
//!
//! # Lifetime
//!
//! The factory hands out one static driver instance that is never freed:
//! `Release` saturates at 0, and the instance registered with
//! `CFPlugInAddInstanceForFactory` is never removed. So CFPlugIn never
//! unloads the plug-in, and no unload path exists that could outlive the
//! host worker thread ([`device::Worker`]).

pub mod abi;
pub mod clock;
pub mod device;
pub mod driver;
pub mod ids;
pub mod properties;
pub mod ring;
mod sync;

/// A CoreAudio `OSStatus`: 0 for success, else a four-char error code.
pub type Status = i32;
