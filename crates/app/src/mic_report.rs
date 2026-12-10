//! The virtual mic status report: what `mic-check` prints and the main
//! window shows. It reads the `[mic]` table without creating the config
//! file, resolves the devices without opening a stream and formats the
//! result as text.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use babound_engine::{BuildError, MicProbe, MicSettings, StreamInfo, probe_mic};

use crate::actions::settings_for;
use crate::config::{ConfigNote, DEFAULT_MASTER_GAIN, MicConfig, RawConfig};
use crate::hotkeys::{resolve_master_gain, resolve_mic};
use crate::lang::Lang;
use crate::platform::{self, MicrophoneAccess};
use crate::text::{Text, build_error_text};

/// The status of the virtual mic with the config file at `path`, for the
/// main window's report refresher: the `[mic]` table (read without
/// creating the file), the microphone permission and the devices the mic
/// path would open. It opens no stream, and it probes the devices even with
/// the mic off, so the setup can be checked before turning it on.
pub fn status_check(path: &Path) -> MicCheck {
    let (mic, notes) = mic_config_at(path);
    check_with(
        Some(path.to_path_buf()),
        mic,
        notes,
        platform::microphone_access(),
        probe_mic,
    )
}

/// Builds the check of `mic` (from the config file at `config`, with
/// `notes`) under `access`: `probe` resolves the mic settings `mic` would
/// use, whether or not it is enabled, with the capture only when `access`
/// allows it.
pub fn check_with(
    config: Option<PathBuf>,
    mic: MicConfig,
    notes: Vec<ConfigNote>,
    access: MicrophoneAccess,
    probe: impl FnOnce(&MicSettings) -> MicProbe,
) -> MicCheck {
    let settings = settings_for(&mic, access.allows_capture());
    MicCheck {
        config,
        notes,
        probe: probe(&settings),
        device_uid: mic.device_uid(),
        mic,
        access,
    }
}

/// Reads the `[mic]` table of the config file at `path` without creating
/// it. A missing, unreadable or malformed file means the defaults (mic off),
/// with a note saying so; resolve warnings (clamped gains, a blank device)
/// are notes too.
pub fn mic_config_at(path: &Path) -> (MicConfig, Vec<ConfigNote>) {
    match raw_config_at(path) {
        Ok(raw) => {
            let mut notes = Vec::new();
            let mic = resolve_mic(&raw.mic, &mut notes);
            (mic, notes)
        }
        Err(note) => (MicConfig::default(), vec![note]),
    }
}

/// What a headless `play` reads from the config: the master gain and the
/// `[mic]` table.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayConfig {
    /// The resolved top-level `master_gain`.
    pub master_gain: f32,
    /// The resolved `[mic]` table.
    pub mic: MicConfig,
}

impl Default for PlayConfig {
    /// What `play` uses without a usable config file: the template's master
    /// gain and the mic off.
    fn default() -> PlayConfig {
        PlayConfig {
            master_gain: DEFAULT_MASTER_GAIN,
            mic: MicConfig::default(),
        }
    }
}

/// Reads the play config of the config file at `path` without creating it,
/// through the same read as [`mic_config_at`]: a missing, unreadable or
/// malformed file means [`PlayConfig::default`], with a note saying so;
/// resolve warnings (clamped gains, a blank device) are notes too.
pub fn play_config_at(path: &Path) -> (PlayConfig, Vec<ConfigNote>) {
    match raw_config_at(path) {
        Ok(raw) => {
            let mut notes = Vec::new();
            let master_gain = resolve_master_gain(raw.master_gain, &mut notes);
            let mic = resolve_mic(&raw.mic, &mut notes);
            (PlayConfig { master_gain, mic }, notes)
        }
        Err(note) => (PlayConfig::default(), vec![note]),
    }
}

/// Reads and parses the config file at `path` without creating it. A
/// missing, unreadable or malformed file is the note saying why the
/// defaults apply.
fn raw_config_at(path: &Path) -> Result<RawConfig, ConfigNote> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(ConfigNote::NoFile {
                path: path.to_owned(),
            });
        }
        Err(err) => {
            return Err(ConfigNote::Unreadable {
                path: path.to_owned(),
                detail: err.to_string(),
            });
        }
    };
    crate::config::parse_at(path, &text).map_err(ConfigNote::Malformed)
}

/// Everything `mic-check` and the main window report on.
#[derive(Debug)]
pub struct MicCheck {
    /// The config file, when its path could be determined.
    pub config: Option<PathBuf>,
    /// Why the config fell back or was adjusted.
    pub notes: Vec<ConfigNote>,
    /// The resolved `[mic]` table.
    pub mic: MicConfig,
    /// The exact device UID the virtual device is found by, which replaces
    /// the pattern ([`MicConfig::device_uid`]: the implicit macOS target).
    pub device_uid: Option<&'static str>,
    /// The OS microphone permission.
    pub access: MicrophoneAccess,
    /// What the mic path would open.
    pub probe: MicProbe,
}

/// The `mic-check` report, also shown by the main window.
#[derive(Debug, PartialEq, Eq)]
pub struct MicReport {
    /// The report, one item per line.
    pub text: String,
    /// Whether the virtual mic can work: the virtual device is found and the
    /// microphone can be captured.
    pub available: bool,
}

/// Formats the `mic-check` report in `lang`. Pure. `missing_hint` is the
/// platform's advice for a virtual device that is not found. The app's own
/// words are rendered through the catalogue; the paths, the config values,
/// the real device names and the backend's detail are shown as they are.
/// `mic-check` renders it in English.
pub fn format_mic_check(check: &MicCheck, missing_hint: Text, lang: Lang) -> MicReport {
    let mut text = String::new();
    let mut problems: Vec<Text> = Vec::new();
    let mut line = |indent: &str, item: Text| {
        text.push_str(indent);
        text.push_str(&item.render(lang));
        text.push('\n');
    };

    line(
        "",
        match &check.config {
            Some(path) => Text::ReportConfigFile {
                path: path.display().to_string(),
            },
            None => Text::ReportConfigUnknown,
        },
    );
    for note in &check.notes {
        line(
            "  ",
            Text::ReportNote {
                note: Box::new(note.text()),
            },
        );
    }
    line(
        "",
        if check.mic.enabled {
            Text::ReportMicOn
        } else {
            Text::ReportMicOff
        },
    );

    let pattern = &check.mic.virtual_device;
    line(
        "",
        match (check.device_uid, &check.mic.device_prefer) {
            (Some(uid), _) => Text::ReportDeviceId {
                uid: uid.to_owned(),
            },
            (None, Some(prefer)) => Text::ReportDevicePatternPreferring {
                pattern: pattern.clone(),
                prefer: prefer.clone(),
            },
            (None, None) => Text::ReportDevicePattern {
                pattern: pattern.clone(),
            },
        },
    );
    line(
        "",
        match &check.probe.sink {
            Ok(info) => Text::ReportDevice {
                device: Box::new(describe(info)),
            },
            Err(BuildError::DeviceNotFound(_)) => {
                let hint = Box::new(missing_hint);
                problems.push(match check.device_uid {
                    Some(uid) => Text::ProblemNoDeviceWithId {
                        uid: uid.to_owned(),
                        hint,
                    },
                    None => Text::ProblemNoDeviceMatches {
                        pattern: pattern.clone(),
                        hint,
                    },
                });
                Text::ReportDeviceNotFound
            }
            Err(err) => {
                let error = Box::new(build_error_text(err));
                problems.push(Text::ProblemCannotOpenDevice {
                    error: error.clone(),
                });
                Text::ReportDeviceError { error }
            }
        },
    );

    line(
        "",
        match &check.probe.capture {
            None => Text::ReportInputNotOpened,
            Some(Ok(info)) => {
                let input = Box::new(describe(info));
                match &check.probe.excluded_default {
                    Some(default) => Text::ReportInputFallback {
                        input,
                        default: default.clone(),
                    },
                    None => Text::ReportInput { input },
                }
            }
            Some(Err(BuildError::FeedbackExcluded(default))) => {
                problems.push(Text::ProblemDefaultIsVirtual {
                    default: default.clone(),
                });
                Text::ReportInputExcluded {
                    default: default.clone(),
                }
            }
            Some(Err(BuildError::NoDevice)) => {
                problems.push(Text::ProblemNoInputDevice);
                Text::ReportInputNone
            }
            Some(Err(err)) => {
                let error = Box::new(build_error_text(err));
                problems.push(Text::ProblemCannotOpenMicrophone {
                    error: error.clone(),
                });
                Text::ReportInputError { error }
            }
        },
    );

    line(
        "",
        Text::ReportPermission {
            access: Box::new(access_text(check.access)),
        },
    );
    if check.access == MicrophoneAccess::Denied {
        problems.push(Text::ProblemAccessDenied);
    }

    let available = problems.is_empty();
    line(
        "",
        if available {
            Text::ReportAvailable
        } else if check.probe.sink.is_ok() {
            Text::ReportSoundsOnly
        } else {
            Text::ReportUnavailable
        },
    );
    for problem in problems {
        line("  - ", problem);
    }
    MicReport { text, available }
}

