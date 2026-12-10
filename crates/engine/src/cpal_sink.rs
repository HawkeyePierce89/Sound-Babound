//! The cpal output sink.
//!
//! [`CpalOutputFactory`] builds the output streams of both output roles:
//!
//! - [`OutputTarget::Default`], the monitor: the system default output
//!   device of [`platform::monitor_host`].
//! - [`OutputTarget::Named`], the mic sink: an output device of
//!   [`platform::mic_host`]. With a uid, the one whose backend id is exactly
//!   that uid; otherwise one whose name or id contains the pattern, the
//!   first one that also contains the preference if any does, otherwise the
//!   first one.
//!
//! It holds no device, host or identity between calls. Every build and every
//! identity query re-queries the host (and, for a named target, re-enumerates
//! its output devices), so a rebuild always lands on the live device.
//!
//! The helpers shared with the capture (error mapping, device identity, name
//! matching and the mic paths' buffer size) live here too.

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError, TryLockError};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, ErrorKind, I24, OutputStreamTimestamp, SampleFormat, StreamConfig,
    SupportedBufferSize, U24,
};

use crate::convert::{OutputSample, fill_silence, write_samples};
use crate::error::{BackendDetail, BuildError};
use crate::mixer::Mixer;
use crate::platform;
use crate::sink::{
    ActiveStream, BuiltStream, DeviceIdentity, DeviceName, StreamFactory, StreamInfo, StreamRole,
};
use crate::supervisor::{StreamErrorKind, SupervisorMsg};

/// How long the backend may take to open a stream before the build fails
/// (and the supervisor retries). Not every backend honors it.
pub(crate) const OPEN_TIMEOUT: Duration = Duration::from_secs(3);

/// Which output device a [`CpalOutputFactory`] builds on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputTarget {
    /// The current default output device (the monitor).
    Default,
    /// The mic sink: with `uid`, the output device whose backend id
    /// (`DeviceId::id()`, CoreAudio's device UID on macOS) is exactly
    /// `uid`; otherwise, among the output devices whose display name or id
    /// contains `pattern` (ignoring case), the first that also contains
    /// `prefer`, otherwise the first.
    Named {
        /// Which devices qualify (without a uid).
        pattern: String,
        /// Which of them to pick when several qualify (without a uid).
        prefer: Option<String>,
        /// The exact backend id of the device, which overrides the pattern
        /// and the preference.
        uid: Option<String>,
    },
}

/// Builds cpal output streams on the device its [`OutputTarget`] picks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpalOutputFactory {
    target: OutputTarget,
}

impl CpalOutputFactory {
    /// The monitor: the default output device.
    pub fn monitor() -> CpalOutputFactory {
        CpalOutputFactory {
            target: OutputTarget::Default,
        }
    }

    /// The mic sink: the output device whose backend id is `uid` when one
    /// is given, otherwise the one matching `pattern`, preferring one that
    /// also contains `prefer` (see [`best_match`]).
    pub fn mic_sink(
        pattern: impl Into<String>,
        prefer: Option<String>,
        uid: Option<String>,
    ) -> CpalOutputFactory {
        CpalOutputFactory {
            target: OutputTarget::Named {
                pattern: pattern.into(),
                prefer,
                uid,
            },
        }
    }

    /// The target this factory builds on.
    #[cfg(test)]
    pub fn target(&self) -> &OutputTarget {
        &self.target
    }

    /// Resolve the device a build would use now, without building a stream.
    fn resolve(&self) -> Result<cpal::Device, BuildError> {
        match &self.target {
            OutputTarget::Default => opened(platform::monitor_host())?
                .default_output_device()
                .ok_or(BuildError::NoDevice),
            OutputTarget::Named {
                pattern,
                prefer,
                uid,
            } => {
                let devices = opened(platform::mic_host())?
                    .output_devices()
                    .map_err(build_error)?;
                let wanted = MatchTarget {
                    pattern,
                    prefer: prefer.as_deref(),
                    uid: uid.as_deref(),
                };
                best_match(devices, &wanted, device_labels)
                    .ok_or_else(|| BuildError::DeviceNotFound(pattern.clone()))
            }
        }
    }

    /// The display name of the device a build would use now, without
    /// building a stream (the virtual device's presence).
    pub fn find(&self) -> Result<String, BuildError> {
        self.resolve()
            .map(|device| device_name(&device).to_string())
    }

    /// Resolve the device and its default config without building a stream,
    /// for `mic-check`.
    pub fn probe(&self) -> Result<StreamInfo, BuildError> {
        let device = self.resolve()?;
        let supported = device.default_output_config().map_err(build_error)?;
        Ok(stream_info(&device, &supported))
    }
}

/// A running cpal stream. Dropping it stops the stream.
pub(crate) struct CpalStream {
    pub(crate) _stream: cpal::Stream,
}

