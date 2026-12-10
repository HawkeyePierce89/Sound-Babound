//! The virtual mic status report: what `mic-check` prints and the main
//! window shows. It reads the `[mic]` table without creating the config
//! file, resolves the devices without opening a stream and formats the
//! result as text.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use babound_engine::{BuildError, MicProbe, MicSettings, StreamInfo, probe_mic};

use crate::actions::settings_for;
use crate::config::{DEFAULT_MASTER_GAIN, MicConfig, RawConfig};
use crate::hotkeys::{resolve_master_gain, resolve_mic};
use crate::platform::{self, MicrophoneAccess};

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
    notes: Vec<String>,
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
pub fn mic_config_at(path: &Path) -> (MicConfig, Vec<String>) {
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
pub fn play_config_at(path: &Path) -> (PlayConfig, Vec<String>) {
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
fn raw_config_at(path: &Path) -> Result<RawConfig, String> {
    let shown = path.display();
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(format!(
                "no config file at {shown}; using the defaults (mic off)"
            ));
        }
        Err(err) => {
            return Err(format!(
                "cannot read {shown} ({err}); using the defaults (mic off)"
            ));
        }
    };
    crate::config::parse(&text)
        .map_err(|err| format!("{shown} is malformed ({err:#}); using the defaults (mic off)"))
}

/// Everything `mic-check` and the main window report on.
#[derive(Debug)]
pub struct MicCheck {
    /// The config file, when its path could be determined.
    pub config: Option<PathBuf>,
    /// Why the config fell back or was adjusted.
    pub notes: Vec<String>,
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

/// Formats the `mic-check` report. Pure. `missing_hint` is the platform's
/// advice for a virtual device that is not found.
pub fn format_mic_check(check: &MicCheck, missing_hint: &str) -> MicReport {
    let mut text = String::new();
    let mut problems = Vec::new();
    let mut line = |s: String| {
        text.push_str(&s);
        text.push('\n');
    };

    line(match &check.config {
        Some(path) => format!("Config file: {}", path.display()),
        None => "Config file: unknown".to_string(),
    });
    for note in &check.notes {
        line(format!("  note: {note}"));
    }
    line(if check.mic.enabled {
        "Mic to call: on".to_string()
    } else {
        "Mic to call: off (turn it on from the tray, or set [mic] enabled = true)".to_string()
    });

    let pattern = &check.mic.virtual_device;
    line(match (check.device_uid, &check.mic.device_prefer) {
        (Some(uid), _) => format!("Virtual device ID: {uid:?}"),
        (None, Some(prefer)) => {
            format!("Virtual device pattern: {pattern:?} (prefers a {prefer:?} device)")
        }
        (None, None) => format!("Virtual device pattern: {pattern:?}"),
    });
    line(match &check.probe.sink {
        Ok(info) => format!("Virtual device: {}", describe(info)),
        Err(BuildError::DeviceNotFound(_)) => {
            problems.push(match check.device_uid {
                Some(uid) => format!("no output device has the ID {uid:?}: {missing_hint}"),
                None => format!("no output device matches {pattern:?}: {missing_hint}"),
            });
            "Virtual device: not found".to_string()
        }
        Err(err) => {
            problems.push(format!("cannot open the virtual device: {err}"));
            format!("Virtual device: error ({err})")
        }
    });

    line(match &check.probe.capture {
        None => "Microphone input: not opened (microphone access denied)".to_string(),
        Some(Ok(info)) => match &check.probe.excluded_default {
            Some(default) => format!(
                "Microphone input: {}, instead of the default input {default:?}, \
                 which is the virtual mic",
                describe(info)
            ),
            None => format!("Microphone input: {}", describe(info)),
        },
        Some(Err(BuildError::FeedbackExcluded(default))) => {
            problems.push(format!(
                "the default input {default:?} is the virtual mic and no physical input is \
                 known to fall back to: choose your microphone as the default input"
            ));
            format!(
                "Microphone input: none (the default input {default:?} is the virtual mic; \
                 the tray's capture stays on the last physical input it used, if there was one)"
            )
        }
        Some(Err(BuildError::NoDevice)) => {
            problems.push("there is no microphone input device".to_string());
            "Microphone input: none".to_string()
        }
        Some(Err(err)) => {
            problems.push(format!("cannot open the microphone: {err}"));
            format!("Microphone input: error ({err})")
        }
    });

    line(format!(
        "Microphone permission: {}",
        access_text(check.access)
    ));
    if check.access == MicrophoneAccess::Denied {
        problems.push(
            "microphone access is denied: allow Sound-Babound under System Settings > \
             Privacy & Security > Microphone; until then the call hears the sounds only"
                .to_string(),
        );
    }

    let available = problems.is_empty();
    line(if available {
        "Virtual mic: available".to_string()
    } else if check.probe.sink.is_ok() {
        "Virtual mic: sounds only, the microphone cannot be passed through".to_string()
    } else {
        "Virtual mic: unavailable".to_string()
    });
    for problem in problems {
        line(format!("  - {problem}"));
    }
    MicReport { text, available }
}

/// A device and its default format, for the report.
pub fn describe(info: &StreamInfo) -> String {
    let mut text = info.device_name.clone();
    let _ = write!(
        text,
        " ({} Hz, {} ch, {})",
        info.sample_rate, info.channels, info.sample_format
    );
    text
}

/// The microphone permission, for the report.
pub fn access_text(access: MicrophoneAccess) -> &'static str {
    match access {
        MicrophoneAccess::Granted => "granted",
        MicrophoneAccess::Denied => "denied",
        MicrophoneAccess::Undetermined => "not asked yet (the first capture asks)",
        MicrophoneAccess::Unknown => "unknown (readable from macOS 14); the capture is tried",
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
        assert!(notes[0].contains("no config file"), "{notes:?}");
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
        assert!(notes[0].contains("malformed"), "{notes:?}");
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
        assert!(notes[0].contains("virtual_device"), "{notes:?}");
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
        assert!(notes[0].contains("no config file"), "{notes:?}");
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
        assert!(notes[0].contains("malformed"), "{notes:?}");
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
        assert!(notes[0].contains("master_gain"), "{notes:?}");
        // The mic check reads only the mic table: no note for the master gain.
        assert!(mic_config_at(&path).1.is_empty());
    }