/// A device and its default format, for the report: `Hz` and `ch` in
/// English, `Гц` and `кан.` in Russian, the device's name as it is.
pub fn describe(info: &StreamInfo) -> Text {
    Text::StreamDescription {
        name: info.device_name.clone(),
        rate: info.sample_rate as usize,
        channels: usize::from(info.channels),
        format: info.sample_format.clone(),
    }
}

/// The microphone permission, for the report.
pub fn access_text(access: MicrophoneAccess) -> Text {
    match access {
        MicrophoneAccess::Granted => Text::AccessGranted,
        MicrophoneAccess::Denied => Text::AccessDenied,
        MicrophoneAccess::Undetermined => Text::AccessUndetermined,
        MicrophoneAccess::Unknown => Text::AccessUnknown,
    }
}

/// How long the report waits after a probe ends before it asks for the next
/// one.
pub const REPORT_INTERVAL: Duration = Duration::from_secs(1);

/// When the main window's full mic report asks for a fresh probe. Pure.
///
/// A probe is requested only while the report is shown, nothing is in
/// flight and [`REPORT_INTERVAL`] has passed since the last one ended (the
/// first after showing it is due at once). At most one probe is ever in
/// flight, also across hide and reopen: a probe blocked on a sound server
/// that stopped answering holds every later request back until it ends.
/// Each request gets an id; a result whose id predates a hide or an
/// [`invalidate`](ReportRefresher::invalidate) is stale and not shown.
#[derive(Debug, Default)]
pub struct ReportRefresher {
    /// Whether the report is shown.
    shown: bool,
    /// The id of the probe in flight.
    in_flight: Option<u64>,
    /// The id the next request gets.
    next_id: u64,
    /// The first id whose result is still current.
    valid_from: u64,
    /// When the last probe ended; `None` makes the next one due at once.
    last_done: Option<Instant>,
}

impl ReportRefresher {
    pub fn new() -> ReportRefresher {
        ReportRefresher::default()
    }

    /// The report is shown: the next probe is due at once (once nothing is
    /// in flight).
    pub fn show(&mut self) {
        if !self.shown {
            self.shown = true;
            self.last_done = None;
        }
    }

    /// The report is hidden (its panel collapsed, or the window gone): no
    /// probe is requested, and the result of one requested before is
    /// dropped. A probe in flight stays in flight until it ends.
    pub fn hide(&mut self) {
        self.shown = false;
        self.valid_from = self.next_id;
    }

    /// Whether the report is shown.
    pub fn shown(&self) -> bool {
        self.shown
    }

    /// The config changed: the result of a probe requested before is stale,
    /// and the next probe is due at once.
    pub fn invalidate(&mut self) {
        self.valid_from = self.next_id;
        self.last_done = None;
    }

    /// Whether a probe is in flight.
    #[cfg(test)]
    pub fn in_flight(&self) -> bool {
        self.in_flight.is_some()
    }

    /// When the next probe is due: `None` while hidden or while one is in
    /// flight (its result wakes the loop).
    pub fn next_due(&self, now: Instant) -> Option<Instant> {
        if !self.shown || self.in_flight.is_some() {
            return None;
        }
        Some(self.last_done.map_or(now, |done| done + REPORT_INTERVAL))
    }

    /// The id of a probe to request now, if one is due; it is then in
    /// flight.
    pub fn poll(&mut self, now: Instant) -> Option<u64> {
        if self.next_due(now)? > now {
            return None;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.in_flight = Some(id);
        Some(id)
    }

    /// The probe `id` ended at `now`: whether its result is current and
    /// shown. Ending the probe in flight lets the next one start: after the
    /// interval if its result was shown, at once if it was stale. An unknown
    /// id changes nothing.
    pub fn finished(&mut self, id: u64, now: Instant) -> bool {
        if self.in_flight != Some(id) {
            return false;
        }
        self.in_flight = None;
        let current = self.shown && id >= self.valid_from;
        if current {
            self.last_done = Some(now);
        }
        current
    }
}

/// A probe's result, tagged with the id [`ReportRefresher::poll`] gave it.
#[derive(Debug)]
pub struct ProbeResult {
    pub id: u64,
    pub check: MicCheck,
}

/// The one long-lived thread that runs the report's probes
/// ([`status_check`] in the app) off the UI thread, in request order.
///
/// Dropping it closes the request channel: the thread ends after the probe
/// it runs, if any. It is never joined, since a probe can block on a sound
/// server that stopped answering.
pub struct ProbeWorker {
    requests: mpsc::Sender<(u64, PathBuf)>,
}

impl ProbeWorker {
    /// Starts the thread: each request runs `probe` on its config path and
    /// hands the result to `deliver` (in the app, a loop event).
    pub fn spawn(
        probe: impl Fn(&Path) -> MicCheck + Send + 'static,
        deliver: impl Fn(ProbeResult) + Send + 'static,
    ) -> io::Result<ProbeWorker> {
        let (requests, received) = mpsc::channel::<(u64, PathBuf)>();
        thread::Builder::new()
            .name("mic-report-probe".to_string())
            .spawn(move || {
                for (id, path) in received {
                    deliver(ProbeResult {
                        id,
                        check: probe(&path),
                    });
                }
            })?;
        Ok(ProbeWorker { requests })
    }