impl ActiveStream for CpalStream {}

impl StreamFactory for CpalOutputFactory {
    type Target = Arc<Mutex<Mixer>>;

    fn role(&self) -> StreamRole {
        match self.target {
            OutputTarget::Default => StreamRole::Monitor,
            OutputTarget::Named { .. } => StreamRole::MicSink,
        }
    }

    fn build(
        &mut self,
        mixer: Arc<Mutex<Mixer>>,
        on_error: Sender<SupervisorMsg>,
    ) -> Result<BuiltStream, BuildError> {
        let device = self.resolve()?;
        let supported = device.default_output_config().map_err(build_error)?;
        let info = stream_info(&device, &supported);
        let sample_format = supported.sample_format();
        let mut config = supported.config();
        if matches!(self.target, OutputTarget::Named { .. }) {
            config.buffer_size = mic_buffer_size(
                supported.buffer_size(),
                config.sample_rate,
                platform::MIC_PERIOD_MS,
            );
        }

        // No stream exists yet, so this lock cannot contend with a callback.
        mixer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .configure(config.sample_rate, config.channels);

        let stream = match sample_format {
            SampleFormat::F32 => build_typed::<f32>(&device, &config, mixer, on_error),
            SampleFormat::F64 => build_typed::<f64>(&device, &config, mixer, on_error),
            SampleFormat::I8 => build_typed::<i8>(&device, &config, mixer, on_error),
            SampleFormat::I16 => build_typed::<i16>(&device, &config, mixer, on_error),
            SampleFormat::I24 => build_typed::<I24>(&device, &config, mixer, on_error),
            SampleFormat::I32 => build_typed::<i32>(&device, &config, mixer, on_error),
            SampleFormat::I64 => build_typed::<i64>(&device, &config, mixer, on_error),
            SampleFormat::U8 => build_typed::<u8>(&device, &config, mixer, on_error),
            SampleFormat::U16 => build_typed::<u16>(&device, &config, mixer, on_error),
            SampleFormat::U24 => build_typed::<U24>(&device, &config, mixer, on_error),
            SampleFormat::U32 => build_typed::<u32>(&device, &config, mixer, on_error),
            SampleFormat::U64 => build_typed::<u64>(&device, &config, mixer, on_error),
            // DSD bitstreams are not PCM; the f32 mix cannot be written to them.
            other => return Err(BuildError::UnsupportedFormat(other.to_string())),
        }?;
        stream.play().map_err(build_error)?;
        Ok((Box::new(CpalStream { _stream: stream }), info))
    }

    fn current_identity(&mut self) -> Option<DeviceIdentity> {
        self.resolve().ok().map(|device| identity_of(&device))
    }
}

/// What a stream on `device` with `supported` runs at.
pub(crate) fn stream_info(
    device: &cpal::Device,
    supported: &cpal::SupportedStreamConfig,
) -> StreamInfo {
    StreamInfo {
        identity: identity_of(device),
        device_name: device_name(device),
        sample_rate: supported.sample_rate(),
        channels: supported.channels(),
        sample_format: supported.sample_format().to_string(),
    }
}

/// The backend's stable device id, or the device name when there is none.
pub(crate) fn identity_of(device: &cpal::Device) -> DeviceIdentity {
    match device.id() {
        Ok(id) => DeviceIdentity::new(id.to_string()),
        Err(_) => DeviceIdentity::new(device_name(device).to_string()),
    }
}

/// The display name of `device`: its description's name, else its id, else
/// a placeholder. Never through cpal's `Display`, which fails for a device
/// the backend can no longer describe (one that just went away), and
/// `to_string` would then panic on the supervisor thread.
pub(crate) fn device_name(device: &cpal::Device) -> DeviceName {
    match device.description() {
        Ok(description) => DeviceName::Named(description.name().to_string()),
        Err(_) => device
            .id()
            .map_or(DeviceName::Unknown, |id| DeviceName::Named(id.to_string())),
    }
}

/// The strings a device is matched by: its display name and, when the
/// backend has one, its id, both of which a pattern is matched against, and
/// the backend-specific part of that id, which a uid must equal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeviceLabels {
    /// The display name.
    pub(crate) name: DeviceName,
    /// The full id (`<host>:<backend id>`), when there is one.
    pub(crate) id: Option<String>,
    /// The backend id alone (`DeviceId::id()`: CoreAudio's device UID on
    /// macOS), when there is one.
    pub(crate) uid: Option<String>,
}

/// The [`DeviceLabels`] of `device`.
pub(crate) fn device_labels(device: &cpal::Device) -> DeviceLabels {
    let id = device.id().ok();
    DeviceLabels {
        name: device_name(device),
        id: id.as_ref().map(ToString::to_string),
        uid: id.map(|id| id.id().to_owned()),
    }
}