    const HINT: &str = "install the cable";

    fn info(name: &str, rate: u32, channels: u16) -> StreamInfo {
        StreamInfo {
            identity: babound_engine::DeviceIdentity::new(name),
            device_name: name.to_string(),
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
        let report = format_mic_check(&check(found(), MicrophoneAccess::Granted), HINT);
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
        let text = format_mic_check(&preferring, HINT).text;
        assert!(
            text.contains("Virtual device pattern: \"BlackHole\" (prefers a \"2ch\" device)\n"),
            "{text}"
        );

        let text = format_mic_check(&check(found(), MicrophoneAccess::Granted), HINT).text;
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
        let report = format_mic_check(&check(probe, MicrophoneAccess::Granted), HINT);
        assert!(!report.available);
        let text = &report.text;
        assert!(text.contains("Virtual device: not found"), "{text}");
        assert!(text.contains("Virtual mic: unavailable"), "{text}");
        assert!(
            text.contains("  - no output device matches \"BlackHole\": install the cable"),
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
        let text = format_mic_check(&by_uid, HINT).text;
        assert!(
            text.contains("Virtual device ID: \"SoundBaboundMic_Device_UID\"\n"),
            "{text}"
        );
        assert!(!text.contains("Virtual device pattern"), "{text}");
        assert!(
            text.contains(
                "  - no output device has the ID \"SoundBaboundMic_Device_UID\": install the cable"
            ),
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
        let report = format_mic_check(&check(probe, MicrophoneAccess::Granted), HINT);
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
        let report = format_mic_check(&check(probe, MicrophoneAccess::Granted), HINT);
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
        let report = format_mic_check(&check(probe, MicrophoneAccess::Granted), HINT);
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
        let report = format_mic_check(&check(probe, MicrophoneAccess::Granted), HINT);
        assert!(!report.available);
        assert!(report.text.contains("no microphone input device"));
    }

    #[test]
    fn report_of_a_denied_permission() {
        let probe = MicProbe {
            capture: None,
            ..found()
        };
        let report = format_mic_check(&check(probe, MicrophoneAccess::Denied), HINT);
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
        let report = format_mic_check(&check(found(), MicrophoneAccess::Undetermined), HINT);
        assert!(report.available);
        assert!(report.text.contains("not asked yet"), "{}", report.text);
    }

    #[test]
    fn report_of_a_disabled_mic_still_checks_the_devices() {
        let mut check = check(found(), MicrophoneAccess::Granted);
        check.mic.enabled = false;
        check.config = None;
        check.notes = vec!["no config file at /x; using the defaults (mic off)".into()];
        let report = format_mic_check(&check, HINT);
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
        let report = format_mic_check(&check(probe, MicrophoneAccess::Granted), HINT);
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
            let report = format_mic_check(&check(found(), access), HINT);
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
            vec!["a note".to_string()],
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
        assert_eq!(check.notes, vec!["a note".to_string()]);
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
        let report = format_mic_check(&check, HINT);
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
        let report = format_mic_check(&check, HINT);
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

    use crate::test_support::TempDir;

    const HINT: &str = "install the cable";

    /// The config path every report shows.
    const CONFIG: &str = "/cfg/config.toml";

    /// Where the platform's default device name stands in a fixture: the
    /// one note that names it differs per OS.
    const DEFAULT_DEVICE: &str = "@DEFAULT_DEVICE@";

    fn info(name: &str, rate: u32, channels: u16, format: &str) -> StreamInfo {
        StreamInfo {
            identity: babound_engine::DeviceIdentity::new(name),
            device_name: name.to_string(),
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
        notes: Vec<String>,
        mic: MicConfig,
        access: MicrophoneAccess,
        probe: MicProbe,
    ) -> MicCheck {
        check_with(Some(PathBuf::from(CONFIG)), mic, notes, access, |_| probe)
    }

    /// The notes of reading `text` as the config file, with the temp path
    /// shown as [`CONFIG`].
    fn notes_of(text: Option<&str>) -> Vec<String> {
        let dir = TempDir::new("report-fixture");
        let path = dir.path().join("config.toml");
        if let Some(text) = text {
            std::fs::write(&path, text).unwrap();
        }
        let shown = path.display().to_string();
        mic_config_at(&path)
            .1
            .into_iter()
            .map(|note| note.replace(&shown, CONFIG))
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
            );
        let report = format_mic_check(check, HINT);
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
}