    /// Queues the probe `id` of the config file at `path`. False if the
    /// thread is gone (a probe panicked).
    pub fn request(&self, id: u64, path: PathBuf) -> bool {
        self.requests.send((id, path)).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    use crate::test_support::TempDir;

    #[test]
    fn mic_config_of_a_missing_file_is_the_default_with_a_note() {
        let dir = TempDir::new("mic-config-missing");
        let path = dir.path().join("config.toml");
        let (mic, notes) = mic_config_at(&path);
        assert_eq!(mic, MicConfig::default());
        assert_eq!(notes.len(), 1);
        assert!(notes[0].to_string().contains("no config file"), "{notes:?}");
        // Reading it does not create it.
        assert!(!path.exists());
    }

    #[test]
    fn mic_config_of_a_malformed_file_is_the_default_with_a_note() {
        let dir = TempDir::new("mic-config-malformed");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[mic\nenabled = true\n").unwrap();
        let (mic, notes) = mic_config_at(&path);
        assert_eq!(mic, MicConfig::default());
        assert_eq!(notes.len(), 1);
        assert!(notes[0].to_string().contains("malformed"), "{notes:?}");
    }

    #[test]
    fn mic_config_reads_the_mic_table() {
        let dir = TempDir::new("mic-config-valid");
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[mic]\nenabled = true\nvirtual_device = \"My Cable\"\nmic_gain = 0.5\n",
        )
        .unwrap();
        let (mic, notes) = mic_config_at(&path);
        assert!(notes.is_empty(), "{notes:?}");
        assert!(mic.enabled);
        assert_eq!(mic.virtual_device, "My Cable");
        assert_eq!((mic.sound_gain, mic.mic_gain), (1.0, 0.5));
    }

    #[test]
    fn mic_config_resolve_warnings_are_notes() {
        let dir = TempDir::new("mic-config-warn");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[mic]\nvirtual_device = \"  \"\n").unwrap();
        let (mic, notes) = mic_config_at(&path);
        assert_eq!(mic.virtual_device, platform::default_virtual_device());
        assert_eq!(notes.len(), 1);
        assert!(notes[0].to_string().contains("virtual_device"), "{notes:?}");
    }

    #[test]
    fn play_config_of_a_missing_file_is_the_default_and_creates_nothing() {
        let dir = TempDir::new("play-config-missing");
        let path = dir.path().join("config.toml");
        let (config, notes) = play_config_at(&path);
        assert_eq!(config, PlayConfig::default());
        assert_eq!(config.master_gain, 0.5);
        assert_eq!(config.mic, MicConfig::default());
        assert_eq!(notes.len(), 1);
        assert!(notes[0].to_string().contains("no config file"), "{notes:?}");
        assert!(!path.exists());
    }

    #[test]
    fn play_config_of_a_malformed_file_is_the_default_with_a_note() {
        let dir = TempDir::new("play-config-malformed");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "master_gain = 0.8\n[mic\n").unwrap();
        let (config, notes) = play_config_at(&path);
        assert_eq!(config.master_gain, 0.5);
        assert_eq!(config.mic, MicConfig::default());
        assert_eq!(notes.len(), 1);
        assert!(notes[0].to_string().contains("malformed"), "{notes:?}");
    }