/// Whether `pattern` names a device with display name `name` and id `id`: a
/// case-insensitive substring of either. A blank pattern names nothing, so
/// it can never pick an arbitrary device.
pub(crate) fn name_matches(pattern: &str, name: &str, id: Option<&str>) -> bool {
    let pattern = pattern.trim().to_lowercase();
    if pattern.is_empty() {
        return false;
    }
    name.to_lowercase().contains(&pattern)
        || id.is_some_and(|id| id.to_lowercase().contains(&pattern))
}

/// Which device [`best_match`] picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MatchTarget<'a> {
    /// Which devices qualify, without a uid.
    pub(crate) pattern: &'a str,
    /// Which of them to pick when several qualify, without a uid.
    pub(crate) prefer: Option<&'a str>,
    /// The exact backend id of the device; when set, the pattern and the
    /// preference are ignored.
    pub(crate) uid: Option<&'a str>,
}

/// The device of `devices` that `target` names. Pure.
///
/// With a uid, the first device whose backend id ([`DeviceLabels::uid`]) is
/// exactly that uid (case included), whatever its name; a blank uid names
/// nothing. Otherwise, among the devices the pattern names, the first, in
/// enumeration order, that the preference names too (matched like the
/// pattern, so a blank preference names nothing); otherwise the first one
/// the pattern names.
pub(crate) fn best_match<D>(
    devices: impl IntoIterator<Item = D>,
    target: &MatchTarget<'_>,
    labels: impl Fn(&D) -> DeviceLabels,
) -> Option<D> {
    if let Some(uid) = target.uid {
        if uid.trim().is_empty() {
            return None;
        }
        return devices
            .into_iter()
            .find(|device| labels(device).uid.as_deref() == Some(uid));
    }
    let mut first = None;
    for device in devices {
        let DeviceLabels { name, id, .. } = labels(&device);
        let name = name.to_string();
        if !name_matches(target.pattern, &name, id.as_deref()) {
            continue;
        }
        if target
            .prefer
            .is_some_and(|prefer| name_matches(prefer, &name, id.as_deref()))
        {
            return Some(device);
        }
        if first.is_none() {
            first = Some(device);
        }
    }
    first
}

/// The buffer size a mic path stream (the mic sink or the capture) asks
/// for: `period_ms` of frames at `rate`, clamped to the range the device
/// supports. Without a period (the platform's default suits the
/// passthrough), or if the device reports no range, the backend's default.
pub(crate) fn mic_buffer_size(
    supported: &SupportedBufferSize,
    rate: u32,
    period_ms: Option<u32>,
) -> BufferSize {
    match (period_ms, supported) {
        (Some(ms), SupportedBufferSize::Range { min, max }) if min <= max => {
            let frames = u32::try_from(u64::from(rate) * u64::from(ms) / 1000).unwrap_or(u32::MAX);
            BufferSize::Fixed(frames.clamp(*min, *max))
        }
        _ => BufferSize::Default,
    }
}

/// The host a [`platform`] host function opened, or the build error for
/// none.
pub(crate) fn opened(host: Option<Arc<cpal::Host>>) -> Result<Arc<cpal::Host>, BuildError> {
    host.ok_or(BuildError::Backend(BackendDetail::NoHost))
}

pub(crate) fn build_error(err: cpal::Error) -> BuildError {
    match err.kind() {
        ErrorKind::DeviceNotAvailable => BuildError::NoDevice,
        _ => BuildError::Backend(BackendDetail::Message(err.to_string())),
    }
}

/// The error callback of every cpal stream: forward the errors that need a
/// rebuild to the supervisor. It only sends on a channel, which never
/// blocks.
pub(crate) fn forward_errors(
    on_error: Sender<SupervisorMsg>,
) -> impl FnMut(cpal::Error) + Send + 'static {
    move |err: cpal::Error| {
        if needs_rebuild(err.kind()) {
            let _ = on_error.send(SupervisorMsg::StreamError {
                kind: stream_error_kind(err.kind()),
                message: err.to_string(),
            });
        }
    }
}

/// Whether a stream error should make the supervisor rebuild.
///
/// Xruns and a refused realtime promotion leave the stream running, and a
/// rebuild would not fix them, only add a gap. Everything else (including
/// `DeviceChanged`, where the backend rerouted to a new default that may
/// have a different rate) is forwarded.
fn needs_rebuild(kind: ErrorKind) -> bool {
    !matches!(kind, ErrorKind::Xrun | ErrorKind::RealtimeDenied)
}