    #[test]
    fn play_config_reads_the_master_gain_and_the_mic_table() {
        let dir = TempDir::new("play-config-valid");
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "master_gain = 0.8\n\n[mic]\nenabled = true\nsound_gain = 0.7\n",
        )
        .unwrap();
        let (config, notes) = play_config_at(&path);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(config.master_gain, 0.8);
        assert!(config.mic.enabled);
        assert_eq!(config.mic.sound_gain, 0.7);
        assert_eq!(config.mic, mic_config_at(&path).0);
    }

    #[test]
    fn play_config_without_the_key_is_the_default_master_gain() {
        let dir = TempDir::new("play-config-no-key");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[mic]\nenabled = false\n").unwrap();
        let (config, notes) = play_config_at(&path);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(config.master_gain, DEFAULT_MASTER_GAIN);
    }

    #[test]
    fn play_config_clamps_the_master_gain_with_a_note() {
        let dir = TempDir::new("play-config-clamp");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "master_gain = 9.0\n").unwrap();
        let (config, notes) = play_config_at(&path);
        assert_eq!(config.master_gain, crate::hotkeys::MAX_GAIN);
        assert_eq!(notes.len(), 1);
        assert!(notes[0].to_string().contains("master_gain"), "{notes:?}");
        // The mic check reads only the mic table: no note for the master gain.
        assert!(mic_config_at(&path).1.is_empty());
    }

    /// The platform's advice for a missing device, as the report shows it.
    fn hint() -> Text {
        platform::virtual_device_missing_hint()
    }

    fn info(name: &str, rate: u32, channels: u16) -> StreamInfo {
        StreamInfo {
            identity: babound_engine::DeviceIdentity::new(name),
            device_name: name.into(),
            sample_rate: rate,
            channels,
            sample_format: "f32".to_string(),
        }
    }

    fn check(probe: MicProbe, access: MicrophoneAccess) -> MicCheck {
        MicCheck {
            config: Some(PathBuf::from("/cfg/config.toml")),
            notes: Vec::new(),
            mic: MicConfig {
                enabled: true,
                virtual_device: "BlackHole".to_string(),
                device_prefer: None,
                ..MicConfig::default()
            },
            device_uid: None,
            access,
            probe,
        }
    }

    fn found() -> MicProbe {
        MicProbe {
            sink: Ok(info("BlackHole 2ch", 48_000, 2)),
            capture: Some(Ok(info("Built-in Microphone", 44_100, 1))),
            excluded_default: None,
        }
    }

    #[test]
    fn report_of_a_working_setup() {
        let report = format_mic_check(&check(found(), MicrophoneAccess::Granted), hint(), Lang::En);
        assert!(report.available, "{}", report.text);
        let text = &report.text;
        assert!(text.contains("Config file: /cfg/config.toml"), "{text}");
        assert!(text.contains("Mic to call: on"), "{text}");
        assert!(text.contains("pattern: \"BlackHole\""), "{text}");
        assert!(
            text.contains("Virtual device: BlackHole 2ch (48000 Hz, 2 ch, f32)"),
            "{text}"
        );
        assert!(
            text.contains("Microphone input: Built-in Microphone (44100 Hz, 1 ch, f32)\n"),
            "{text}"
        );
        assert!(text.contains("Microphone permission: granted"), "{text}");
        assert!(text.contains("Virtual mic: available"), "{text}");
        assert!(!text.contains("  - "), "{text}");
    }

    #[test]
    fn the_pattern_line_names_the_preference() {
        let mut preferring = check(found(), MicrophoneAccess::Granted);
        preferring.mic.device_prefer = Some("2ch".into());
        let text = format_mic_check(&preferring, hint(), Lang::En).text;
        assert!(
            text.contains("Virtual device pattern: \"BlackHole\" (prefers a \"2ch\" device)\n"),
            "{text}"
        );

        let text =
            format_mic_check(&check(found(), MicrophoneAccess::Granted), hint(), Lang::En).text;
        assert!(
            text.contains("Virtual device pattern: \"BlackHole\"\n"),
            "{text}"
        );
    }

    #[test]
    fn report_of_a_missing_virtual_device() {
        let probe = MicProbe {
            sink: Err(BuildError::DeviceNotFound("BlackHole".into())),
            ..found()
        };
        let report = format_mic_check(&check(probe, MicrophoneAccess::Granted), hint(), Lang::En);
        assert!(!report.available);
        let text = &report.text;
        assert!(text.contains("Virtual device: not found"), "{text}");
        assert!(text.contains("Virtual mic: unavailable"), "{text}");
        assert!(
            text.contains(&format!(
                "  - no output device matches \"BlackHole\": {}",
                hint().render(Lang::En)
            )),
            "{text}"
        );
    }

    #[test]
    fn the_implicit_target_is_reported_by_its_id() {
        let mut by_uid = check(
            MicProbe {
                sink: Err(BuildError::DeviceNotFound("Sound-Babound Mic".into())),
                ..found()
            },
            MicrophoneAccess::Granted,
        );
        by_uid.mic.virtual_device = "Sound-Babound Mic".into();
        by_uid.device_uid = Some("SoundBaboundMic_Device_UID");
        let text = format_mic_check(&by_uid, hint(), Lang::En).text;
        assert!(
            text.contains("Virtual device ID: \"SoundBaboundMic_Device_UID\"\n"),
            "{text}"
        );
        assert!(!text.contains("Virtual device pattern"), "{text}");
        assert!(
            text.contains(&format!(
                "  - no output device has the ID \"SoundBaboundMic_Device_UID\": {}",
                hint().render(Lang::En)
            )),
            "{text}"
        );
    }

    #[test]
    fn a_check_takes_the_uid_of_the_mic_table() {
        let implicit = MicConfig::default();
        let check = check_with(
            None,
            implicit.clone(),
            Vec::new(),
            MicrophoneAccess::Granted,
            |_| found(),
        );
        assert_eq!(check.device_uid, implicit.device_uid());
        let explicit = MicConfig {
            device_explicit: true,
            ..MicConfig::default()
        };
        let check = check_with(
            None,
            explicit,
            Vec::new(),
            MicrophoneAccess::Granted,
            |_| found(),
        );
        assert_eq!(check.device_uid, None);
    }

    #[test]
    fn report_of_another_virtual_device_error() {
        let probe = MicProbe {
            sink: Err(BuildError::Backend("device busy".into())),
            ..found()
        };
        let report = format_mic_check(&check(probe, MicrophoneAccess::Granted), hint(), Lang::En);
        assert!(!report.available);
        assert!(report.text.contains("device busy"), "{}", report.text);
        assert!(report.text.contains("Virtual mic: unavailable"));
    }

    #[test]
    fn report_of_a_fallback_from_the_excluded_default_input() {
        let probe = MicProbe {
            excluded_default: Some("Sound-Babound Mic".into()),
            ..found()
        };
        let report = format_mic_check(&check(probe, MicrophoneAccess::Granted), hint(), Lang::En);
        assert!(report.available, "{}", report.text);
        assert!(
            report.text.contains(
                "Microphone input: Built-in Microphone (44100 Hz, 1 ch, f32), instead of \
                 the default input \"Sound-Babound Mic\", which is the virtual mic"
            ),
            "{}",
            report.text
        );
    }

    #[test]
    fn report_of_an_excluded_default_input_with_no_fallback() {
        let probe = MicProbe {
            capture: Some(Err(BuildError::FeedbackExcluded("BlackHole 2ch".into()))),
            excluded_default: Some("BlackHole 2ch".into()),
            ..found()
        };
        let report = format_mic_check(&check(probe, MicrophoneAccess::Granted), hint(), Lang::En);
        assert!(!report.available);
        let text = &report.text;
        assert!(
            text.contains("Microphone input: none (the default input \"BlackHole 2ch\""),
            "{text}"
        );
        assert!(
            text.contains(
                "the virtual mic; the tray's capture stays on the last physical input it used, \
                 if there was one)\n"
            ),
            "{text}"
        );
        assert!(text.contains("choose your microphone"), "{text}");
        // The virtual device itself works: the call still hears the sounds.
        assert!(text.contains("Virtual mic: sounds only"), "{text}");
    }

    #[test]
    fn report_of_no_microphone() {
        let probe = MicProbe {
            capture: Some(Err(BuildError::NoDevice)),
            ..found()
        };
        let report = format_mic_check(&check(probe, MicrophoneAccess::Granted), hint(), Lang::En);
        assert!(!report.available);
        assert!(report.text.contains("no microphone input device"));
    }

    #[test]
    fn report_of_a_denied_permission() {
        let probe = MicProbe {
            capture: None,
            ..found()
        };
        let report = format_mic_check(&check(probe, MicrophoneAccess::Denied), hint(), Lang::En);
        assert!(!report.available);
        let text = &report.text;
        assert!(text.contains("Microphone permission: denied"), "{text}");
        assert!(
            text.contains("Microphone input: not opened (microphone access denied)"),
            "{text}"
        );
        assert!(text.contains("Privacy & Security > Microphone"), "{text}");
        assert!(text.contains("Virtual mic: sounds only"), "{text}");
    }

    #[test]
    fn report_of_an_undetermined_permission_is_available() {
        let report = format_mic_check(
            &check(found(), MicrophoneAccess::Undetermined),
            hint(),
            Lang::En,
        );
        assert!(report.available);
        assert!(report.text.contains("not asked yet"), "{}", report.text);
    }

    #[test]
    fn report_of_a_disabled_mic_still_checks_the_devices() {
        let mut check = check(found(), MicrophoneAccess::Granted);
        check.mic.enabled = false;
        check.config = None;
        check.notes = vec![ConfigNote::NoFile {
            path: PathBuf::from("/x"),
        }];
        let report = format_mic_check(&check, hint(), Lang::En);
        assert!(report.available);
        let text = &report.text;
        assert!(text.contains("Config file: unknown"), "{text}");
        assert!(text.contains("  note: no config file at /x"), "{text}");
        assert!(text.contains("Mic to call: off"), "{text}");
        assert!(text.contains("Virtual device: BlackHole 2ch"), "{text}");
    }

    #[test]
    fn report_of_another_capture_error() {
        let probe = MicProbe {
            capture: Some(Err(BuildError::Backend("input busy".into()))),
            ..found()
        };
        let report = format_mic_check(&check(probe, MicrophoneAccess::Granted), hint(), Lang::En);
        assert!(!report.available);
        let text = &report.text;
        assert!(
            text.contains("Microphone input: error (") && text.contains("input busy"),
            "{text}"
        );
        assert!(text.contains("  - cannot open the microphone: "), "{text}");
        assert!(text.contains("Virtual mic: sounds only"), "{text}");
    }

    #[test]
    fn report_names_every_permission() {
        for (access, shown, available) in [
            (MicrophoneAccess::Granted, "granted", true),
            (MicrophoneAccess::Denied, "denied", false),
            (
                MicrophoneAccess::Undetermined,
                "not asked yet (the first capture asks)",
                true,
            ),
            (
                MicrophoneAccess::Unknown,
                "unknown (readable from macOS 14); the capture is tried",
                true,
            ),
        ] {
            let report = format_mic_check(&check(found(), access), hint(), Lang::En);
            assert!(
                report
                    .text
                    .contains(&format!("Microphone permission: {shown}\n")),
                "{access:?}: {}",
                report.text
            );
            assert_eq!(report.available, available, "{access:?}: {}", report.text);
        }
    }

    #[test]
    fn a_check_probes_the_settings_of_the_mic_table() {
        let mic = MicConfig {
            enabled: false,
            virtual_device: "My Cable".to_string(),
            device_prefer: Some("2ch".to_string()),
            ..MicConfig::default()
        };
        let seen = RefCell::new(None);
        let check = check_with(
            Some(PathBuf::from("/cfg/config.toml")),
            mic.clone(),
            vec![ConfigNote::CannotLocate {
                detail: "a note".to_string(),
            }],
            MicrophoneAccess::Granted,
            |settings| {
                *seen.borrow_mut() = Some(settings.clone());
                found()
            },
        );
        // A disabled mic is probed too, with the configured pattern.
        let settings = seen.into_inner().unwrap();
        assert_eq!(settings, settings_for(&mic, true));
        assert!(settings.capture);
        assert_eq!(check.config, Some(PathBuf::from("/cfg/config.toml")));
        assert_eq!(
            check.notes,
            vec![ConfigNote::CannotLocate {
                detail: "a note".to_string(),
            }]
        );
        assert_eq!(check.mic, mic);
        assert_eq!(check.access, MicrophoneAccess::Granted);
        assert!(check.probe.sink.is_ok());
    }

    #[test]
    fn a_check_under_a_denied_permission_probes_no_capture() {
        let seen = RefCell::new(None);
        let check = check_with(
            None,
            MicConfig::default(),
            Vec::new(),
            MicrophoneAccess::Denied,
            |settings| {
                *seen.borrow_mut() = Some(settings.capture);
                MicProbe {
                    capture: None,
                    ..found()
                }
            },
        );
        assert_eq!(seen.into_inner(), Some(false));
        let report = format_mic_check(&check, hint(), Lang::En);
        assert!(
            report.text.contains("Config file: unknown"),
            "{}",
            report.text
        );
        assert!(
            report
                .text
                .contains("Microphone input: not opened (microphone access denied)"),
            "{}",
            report.text
        );
    }

    #[test]
    fn a_check_of_a_file_reads_its_mic_table() {
        let dir = TempDir::new("mic-report-check");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[mic]\nenabled = true\nvirtual_device = \"Cable\"\n").unwrap();
        let (mic, notes) = mic_config_at(&path);
        let check = check_with(
            Some(path.clone()),
            mic,
            notes,
            MicrophoneAccess::Granted,
            |_| found(),
        );
        let report = format_mic_check(&check, hint(), Lang::En);
        assert!(report.available, "{}", report.text);
        assert!(report.text.contains("Mic to call: on"), "{}", report.text);
        assert!(
            report.text.contains("Virtual device pattern: \"Cable\""),
            "{}",
            report.text
        );
    }

    #[test]
    fn the_refresher_probes_only_while_shown_and_every_interval() {
        let start = Instant::now();
        let mut refresher = ReportRefresher::new();
        // Hidden: nothing is due.
        assert_eq!(refresher.next_due(start), None);
        assert_eq!(refresher.poll(start), None);

        refresher.show();
        assert!(refresher.shown());
        assert_eq!(refresher.next_due(start), Some(start));
        let first = refresher.poll(start).unwrap();
        assert!(refresher.in_flight());
        assert_eq!(refresher.next_due(start), None);
        assert_eq!(refresher.poll(start), None);

        // The result is shown; the next probe waits out the interval from
        // its end.
        let done = start + Duration::from_millis(300);
        assert!(refresher.finished(first, done));
        assert_eq!(refresher.next_due(done), Some(done + REPORT_INTERVAL));
        assert_eq!(refresher.poll(done + Duration::from_millis(999)), None);
        let second = refresher.poll(done + REPORT_INTERVAL).unwrap();
        assert_ne!(second, first);
        // A repeated or unknown result changes nothing.
        assert!(!refresher.finished(first, done + REPORT_INTERVAL));
        assert!(refresher.in_flight());
    }

    #[test]
    fn the_refresher_stops_while_hidden_and_drops_results_from_before() {
        let start = Instant::now();
        let mut refresher = ReportRefresher::new();
        refresher.show();
        let before = refresher.poll(start).unwrap();
        refresher.hide();
        assert!(!refresher.shown());
        // The probe still ends, but its result is not shown, and nothing new
        // starts while hidden.
        let later = start + Duration::from_secs(5);
        assert!(!refresher.finished(before, later));
        assert!(!refresher.in_flight());
        assert_eq!(refresher.next_due(later), None);
        assert_eq!(refresher.poll(later), None);
        // Shown again: a probe is due at once, and its result is current.
        refresher.show();
        let after = refresher.poll(later).unwrap();
        assert!(refresher.finished(after, later));
    }

    #[test]
    fn an_invalidated_result_is_dropped_and_the_next_probe_is_due_at_once() {
        let start = Instant::now();
        let mut refresher = ReportRefresher::new();
        refresher.show();
        let stale = refresher.poll(start).unwrap();
        refresher.invalidate();
        // Still one probe in flight: the invalidation starts no second one.
        assert_eq!(refresher.poll(start), None);
        let done = start + Duration::from_millis(100);
        assert!(!refresher.finished(stale, done));
        // Due at once, not after the interval.
        assert_eq!(refresher.next_due(done), Some(done));
        let fresh = refresher.poll(done).unwrap();
        assert!(refresher.finished(fresh, done));
    }

    #[test]
    fn the_refresher_never_starts_a_second_probe_while_one_is_blocked() {
        // The probe blocks until the test releases it.
        let (release, gate) = mpsc::channel::<()>();
        let gate = std::sync::Mutex::new(gate);
        let (results, delivered) = mpsc::channel::<ProbeResult>();
        let probes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = std::sync::Arc::clone(&probes);
        let worker = ProbeWorker::spawn(
            move |path| {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                gate.lock().unwrap().recv().unwrap();
                let mut check = check(found(), MicrophoneAccess::Granted);
                check.config = Some(path.to_path_buf());
                check
            },
            move |result| results.send(result).unwrap(),
        )
        .unwrap();
        let path = PathBuf::from("/cfg/config.toml");

        let mut now = Instant::now();
        let mut refresher = ReportRefresher::new();
        refresher.show();
        let first = refresher.poll(now).unwrap();
        assert!(worker.request(first, path.clone()));
        // Blocked: polls long past the interval, a hide and a reopen request
        // nothing more.
        for _ in 0..3 {
            now += REPORT_INTERVAL * 3;
            assert_eq!(refresher.poll(now), None);
            refresher.hide();
            refresher.show();
            assert_eq!(refresher.poll(now), None);
        }
        assert!(delivered.recv_timeout(Duration::from_millis(50)).is_err());
        assert_eq!(probes.load(std::sync::atomic::Ordering::SeqCst), 1);

        // Released: the stale result (requested before the hide) ends the
        // probe without being shown, and the next one starts at once.
        release.send(()).unwrap();
        let result = delivered.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(result.id, first);
        assert_eq!(result.check.config.as_deref(), Some(path.as_path()));
        assert!(!refresher.finished(result.id, now));
        let second = refresher.poll(now).unwrap();
        assert!(worker.request(second, path.clone()));
        release.send(()).unwrap();
        let result = delivered.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(result.id, second);
        assert!(refresher.finished(result.id, now));
        assert_eq!(probes.load(std::sync::atomic::Ordering::SeqCst), 2);
    }
}

/// Byte-exact English reports: each case renders [`format_mic_check`] from a
/// check built through [`check_with`] with a fake probe, fixed paths and
/// fixed stream descriptions, and compares the whole text, trailing newline
/// included, with its file under `testdata/report/`.
#[cfg(test)]
mod report_fixtures {
    use super::*;

    use babound_engine::{BackendDetail, DeviceName};

    use crate::test_support::TempDir;

    /// Where the platform's advice for a missing device stands in a
    /// fixture: it differs per OS.
    const HINT: &str = "install the cable";

    /// The config path every report shows.
    const CONFIG: &str = "/cfg/config.toml";

    /// Where the platform's default device name stands in a fixture: the
    /// one note that names it differs per OS.
    const DEFAULT_DEVICE: &str = "@DEFAULT_DEVICE@";

    fn info(name: &str, rate: u32, channels: u16, format: &str) -> StreamInfo {
        StreamInfo {
            identity: babound_engine::DeviceIdentity::new(name),
            device_name: name.into(),
            sample_rate: rate,
            channels,
            sample_format: format.to_string(),
        }
    }

    fn found() -> MicProbe {
        MicProbe {
            sink: Ok(info("BlackHole 2ch", 48_000, 2, "f32")),
            capture: Some(Ok(info("Built-in Microphone", 44_100, 1, "i16"))),
            excluded_default: None,
        }
    }