/// How the supervisor classifies a forwarded stream error. Only the log
/// level depends on it; every forwarded error rebuilds.
fn stream_error_kind(kind: ErrorKind) -> StreamErrorKind {
    match kind {
        ErrorKind::DeviceChanged => StreamErrorKind::DeviceChanged,
        _ => StreamErrorKind::Other,
    }
}

fn build_typed<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    mixer: Arc<Mutex<Mixer>>,
    on_error: Sender<SupervisorMsg>,
) -> Result<cpal::Stream, BuildError>
where
    T: OutputSample + Send + 'static,
{
    device
        .build_output_stream::<T, _, _>(
            *config,
            move |out: &mut [T], info: &cpal::OutputCallbackInfo| {
                fill_from_mixer(&mixer, out, callback_latency(info.timestamp()));
            },
            forward_errors(on_error),
            Some(OPEN_TIMEOUT),
        )
        .map_err(build_error)
}

/// How long the samples written in this callback take to reach the output.
/// The backends fold their buffering and the device's own latency into
/// `playback`, so this covers large buffers and wireless outputs too.
fn callback_latency(timestamp: OutputStreamTimestamp) -> Duration {
    timestamp
        .playback
        .saturating_duration_since(timestamp.callback)
}

/// The data-callback body: record the output latency and render the mix
/// into `out`, or silence if the mixer is locked. Realtime-safe: `try_lock`
/// only, no allocation, no I/O.
///
/// `latency` is when the first frame of `out` is played. The recorded latency
/// adds the duration of `out` itself, so it covers the last frame written
/// here, which is the one a drain must wait for.
pub(crate) fn fill_from_mixer<T>(mixer: &Mutex<Mixer>, out: &mut [T], latency: Duration)
where
    T: OutputSample,
{
    let mut guard = match mixer.try_lock() {
        Ok(guard) => guard,
        // A panic elsewhere does not leave the mixer in a state it cannot render.
        Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(TryLockError::WouldBlock) => {
            fill_silence(out);
            return;
        }
    };
    let buffer = buffer_duration(out.len(), guard.channels(), guard.sample_rate());
    guard.record_output_latency(latency.saturating_add(buffer));
    render_into(&mut guard, out);
}

/// How long `samples` interleaved samples play at `rate` with `channels`.
/// Zero for an unconfigured mixer. Realtime-safe: integer math only.
fn buffer_duration(samples: usize, channels: u16, rate: u32) -> Duration {
    let frames = samples.checked_div(usize::from(channels)).unwrap_or(0);
    let frames = u64::try_from(frames).unwrap_or(u64::MAX);
    match u64::from(rate) {
        0 => Duration::ZERO,
        rate => Duration::from_nanos(frames.saturating_mul(1_000_000_000) / rate),
    }
}