    /// A pattern the config sets itself, so no OS finds it by a UID.
    fn mic(enabled: bool) -> MicConfig {
        MicConfig {
            enabled,
            virtual_device: "BlackHole".to_string(),
            device_prefer: None,
            device_explicit: true,
            ..MicConfig::default()
        }
    }

    fn check(
        notes: Vec<ConfigNote>,
        mic: MicConfig,
        access: MicrophoneAccess,
        probe: MicProbe,
    ) -> MicCheck {
        check_with(Some(PathBuf::from(CONFIG)), mic, notes, access, |_| probe)
    }

    /// The notes of reading `text` as the config file, with the temp path
    /// shown as [`CONFIG`].
    fn notes_of(text: Option<&str>) -> Vec<ConfigNote> {
        let dir = TempDir::new("report-fixture");
        let path = dir.path().join("config.toml");
        if let Some(text) = text {
            std::fs::write(&path, text).unwrap();
        }
        let shown = PathBuf::from(CONFIG);
        mic_config_at(&path)
            .1
            .into_iter()
            .map(|note| match note {
                ConfigNote::NoFile { .. } => ConfigNote::NoFile {
                    path: shown.clone(),
                },
                ConfigNote::Unreadable { detail, .. } => ConfigNote::Unreadable {
                    path: shown.clone(),
                    detail,
                },
                ConfigNote::Malformed(err) => {
                    ConfigNote::Malformed(crate::config::ConfigLoadError {
                        path: shown.clone(),
                        ..err
                    })
                }
                other => other,
            })
            .collect()
    }

    fn assert_fixture(name: &str, check: &MicCheck) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("testdata/report")
            .join(format!("{name}.txt"));
        let expected = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("{}: {err}", path.display()))
            .replace(
                DEFAULT_DEVICE,
                &format!("{:?}", platform::default_virtual_device()),
            )
            .replace(
                HINT,
                &platform::virtual_device_missing_hint().render(Lang::En),
            );
        // Through `mic-check`'s own English path.
        let report = crate::cli::mic_check_report(check);
        assert_eq!(report.text, expected, "{name}");
    }

    #[test]
    fn a_missing_config() {
        let notes = notes_of(None);
        assert_fixture(
            "missing-config",
            &check(notes, mic(false), MicrophoneAccess::Granted, found()),
        );
    }

    #[test]
    fn a_malformed_config() {
        let notes = notes_of(Some("[mic\nenabled = true\n"));
        assert_fixture(
            "malformed-config",
            &check(notes, mic(false), MicrophoneAccess::Granted, found()),
        );
    }

    #[test]
    fn a_clamped_and_a_nan_gain() {
        let notes = notes_of(Some("[mic]\nsound_gain = 9.0\nmic_gain = nan\n"));
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert_fixture(
            "clamped-and-nan-gain",
            &check(notes, mic(true), MicrophoneAccess::Granted, found()),
        );
    }

    #[test]
    fn an_empty_virtual_device() {
        let notes = notes_of(Some("[mic]\nenabled = true\nvirtual_device = \"\"\n"));
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_fixture(
            "empty-virtual-device",
            &check(notes, mic(true), MicrophoneAccess::Granted, found()),
        );
    }

    #[test]
    fn mic_on_and_found_by_pattern() {
        assert_fixture(
            "mic-on-found-by-pattern",
            &check(Vec::new(), mic(true), MicrophoneAccess::Granted, found()),
        );
    }

    #[test]
    fn mic_off() {
        assert_fixture(
            "mic-off",
            &check(Vec::new(), mic(false), MicrophoneAccess::Granted, found()),
        );
    }

    #[test]
    fn an_unknown_config_path_and_a_preference() {
        let mut preferring = mic(true);
        preferring.device_prefer = Some("2ch".to_string());
        let check = check_with(
            None,
            preferring,
            Vec::new(),
            MicrophoneAccess::Granted,
            |_| found(),
        );
        assert_fixture("unknown-config-and-preference", &check);
    }

    #[test]
    fn found_by_uid() {
        let mut check = check(Vec::new(), mic(true), MicrophoneAccess::Granted, found());
        check.mic.virtual_device = "Sound-Babound Mic".to_string();
        check.device_uid = Some("SoundBaboundMic_Device_UID");
        check.probe.sink = Ok(info("Sound-Babound Mic", 48_000, 2, "f32"));
        assert_fixture("found-by-uid", &check);
    }

    #[test]
    fn not_found_by_pattern() {
        let probe = MicProbe {
            sink: Err(BuildError::DeviceNotFound("BlackHole".into())),
            ..found()
        };
        assert_fixture(
            "not-found-by-pattern",
            &check(Vec::new(), mic(true), MicrophoneAccess::Granted, probe),
        );
    }

    #[test]
    fn not_found_by_uid() {
        let probe = MicProbe {
            sink: Err(BuildError::DeviceNotFound("Sound-Babound Mic".into())),
            ..found()
        };
        let mut check = check(Vec::new(), mic(true), MicrophoneAccess::Granted, probe);
        check.mic.virtual_device = "Sound-Babound Mic".to_string();
        check.device_uid = Some("SoundBaboundMic_Device_UID");
        assert_fixture("not-found-by-uid", &check);
    }

    #[test]
    fn backend_errors_with_their_detail() {
        let probe = MicProbe {
            sink: Err(BuildError::Backend("device busy (code -50)".into())),
            capture: Some(Err(BuildError::Backend("input busy".into()))),
            excluded_default: None,
        };
        assert_fixture(
            "backend-errors",
            &check(Vec::new(), mic(true), MicrophoneAccess::Granted, probe),
        );
    }

    #[test]
    fn a_capture_backend_error_alone() {
        let probe = MicProbe {
            capture: Some(Err(BuildError::UnsupportedFormat("I48".into()))),
            ..found()
        };
        assert_fixture(
            "capture-unsupported-format",
            &check(Vec::new(), mic(true), MicrophoneAccess::Granted, probe),
        );
    }

    #[test]
    fn no_microphone() {
        let probe = MicProbe {
            capture: Some(Err(BuildError::NoDevice)),
            ..found()
        };
        assert_fixture(
            "no-microphone",
            &check(Vec::new(), mic(true), MicrophoneAccess::Granted, probe),
        );
    }

    #[test]
    fn the_excluded_default_input_with_a_fallback() {
        let probe = MicProbe {
            excluded_default: Some("Sound-Babound Mic".into()),
            ..found()
        };
        assert_fixture(
            "excluded-default-with-fallback",
            &check(Vec::new(), mic(true), MicrophoneAccess::Granted, probe),
        );
    }

    #[test]
    fn the_excluded_default_input_without_a_fallback() {
        let probe = MicProbe {
            capture: Some(Err(BuildError::FeedbackExcluded("BlackHole 2ch".into()))),
            excluded_default: Some("BlackHole 2ch".into()),
            ..found()
        };
        assert_fixture(
            "excluded-default-without-fallback",
            &check(Vec::new(), mic(true), MicrophoneAccess::Granted, probe),
        );
    }

    #[test]
    fn a_denied_permission() {
        // A denied permission probes no capture.
        let probe = MicProbe {
            capture: None,
            ..found()
        };
        assert_fixture(
            "permission-denied",
            &check(Vec::new(), mic(true), MicrophoneAccess::Denied, probe),
        );
    }

    #[test]
    fn an_undetermined_permission() {
        assert_fixture(
            "permission-undetermined",
            &check(
                Vec::new(),
                mic(true),
                MicrophoneAccess::Undetermined,
                found(),
            ),
        );
    }

    #[test]
    fn an_unknown_permission() {
        assert_fixture(
            "permission-unknown",
            &check(Vec::new(), mic(true), MicrophoneAccess::Unknown, found()),
        );
    }

    /// The report as the window shows it in Russian.
    fn russian(check: &MicCheck) -> String {
        format_mic_check(check, platform::virtual_device_missing_hint(), Lang::Ru).text
    }

    #[test]
    fn a_missing_config_in_russian() {
        let notes = notes_of(None);
        let check = check(notes, mic(false), MicrophoneAccess::Granted, found());
        assert_eq!(
            russian(&check),
            "Файл конфигурации: /cfg/config.toml\n\
             \x20 примечание: файла конфигурации нет: /cfg/config.toml; используются значения \
             по умолчанию (микрофон выкл.)\n\
             Микрофон в звонок: выкл. (включите его из меню в трее или задайте \
             [mic] enabled = true)\n\
             Шаблон виртуального устройства: \"BlackHole\"\n\
             Виртуальное устройство: BlackHole 2ch (48000 Гц, 2 кан., f32)\n\
             Вход микрофона: Built-in Microphone (44100 Гц, 1 кан., i16)\n\
             Доступ к микрофону: разрешён\n\
             Виртуальный микрофон: доступен\n"
        );
    }

    #[test]
    fn a_clamped_and_a_nan_gain_in_russian() {
        let notes = notes_of(Some("[mic]\nsound_gain = 9.0\nmic_gain = nan\n"));
        let check = check(notes, mic(true), MicrophoneAccess::Granted, found());
        assert_eq!(
            russian(&check),
            "Файл конфигурации: /cfg/config.toml\n\
             \x20 примечание: mic.sound_gain 9 вне диапазона [0, 4], ограничено до 4\n\
             \x20 примечание: mic.mic_gain — не число (NaN), используется 1.0\n\
             Микрофон в звонок: вкл.\n\
             Шаблон виртуального устройства: \"BlackHole\"\n\
             Виртуальное устройство: BlackHole 2ch (48000 Гц, 2 кан., f32)\n\
             Вход микрофона: Built-in Microphone (44100 Гц, 1 кан., i16)\n\
             Доступ к микрофону: разрешён\n\
             Виртуальный микрофон: доступен\n"
        );
    }

    #[test]
    fn backend_errors_in_russian_keep_their_detail() {
        let probe = MicProbe {
            sink: Err(BuildError::Backend("device busy (code -50)".into())),
            capture: Some(Err(BuildError::Backend("input busy".into()))),
            excluded_default: None,
        };
        let check = check(Vec::new(), mic(true), MicrophoneAccess::Granted, probe);
        assert_eq!(
            russian(&check),
            "Файл конфигурации: /cfg/config.toml\n\
             Микрофон в звонок: вкл.\n\
             Шаблон виртуального устройства: \"BlackHole\"\n\
             Виртуальное устройство: ошибка (ошибка аудиосистемы: device busy (code -50))\n\
             Вход микрофона: ошибка (ошибка аудиосистемы: input busy)\n\
             Доступ к микрофону: разрешён\n\
             Виртуальный микрофон: недоступен\n\
             \x20 - не удалось открыть виртуальное устройство: ошибка аудиосистемы: \
             device busy (code -50)\n\
             \x20 - не удалось открыть микрофон: ошибка аудиосистемы: input busy\n"
        );
    }

    #[test]
    fn real_names_and_messages_stay_verbatim_and_the_fallbacks_are_translated() {
        let named = |name: DeviceName| StreamInfo {
            device_name: name,
            ..info("x", 48_000, 2, "f32")
        };
        // A real device named like the placeholder, and a backend message
        // spelled like the fallback: shown as they are.
        let real = MicProbe {
            sink: Ok(named(DeviceName::Named("<unknown device>".into()))),
            capture: Some(Err(BuildError::Backend(BackendDetail::Message(
                "no audio host could be opened".into(),
            )))),
            excluded_default: None,
        };
        let text = russian(&check(
            Vec::new(),
            mic(true),
            MicrophoneAccess::Granted,
            real,
        ));
        assert!(
            text.contains("Виртуальное устройство: <unknown device> (48000 Гц, 2 кан., f32)\n"),
            "{text}"
        );
        assert!(
            text.contains(
                "Вход микрофона: ошибка (ошибка аудиосистемы: no audio host could be opened)\n"
            ),
            "{text}"
        );
        // The fallbacks themselves: translated in Russian, today's text in
        // English.
        let fallback = || MicProbe {
            sink: Ok(named(DeviceName::Unknown)),
            capture: Some(Err(BuildError::Backend(BackendDetail::NoHost))),
            excluded_default: None,
        };
        let text = russian(&check(
            Vec::new(),
            mic(true),
            MicrophoneAccess::Granted,
            fallback(),
        ));
        assert!(
            text.contains(
                "Виртуальное устройство: <неизвестное устройство> (48000 Гц, 2 кан., f32)\n"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "Вход микрофона: ошибка (ошибка аудиосистемы: не удалось открыть ни одну \
                 аудиосистему)\n"
            ),
            "{text}"
        );
        let english = crate::cli::mic_check_report(&check(
            Vec::new(),
            mic(true),
            MicrophoneAccess::Granted,
            fallback(),
        ))
        .text;
        assert!(
            english.contains("Virtual device: <unknown device> (48000 Hz, 2 ch, f32)\n"),
            "{english}"
        );
        assert!(
            english.contains(
                "Microphone input: error (audio backend error: no audio host could be opened)\n"
            ),
            "{english}"
        );
    }

    #[test]
    fn an_excluded_default_input_in_russian() {
        let with_fallback = MicProbe {
            excluded_default: Some("Sound-Babound Mic".into()),
            ..found()
        };
        let text = russian(&check(
            Vec::new(),
            mic(true),
            MicrophoneAccess::Granted,
            with_fallback,
        ));
        assert!(
            text.contains(
                "Вход микрофона: Built-in Microphone (44100 Гц, 1 кан., i16) вместо входа по \
                 умолчанию «Sound-Babound Mic», который является виртуальным микрофоном\n"
            ),
            "{text}"
        );
        let without = MicProbe {
            capture: Some(Err(BuildError::FeedbackExcluded(DeviceName::Unknown))),
            excluded_default: Some(DeviceName::Unknown),
            ..found()
        };
        let check = check(Vec::new(), mic(true), MicrophoneAccess::Granted, without);
        let text = russian(&check);
        assert!(
            text.contains("Вход микрофона: нет (вход по умолчанию «<неизвестное устройство>»"),
            "{text}"
        );
        assert!(
            text.contains("  - вход по умолчанию «<неизвестное устройство>» — виртуальный"),
            "{text}"
        );
        let english = crate::cli::mic_check_report(&check).text;
        assert!(
            english.contains("Microphone input: none (the default input \"<unknown device>\""),
            "{english}"
        );
    }

    #[test]
    fn every_permission_in_russian() {
        for (access, shown) in [
            (MicrophoneAccess::Granted, "разрешён"),
            (MicrophoneAccess::Denied, "запрещён"),
            (
                MicrophoneAccess::Undetermined,
                "ещё не запрошен (его запросит первый захват)",
            ),
            (
                MicrophoneAccess::Unknown,
                "неизвестен (его можно узнать начиная с macOS 14); захват всё равно пробуется",
            ),
        ] {
            let text = russian(&check(Vec::new(), mic(true), access, found()));
            assert!(
                text.contains(&format!("Доступ к микрофону: {shown}\n")),
                "{access:?}: {text}"
            );
        }
    }

    #[test]
    fn every_platform_hint_reads_in_both_languages() {
        for (hint, en, ru) in [
            (
                Text::MissingHintMacos,
                "install the Sound-Babound Mic driver (scripts/install-driver-macos.sh); \
                 BlackHole or another virtual cable still works: set [mic] virtual_device to \
                 its output",
                "установите драйвер Sound-Babound Mic (scripts/install-driver-macos.sh); \
                 BlackHole или другой виртуальный кабель тоже подойдёт: укажите его выход в \
                 [mic] virtual_device",
            ),
            (
                Text::MissingHintWindows,
                "install VB-CABLE from the Sound-Babound window (or from www.vb-cable.com), or \
                 set [mic] virtual_device to the output of the virtual cable you use",
                "установите VB-CABLE из окна Sound-Babound (или с www.vb-cable.com) либо \
                 укажите в [mic] virtual_device выход виртуального кабеля, которым вы \
                 пользуетесь",
            ),
            (
                Text::MissingHintLinux,
                "the app creates it while the mic is on; mic-check does not, so start the app \
                 with the mic on (or set [mic] virtual_device to an existing output)",
                "приложение создаёт его, пока микрофон включён; mic-check этого не делает, \
                 поэтому запустите приложение с включённым микрофоном (или укажите в \
                 [mic] virtual_device существующий выход)",
            ),
            (
                Text::MissingHintOther,
                "set [mic] virtual_device to a virtual audio cable's playback device",
                "укажите в [mic] virtual_device устройство воспроизведения виртуального \
                 аудиокабеля",
            ),
        ] {
            assert_eq!(hint.render(Lang::En), en);
            assert_eq!(hint.render(Lang::Ru), ru);
            // The not-found problem ends with it, in the report's language.
            let probe = MicProbe {
                sink: Err(BuildError::DeviceNotFound("BlackHole".into())),
                ..found()
            };
            let check = check(Vec::new(), mic(true), MicrophoneAccess::Granted, probe);
            let text = format_mic_check(&check, hint.clone(), Lang::Ru).text;
            assert!(
                text.ends_with(&format!(
                    "  - ни одно устройство вывода не подходит под \"BlackHole\": {ru}\n"
                )),
                "{text}"
            );
        }
        // This platform's hint is one of them.
        assert!(matches!(
            platform::virtual_device_missing_hint(),
            Text::MissingHintMacos
                | Text::MissingHintWindows
                | Text::MissingHintLinux
                | Text::MissingHintOther
        ));
    }

    #[test]
    fn every_note_reads_as_today_in_english_and_in_russian() {
        let path = || PathBuf::from("/cfg/config.toml");
        for (note, en, ru) in [
            (
                ConfigNote::NoFile { path: path() },
                "no config file at /cfg/config.toml; using the defaults (mic off)",
                "файла конфигурации нет: /cfg/config.toml; используются значения по умолчанию \
                 (микрофон выкл.)",
            ),
            (
                ConfigNote::Unreadable {
                    path: path(),
                    detail: "Permission denied (os error 13)".into(),
                },
                "cannot read /cfg/config.toml (Permission denied (os error 13)); using the \
                 defaults (mic off)",
                "не удалось прочитать /cfg/config.toml (Permission denied (os error 13)); \
                 используются значения по умолчанию (микрофон выкл.)",
            ),
            (
                ConfigNote::Malformed(crate::config::ConfigLoadError {
                    path: path(),
                    kind: crate::config::ConfigLoadKind::Parse("bad".into()),
                }),
                "/cfg/config.toml is malformed (invalid config: bad); using the defaults \
                 (mic off)",
                "/cfg/config.toml: ошибка в конфигурации (bad); используются значения по \
                 умолчанию (микрофон выкл.)",
            ),
            (
                ConfigNote::CannotLocate {
                    detail: "no home directory".into(),
                },
                "cannot locate the config file (no home directory); using the defaults (mic off)",
                "не удалось определить расположение файла конфигурации (no home directory); \
                 используются значения по умолчанию (микрофон выкл.)",
            ),
            (
                ConfigNote::GainNaN {
                    what: "mic.mic_gain".into(),
                },
                "mic.mic_gain is NaN, using 1.0",
                "mic.mic_gain — не число (NaN), используется 1.0",
            ),
            (
                ConfigNote::GainClamped {
                    what: "mic.sound_gain".into(),
                    value: -1.5,
                    clamped: 0.0,
                },
                "mic.sound_gain -1.5 is outside [0, 4], clamped to 0",
                "mic.sound_gain -1.5 вне диапазона [0, 4], ограничено до 0",
            ),
            (
                ConfigNote::MasterGainNaN { default: 0.5 },
                "master_gain is NaN, using 0.5",
                "master_gain — не число (NaN), используется 0.5",
            ),
            (
                ConfigNote::EmptyVirtualDevice {
                    default: "CABLE Input".into(),
                },
                "mic.virtual_device is empty, using the default \"CABLE Input\"",
                "mic.virtual_device пуст, используется устройство по умолчанию \"CABLE Input\"",
            ),
        ] {
            assert_eq!(note.to_string(), en, "{note:?}");
            assert_eq!(note.text().render(Lang::En), en, "{note:?}");
            assert_eq!(note.text().render(Lang::Ru), ru, "{note:?}");
        }
    }
}