/// Render `out` in chunks of the mixer's preallocated scratch size and
/// convert each chunk. The whole callback's frame count is announced first
/// ([`Mixer::begin_callback`]), so the passthrough sizes its target to the
/// device block rather than to a chunk. Anything that cannot be rendered (an
/// unconfigured mixer, a trailing partial frame) is filled with silence.
pub(crate) fn render_into<T>(mixer: &mut Mixer, out: &mut [T])
where
    T: OutputSample,
{
    let channels = usize::from(mixer.channels());
    if let Some(frames) = out.len().checked_div(channels) {
        mixer.begin_callback(frames);
    }
    let mut rest = out;
    // `checked_div` is `None` for an unconfigured mixer (0 channels).
    while let Some(frames @ 1..) = rest.len().checked_div(channels) {
        let mix = mixer.render_scratch(frames);
        if mix.is_empty() {
            break;
        }
        let written = mix.len().min(rest.len());
        let (head, tail) = std::mem::take(&mut rest).split_at_mut(written);
        write_samples(mix, head);
        rest = tail;
    }
    fill_silence(rest);
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;
    use crate::mixer::{Command, MixerShared, SCRATCH_FRAMES};
    use crate::sound::Sound;

    #[test]
    fn no_host_is_the_typed_backend_fallback() {
        assert!(matches!(
            opened(None),
            Err(BuildError::Backend(BackendDetail::NoHost))
        ));
    }

    fn tone(frames: usize, rate: u32) -> Sound {
        let samples = (0..frames)
            .map(|i| (i as f32 * 0.013).sin() * 0.7)
            .collect();
        Sound::from_interleaved(samples, rate, 1, "tone").unwrap()
    }

    #[test]
    fn mic_buffer_size_asks_for_the_period_within_the_device_range() {
        let range = SupportedBufferSize::Range { min: 64, max: 4096 };
        assert_eq!(
            mic_buffer_size(&range, 48_000, Some(10)),
            BufferSize::Fixed(480)
        );
        assert_eq!(
            mic_buffer_size(&range, 44_100, Some(10)),
            BufferSize::Fixed(441)
        );
        // Clamped to what the device supports.
        let narrow = SupportedBufferSize::Range {
            min: 1024,
            max: 2048,
        };
        assert_eq!(
            mic_buffer_size(&narrow, 48_000, Some(10)),
            BufferSize::Fixed(1024)
        );
        let small = SupportedBufferSize::Range { min: 16, max: 256 };
        assert_eq!(
            mic_buffer_size(&small, 48_000, Some(10)),
            BufferSize::Fixed(256)
        );
    }

    #[test]
    fn mic_buffer_size_keeps_the_default_without_a_period_or_a_range() {
        let range = SupportedBufferSize::Range { min: 64, max: 4096 };
        assert_eq!(mic_buffer_size(&range, 48_000, None), BufferSize::Default);
        assert_eq!(
            mic_buffer_size(&SupportedBufferSize::Unknown, 48_000, Some(10)),
            BufferSize::Default
        );
        let inverted = SupportedBufferSize::Range { min: 512, max: 64 };
        assert_eq!(
            mic_buffer_size(&inverted, 48_000, Some(10)),
            BufferSize::Default
        );
    }

    fn playing_mixer(sound: &Sound, rate: u32, channels: u16) -> Mixer {
        let mut mixer = Mixer::new(Arc::new(MixerShared::new()));
        mixer.configure(rate, channels);
        mixer
            .shared()
            .push(Command::Play {
                sound: sound.clone(),
                gain: 0.9,
            })
            .unwrap();
        mixer
    }

    #[test]
    fn chunked_render_matches_single_render() {
        let sound = tone(10_000, 44_100);
        let mut single = playing_mixer(&sound, 48_000, 2);
        let mut chunked = playing_mixer(&sound, 48_000, 2);

        let frames = SCRATCH_FRAMES * 3 + 77;
        let mut expected = vec![0.0f32; frames * 2];
        single.render(&mut expected);

        let mut got = vec![9.0f32; frames * 2];
        render_into(&mut chunked, &mut got);

        assert!(expected.iter().any(|s| s.abs() > 0.1));
        for (i, (a, b)) in expected.iter().zip(&got).enumerate() {
            assert!((a - b).abs() < 1e-6, "sample {i}: {a} vs {b}");
        }
        assert!(
            chunked.shared().callback_heartbeat() > 1,
            "rendered in several chunks"
        );
    }

    #[test]
    fn chunked_render_converts_to_i16() {
        let sound = tone(10_000, 48_000);
        let mut single = playing_mixer(&sound, 48_000, 1);
        let mut chunked = playing_mixer(&sound, 48_000, 1);

        let frames = SCRATCH_FRAMES * 2 + 5;
        let mut mix = vec![0.0f32; frames];
        single.render(&mut mix);
        let mut expected = vec![0i16; frames];
        write_samples(&mix, &mut expected);

        let mut got = vec![0i16; frames];
        render_into(&mut chunked, &mut got);
        assert_eq!(expected, got);
    }

    #[test]
    fn render_into_announces_the_whole_callback_before_chunking() {
        let passthrough = Arc::new(crate::passthrough::PassthroughShared::new());
        passthrough.begin_capture(48_000);
        let mut mixer = Mixer::with_passthrough(Arc::new(MixerShared::new()), passthrough.reader());
        mixer.configure(48_000, 2);
        let block = [0.5f32; 2_048];
        let mut out = vec![0.0f32; 2 * 2_048];

        // 2048-frame capture and sink blocks. The first callback publishes the
        // target for the whole callback (one sink block plus one capture block
        // plus 5 ms), not for a 1024-frame chunk (3312 samples).
        passthrough.write(&block, 1);
        render_into(&mut mixer, &mut out);
        assert_eq!(passthrough.published_target(), 4_336);
        assert!(out.iter().all(|&s| s == 0.0), "still priming");

        // With a chunk-sized target, the high mark (3312 + 2400) would trim
        // this, and every callback would run the ring empty.
        passthrough.write(&block, 1);
        passthrough.write(&block, 1);
        for _ in 0..20 {
            render_into(&mut mixer, &mut out);
            assert!(out.iter().all(|&s| (s - 0.5).abs() < 1e-6), "primed");
            passthrough.write(&block, 1);
        }
        assert_eq!(passthrough.underruns(), 0);
        assert_eq!(passthrough.overruns(), 0);
    }

    #[test]
    fn trailing_partial_frame_is_silent() {
        let sound = tone(1_000, 48_000);
        let mut mixer = playing_mixer(&sound, 48_000, 2);
        let mut out = [5u16; 7];
        render_into(&mut mixer, &mut out);
        assert_eq!(out[6], 32_768);
    }

    #[test]
    fn unconfigured_mixer_renders_silence() {
        let mut mixer = Mixer::new(Arc::new(MixerShared::new()));
        let mut out = [3i16; 16];
        render_into(&mut mixer, &mut out);
        assert_eq!(out, [0; 16]);
    }

    #[test]
    fn locked_mixer_gives_silence_without_rendering() {
        let sound = tone(1_000, 48_000);
        let mixer = Mutex::new(playing_mixer(&sound, 48_000, 2));
        let held = mixer.lock().unwrap();
        // 480 stereo frames at 48 kHz: a 10 ms buffer.
        let mut out = [0.5f32; 960];
        fill_from_mixer(&mixer, &mut out, Duration::from_millis(40));
        assert_eq!(out, [0.0; 960]);
        assert_eq!(held.shared().callback_heartbeat(), 0);
        assert_eq!(held.shared().output_latency(), Duration::ZERO);
        drop(held);

        fill_from_mixer(&mixer, &mut out, Duration::from_millis(40));
        assert!(out.iter().any(|s| *s != 0.0));
        let guard = mixer.lock().unwrap();
        assert_eq!(guard.shared().callback_heartbeat(), 1);
        // The reported latency plus the buffer just written.
        assert_eq!(guard.shared().output_latency(), Duration::from_millis(50));
    }

    #[test]
    fn buffer_duration_counts_frames_at_the_rate() {
        assert_eq!(buffer_duration(960, 2, 48_000), Duration::from_millis(10));
        assert_eq!(buffer_duration(44_100, 1, 44_100), Duration::from_secs(1));
        // A large buffer is not hidden by the fixed drain margin.
        assert_eq!(
            buffer_duration(48_000, 2, 48_000),
            Duration::from_millis(500)
        );
        assert_eq!(buffer_duration(960, 0, 48_000), Duration::ZERO);
        assert_eq!(buffer_duration(960, 2, 0), Duration::ZERO);
    }

    #[test]
    fn callback_latency_is_playback_minus_callback() {
        let callback = cpal::StreamInstant::from_millis(1_000);
        let playback = cpal::StreamInstant::from_millis(3_250);
        let latency =
            |callback, playback| callback_latency(OutputStreamTimestamp { callback, playback });
        assert_eq!(latency(callback, playback), Duration::from_millis(2_250));
        // A backend that predicts playback before the callback reports zero.
        assert_eq!(latency(playback, callback), Duration::ZERO);
    }

    #[test]
    fn only_recoverable_errors_are_swallowed() {
        assert!(!needs_rebuild(ErrorKind::Xrun));
        assert!(!needs_rebuild(ErrorKind::RealtimeDenied));
        assert!(needs_rebuild(ErrorKind::DeviceChanged));
        assert!(needs_rebuild(ErrorKind::DeviceNotAvailable));
        assert!(needs_rebuild(ErrorKind::StreamInvalidated));
        assert!(needs_rebuild(ErrorKind::BackendError));
    }

    #[test]
    fn device_changed_maps_to_its_own_kind() {
        assert_eq!(
            stream_error_kind(ErrorKind::DeviceChanged),
            StreamErrorKind::DeviceChanged
        );
        for kind in [
            ErrorKind::DeviceNotAvailable,
            ErrorKind::StreamInvalidated,
            ErrorKind::BackendError,
            ErrorKind::DeviceBusy,
        ] {
            assert_eq!(stream_error_kind(kind), StreamErrorKind::Other, "{kind:?}");
        }
    }

    #[test]
    fn device_loss_maps_to_no_device() {
        assert!(matches!(
            build_error(cpal::Error::new(ErrorKind::DeviceNotAvailable)),
            BuildError::NoDevice
        ));
        assert!(matches!(
            build_error(cpal::Error::new(ErrorKind::DeviceBusy)),
            BuildError::Backend(_)
        ));
    }

    #[test]
    fn names_match_case_insensitively_by_display_name_or_id() {
        assert!(name_matches("blackhole", "BlackHole 2ch", None));
        assert!(name_matches("BLACKHOLE", "BlackHole 2ch", None));
        assert!(name_matches(
            "sound_babound_sink",
            "Sound-Babound",
            Some("pulseaudio:sound_babound_sink")
        ));
        assert!(name_matches(
            "  cable input ",
            "CABLE Input (VB-Audio)",
            None
        ));
        assert!(!name_matches(
            "BlackHole",
            "MacBook Pro Speakers",
            Some("BuiltIn")
        ));
        // A blank pattern never picks a device.
        assert!(!name_matches("", "BlackHole 2ch", None));
        assert!(!name_matches("   ", "BlackHole 2ch", Some("id")));
    }

    const DEVICES: [(&str, &str); 3] = [
        ("Speakers", "spk"),
        ("BlackHole 16ch", "bh16"),
        ("BlackHole 2ch", "bh2"),
    ];

    fn labels(device: &(&str, &str)) -> DeviceLabels {
        DeviceLabels {
            name: device.0.into(),
            id: Some(format!("host:{}", device.1)),
            uid: Some(device.1.to_string()),
        }
    }

    /// The name matching of `pattern` and `prefer`, with no uid.
    fn named<'a>(pattern: &'a str, prefer: Option<&'a str>) -> MatchTarget<'a> {
        MatchTarget {
            pattern,
            prefer,
            uid: None,
        }
    }

    #[test]
    fn without_a_preference_the_first_match_in_enumeration_order_wins() {
        assert_eq!(
            best_match(DEVICES, &named("blackhole", None), labels),
            Some(("BlackHole 16ch", "bh16"))
        );
        assert_eq!(
            best_match(DEVICES, &named("BH2", None), labels),
            Some(("BlackHole 2ch", "bh2"))
        );
        assert_eq!(best_match(DEVICES, &named("cable", None), labels), None);
    }

    #[test]
    fn a_preference_picks_among_the_matches() {
        assert_eq!(
            best_match(DEVICES, &named("BlackHole", Some("2ch")), labels),
            Some(("BlackHole 2ch", "bh2"))
        );
        // Matched against the id too, ignoring case.
        assert_eq!(
            best_match(DEVICES, &named("blackhole", Some("BH2")), labels),
            Some(("BlackHole 2ch", "bh2"))
        );
        // The first preferred match wins when several are preferred.
        let both = [("BlackHole 2ch A", "a"), ("BlackHole 2ch B", "b")];
        assert_eq!(
            best_match(both, &named("BlackHole", Some("2ch")), labels),
            Some(("BlackHole 2ch A", "a"))
        );
    }

    #[test]
    fn a_preference_never_widens_the_pattern() {
        // "Speakers" contains "spk" but not the pattern.
        assert_eq!(
            best_match(DEVICES, &named("BlackHole", Some("spk")), labels),
            Some(("BlackHole 16ch", "bh16"))
        );
        assert_eq!(
            best_match(DEVICES, &named("cable", Some("2ch")), labels),
            None
        );
    }

    #[test]
    fn an_unmatched_or_blank_preference_falls_back_to_the_first_match() {
        for prefer in ["64ch", "", "  "] {
            assert_eq!(
                best_match(DEVICES, &named("BlackHole", Some(prefer)), labels),
                Some(("BlackHole 16ch", "bh16")),
                "{prefer:?}"
            );
        }
    }

    #[test]
    fn a_blank_pattern_matches_nothing_even_with_a_preference() {
        for pattern in ["", "   "] {
            assert_eq!(best_match(DEVICES, &named(pattern, None), labels), None);
            assert_eq!(
                best_match(DEVICES, &named(pattern, Some("2ch")), labels),
                None
            );
        }
    }

    #[test]
    fn output_targets_map_to_roles() {
        let monitor = CpalOutputFactory::monitor();
        assert_eq!(monitor.role(), StreamRole::Monitor);
        assert_eq!(monitor.target(), &OutputTarget::Default);
        let mic = CpalOutputFactory::mic_sink("BlackHole", Some("2ch".into()), None);
        assert_eq!(mic.role(), StreamRole::MicSink);
        assert_eq!(
            mic.target(),
            &OutputTarget::Named {
                pattern: "BlackHole".into(),
                prefer: Some("2ch".into()),
                uid: None,
            }
        );
        let driver = CpalOutputFactory::mic_sink("Sound-Babound Mic", None, Some("UID".into()));
        assert_eq!(driver.role(), StreamRole::MicSink);
        assert_eq!(
            driver.target(),
            &OutputTarget::Named {
                pattern: "Sound-Babound Mic".into(),
                prefer: None,
                uid: Some("UID".into()),
            }
        );
    }

    /// Outputs where a lookalike of the driver's device, with another UID,
    /// is enumerated before the real one.
    const LOOKALIKES: [(&str, &str); 3] = [
        ("Speakers", "spk"),
        ("Sound-Babound Mic", "SomeoneElse_Device_UID"),
        ("Sound-Babound Mic", "SoundBaboundMic_Device_UID"),
    ];

    fn by_uid(uid: &str) -> MatchTarget<'_> {
        MatchTarget {
            pattern: "Sound-Babound Mic",
            prefer: None,
            uid: Some(uid),
        }
    }

    #[test]
    fn a_uid_takes_exactly_its_device_whatever_comes_first() {
        assert_eq!(
            best_match(LOOKALIKES, &by_uid("SoundBaboundMic_Device_UID"), labels),
            Some(("Sound-Babound Mic", "SoundBaboundMic_Device_UID"))
        );
        // The name pattern alone would take the lookalike.
        assert_eq!(
            best_match(LOOKALIKES, &named("Sound-Babound Mic", None), labels),
            Some(("Sound-Babound Mic", "SomeoneElse_Device_UID"))
        );
    }

    #[test]
    fn a_uid_ignores_the_pattern_and_the_preference() {
        // The pattern and the preference name other devices: the uid wins.
        let target = MatchTarget {
            pattern: "Speakers",
            prefer: Some("spk"),
            uid: Some("SoundBaboundMic_Device_UID"),
        };
        assert_eq!(
            best_match(LOOKALIKES, &target, labels),
            Some(("Sound-Babound Mic", "SoundBaboundMic_Device_UID"))
        );
        // A blank pattern does not stop a uid match.
        let blank = MatchTarget {
            pattern: "",
            prefer: None,
            uid: Some("SoundBaboundMic_Device_UID"),
        };
        assert!(best_match(LOOKALIKES, &blank, labels).is_some());
    }

    #[test]
    fn an_unmatched_uid_finds_nothing_even_when_names_match() {
        let without = &LOOKALIKES[..2];
        assert_eq!(
            best_match(
                without.iter().copied(),
                &by_uid("SoundBaboundMic_Device_UID"),
                labels
            ),
            None
        );
        // Exactly equal: no substring, no other case, no full id.
        for uid in [
            "SoundBaboundMic",
            "soundbaboundmic_device_uid",
            "host:SoundBaboundMic_Device_UID",
            "",
            "  ",
        ] {
            assert_eq!(
                best_match(LOOKALIKES, &by_uid(uid), labels),
                None,
                "{uid:?}"
            );
        }
        // A device without a backend id never matches a uid.
        let no_id = |device: &(&str, &str)| DeviceLabels {
            name: device.0.into(),
            id: None,
            uid: None,
        };
        assert_eq!(
            best_match(LOOKALIKES, &by_uid("SoundBaboundMic_Device_UID"), no_id),
            None
        );
    }

    /// Needs real devices: `cargo test -p babound-engine -- --ignored`.
    ///
    /// Builds the monitor and, when `BABOUND_MIC_DEVICE` or the platform's
    /// default virtual device pattern resolves, the mic sink and the
    /// capture. It plays nothing: both mixers have no voices and no
    /// passthrough, and nothing reads the captured audio.
    #[test]
    #[ignore = "needs real audio devices"]
    fn smoke_builds_real_streams() {
        let mut monitor = CpalOutputFactory::monitor();
        let shared = Arc::new(MixerShared::new());
        let mixer = Arc::new(Mutex::new(Mixer::new(Arc::clone(&shared))));
        let (tx, _rx) = mpsc::channel();
        let (sink, info) = monitor.build(Arc::clone(&mixer), tx.clone()).unwrap();
        assert!(info.sample_rate > 0);
        assert!(info.channels > 0);
        assert_eq!(monitor.current_identity(), Some(info.identity.clone()));
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            shared.callback_heartbeat() > 0,
            "monitor callback is running"
        );

        let pattern = std::env::var("BABOUND_MIC_DEVICE")
            .unwrap_or_else(|_| crate::platform::SMOKE_MIC_PATTERN.to_string());
        let mut mic = CpalOutputFactory::mic_sink(pattern.clone(), None, None);
        let Ok(probe) = mic.probe() else {
            eprintln!("no output device matches {pattern:?}; mic streams skipped");
            return;
        };
        let mic_shared = Arc::new(MixerShared::new());
        let mic_mixer = Arc::new(Mutex::new(Mixer::new(Arc::clone(&mic_shared))));
        let (mic_sink, mic_info) = mic.build(mic_mixer, tx.clone()).unwrap();
        assert_eq!(mic_info, probe);
        assert_ne!(
            mic_info.identity, info.identity,
            "mic sink is not the monitor"
        );
        assert_eq!(mic.current_identity(), Some(mic_info.identity.clone()));

        let mut capture = crate::capture::CpalCaptureFactory::new(vec![pattern]);
        let capture_probe = capture.probe().input.unwrap();
        let passthrough = Arc::new(crate::passthrough::PassthroughShared::new());
        let (capture_stream, capture_info) = capture.build(Arc::clone(&passthrough), tx).unwrap();
        assert_eq!(capture_info, capture_probe);
        assert!(capture_info.sample_rate > 0);
        assert!(capture_info.channels > 0);
        assert_eq!(passthrough.capture_rate(), capture_info.sample_rate);
        assert_eq!(
            capture.current_identity(),
            Some(capture_info.identity.clone())
        );
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            mic_shared.callback_heartbeat() > 0,
            "mic sink callback is running"
        );
        assert!(passthrough.heartbeat() > 0, "capture callback is running");

        drop(capture_stream);
        drop(mic_sink);
        drop(sink);
    }
}
