//! TOML configuration: raw serde model, default template, path resolution,
//! the validated [`ResolvedConfig`] produced by [`crate::hotkeys::resolve`],
//! and the comment-preserving [`update_config`] editing sequence that
//! [`crate::config_edit::edit_config`] runs every edit through.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use babound_engine::{LoadError, Sound};
use global_hotkey::hotkey::HotKey;
use serde::Deserialize;
use toml_edit::{DocumentMut, Value};

use crate::config_edit::{Committed, EditError, EditFailure};
use crate::lang::Lang;
use crate::platform;
use crate::text::Text;

/// Prefix shared by all built-in sound paths.
const BUILTIN_PREFIX: &str = "builtin:";

/// A sound embedded in the app.
///
/// `Debug` and `PartialEq` look at the name only, so the bytes never print or
/// get compared.
pub struct BuiltinSound {
    /// The name after `builtin:`, lowercase `[a-z0-9-]+`.
    pub name: &'static str,
    /// `"builtin:<name>"`; also the decode label.
    pub path: &'static str,
    /// The text shown in menus and written as the default sound name.
    pub label: &'static str,
    /// The encoded file (WAV for the demo, OGG Vorbis for the rest).
    pub bytes: &'static [u8],
}

impl std::fmt::Debug for BuiltinSound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BuiltinSound")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl PartialEq for BuiltinSound {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl Eq for BuiltinSound {}

impl std::hash::Hash for BuiltinSound {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.name.hash(state);
    }
}

macro_rules! builtin_sound {
    ($name:literal, $label:literal, $file:expr) => {
        BuiltinSound {
            name: $name,
            path: concat!("builtin:", $name),
            label: $label,
            bytes: include_bytes!(concat!("../assets/", $file)),
        }
    };
    ($name:literal, $label:literal) => {
        builtin_sound!($name, $label, concat!("sounds/", $name, ".ogg"))
    };
}

/// Every built-in sound: the demo chime first, then the CC0 set in display
/// order, Rimshot first (credits in `assets/sounds/SOURCES.md`, which follows
/// `scripts/convert-sounds.sh`'s `sources.txt` order).
pub static BUILTIN_SOUNDS: &[BuiltinSound] = &[
    builtin_sound!("demo", "Demo chime", "demo.wav"),
    builtin_sound!("rimshot", "Rimshot"),
    builtin_sound!("airhorn", "Air horn"),
    builtin_sound!("drumroll", "Drum roll"),
    builtin_sound!("crickets", "Crickets"),
    builtin_sound!("applause", "Applause"),
    builtin_sound!("sad-trombone", "Sad trombone"),
    builtin_sound!("bell", "Bell"),
    builtin_sound!("buzzer", "Buzzer"),
    builtin_sound!("ding", "Ding"),
    builtin_sound!("boing", "Boing"),
    builtin_sound!("laugh", "Laugh"),
    builtin_sound!("slide-whistle", "Slide whistle"),
];

/// The demo chime. It stays in the registry so existing configs that name
/// `builtin:demo` keep working; the default template no longer lists it.
#[cfg(test)]
pub static DEMO: &BuiltinSound = &BUILTIN_SOUNDS[0];

/// Rimshot, the sound the headless `play` plays without an argument.
pub static DEFAULT_SOUND: &BuiltinSound = &BUILTIN_SOUNDS[1];

/// The built-in sounds the main list always shows, in display order: every
/// registry entry except the demo chime.
pub fn listed_builtins() -> &'static [BuiltinSound] {
    BUILTIN_SOUNDS.get(1..).unwrap_or_default()
}

/// Looks a built-in sound up by name (the part after `builtin:`), ignoring case.
pub fn builtin(name: &str) -> Option<&'static BuiltinSound> {
    BUILTIN_SOUNDS
        .iter()
        .find(|entry| entry.name.eq_ignore_ascii_case(name))
}

/// Commented config template written on first start.
pub const DEFAULT_CONFIG: &str = r#"# Sound-Babound configuration.
#
# The main window lists the sounds, plays each one and sets its hotkey; it
# adds sound files and removes them. Every change there is saved here at
# once, keeping the comments and every other key in this file. If you edit
# this file by hand, choose "Reload config" in the tray menu.
#
# Hotkey syntax: modifiers and one key joined with "+", for example
#   "CmdOrCtrl+Shift+1", "Ctrl+Alt+F5", "Cmd+Shift+A", "Alt+Space".
# Modifiers: Ctrl (Control), Alt (Option), Shift, Cmd (Command, Super, Meta)
#   and CmdOrCtrl, which is Cmd on macOS and Ctrl elsewhere.
# Keys: A-Z, 0-9, F1-F24, Space, Enter, Tab, Escape, Backspace, Delete,
#   Insert, Home, End, PageUp, PageDown, Up, Down, Left, Right,
#   Num0-Num9 (numpad), and punctuation such as Minus, Equal, Comma, Period,
#   Slash, Semicolon, Quote, Backquote, BracketLeft, BracketRight, Backslash.
# Names are case-insensitive. An invalid or duplicate hotkey is skipped with
# a warning in the log; the sound stays playable from the window and the
# tray menu.

# Overall volume applied to every sound, from 0.0 (silent) to 4.0.
# Default: 0.5.
master_gain = 0.5

# Hotkey that stops every sound that is playing. Optional.
stop_all_hotkey = "CmdOrCtrl+Shift+0"

# What closing the main window does ("Minimize to tray" in the window): true
# hides it and keeps the app running in the tray (the hotkeys keep working),
# false quits the app. Default: true.
# minimize_to_tray = true

# Mic to call: send the sounds, mixed with your microphone, into a voice or
# video call through a virtual audio cable. Off by default. The tray item
# "Mic to call" turns it on and off and saves the choice here.
#   enabled        - true or false (default false)
#   virtual_device - the cable's playback device: the first output whose
#                    name or id contains this text, ignoring case. The default is
#                    "Sound-Babound Mic" on macOS (the app's own driver),
#                    "CABLE Input" (VB-CABLE) on Windows and "sound_babound_sink"
#                    on Linux, where the app creates the device itself. Another
#                    cable works too, for example "BlackHole" on macOS. A
#                    pattern set here has no preference: the first matching
#                    output is used. On macOS, leaving it unset finds the
#                    app's driver by its exact device ID; any value set here,
#                    even "Sound-Babound Mic", matches by name instead and
#                    turns off the window's driver install button.
#   sound_gain     - volume of the sounds in the call, 0.0 to 4.0 (default 1.0)
#   mic_gain       - volume of your microphone in the call, 0.0 to 4.0
#                    (default 1.0)
[mic]
enabled = false
# virtual_device = "BlackHole"   # another cable instead of the default
sound_gain = 1.0
mic_gain = 1.0

# One [[sound]] block per sound, in the order the main window shows them.
#   name   - label shown in the main window and the tray menu (required)
#   path   - audio file (WAV, FLAC, OGG Vorbis or MP3), required. Absolute
#            paths are used as-is; relative paths are resolved against the
#            folder this file lives in. "builtin:<name>" plays a sound
#            embedded in the app. The built-in sounds are listed below; their
#            credits are in SOURCES.md (crates/app/assets/sounds/ in the
#            source). The main window always lists every built-in sound,
#            with or without an entry here.
#   hotkey - global hotkey that plays the sound (optional). Set one in the
#            main window, or add a hotkey line here.
#   gain   - per-sound volume from 0.0 to 4.0 (optional, default 1.0)
[[sound]]
name = "Rimshot"
path = "builtin:rimshot"
hotkey = "CmdOrCtrl+Shift+1"

[[sound]]
name = "Air horn"
path = "builtin:airhorn"

[[sound]]
name = "Drum roll"
path = "builtin:drumroll"

[[sound]]
name = "Crickets"
path = "builtin:crickets"

[[sound]]
name = "Applause"
path = "builtin:applause"

[[sound]]
name = "Sad trombone"
path = "builtin:sad-trombone"

[[sound]]
name = "Bell"
path = "builtin:bell"

[[sound]]
name = "Buzzer"
path = "builtin:buzzer"

[[sound]]
name = "Ding"
path = "builtin:ding"

[[sound]]
name = "Boing"
path = "builtin:boing"

[[sound]]
name = "Laugh"
path = "builtin:laugh"

[[sound]]
name = "Slide whistle"
path = "builtin:slide-whistle"

# [[sound]]
# name = "Airhorn"
# path = "sounds/airhorn.mp3"
# hotkey = "CmdOrCtrl+Shift+2"
# gain = 0.8
"#;

fn default_gain() -> f32 {
    1.0
}

/// The master gain of a file without `master_gain`, of the template, of the
/// fallback board and of a start without a config path.
pub const DEFAULT_MASTER_GAIN: f32 = 0.5;

fn default_master_gain() -> f32 {
    DEFAULT_MASTER_GAIN
}

/// Config file as written by the user, before validation.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RawConfig {
    #[serde(default = "default_master_gain")]
    pub master_gain: f32,
    #[serde(default)]
    pub stop_all_hotkey: Option<String>,
    #[serde(default, rename = "sound")]
    pub sounds: Vec<RawSound>,
    #[serde(default)]
    pub mic: RawMic,
    /// Whether closing the main window hides it (true) or quits the app.
    #[serde(default = "default_minimize_to_tray")]
    pub minimize_to_tray: bool,
}

fn default_minimize_to_tray() -> bool {
    true
}

impl Default for RawConfig {
    fn default() -> Self {
        RawConfig {
            master_gain: default_master_gain(),
            stop_all_hotkey: None,
            sounds: Vec::new(),
            mic: RawMic::default(),
            minimize_to_tray: default_minimize_to_tray(),
        }
    }
}

/// The `[mic]` table as written by the user.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RawMic {
    #[serde(default)]
    pub enabled: bool,
    /// `None` selects [`platform::default_virtual_device`].
    #[serde(default)]
    pub virtual_device: Option<String>,
    #[serde(default = "default_gain")]
    pub sound_gain: f32,
    #[serde(default = "default_gain")]
    pub mic_gain: f32,
}

impl Default for RawMic {
    fn default() -> Self {
        RawMic {
            enabled: false,
            virtual_device: None,
            sound_gain: default_gain(),
            mic_gain: default_gain(),
        }
    }
}

/// One `[[sound]]` entry as written by the user.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RawSound {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub hotkey: Option<String>,
    #[serde(default = "default_gain")]
    pub gain: f32,
}

/// Parses config text. The error message names the offending line and
/// column.
pub fn parse(text: &str) -> Result<RawConfig> {
    parse_detail(text).map_err(|detail| anyhow!("invalid config: {detail}"))
}

/// Parses config text; the error is the TOML parser's message.
fn parse_detail(text: &str) -> Result<RawConfig, String> {
    toml::from_str(text).map_err(|err: toml::de::Error| err.to_string())
}

/// Reads and parses the config file at `path`.
pub fn load(path: &Path) -> Result<RawConfig, ConfigLoadError> {
    let failed = |kind| ConfigLoadError {
        path: path.to_owned(),
        kind,
    };
    let text =
        fs::read_to_string(path).map_err(|err| failed(ConfigLoadKind::Read(err.to_string())))?;
    parse_detail(&text).map_err(|detail| failed(ConfigLoadKind::Parse(detail)))
}

/// Why the config file at `path` did not load. Its `Display` is the
/// English text the logs show; the window renders [`ConfigLoadError::text`]
/// in its language, the io and TOML details as they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigLoadError {
    pub path: PathBuf,
    pub kind: ConfigLoadKind,
}

/// What failed while loading the config file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigLoadKind {
    /// The file could not be read: the io error's text.
    Read(String),
    /// The file is not a valid config: the TOML parser's message.
    Parse(String),
}

impl ConfigLoadError {
    /// The error as a UI text.
    pub fn text(&self) -> Text {
        let path = self.path.display().to_string();
        match &self.kind {
            ConfigLoadKind::Read(detail) => Text::ConfigReadFailed {
                path,
                detail: detail.clone(),
            },
            ConfigLoadKind::Parse(detail) => Text::ConfigParseFailed {
                path,
                detail: detail.clone(),
            },
        }
    }
}

impl std::fmt::Display for ConfigLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text().render(Lang::En))
    }
}

impl std::error::Error for ConfigLoadError {}

/// Why a headless read of the config fell back to the defaults or adjusted
/// a value: the notes `mic-check`, the window's mic report and `play` show.
/// Its `Display` is the English text the CLI and the logs show; the
/// window's report renders [`ConfigNote::text`] in its language, with the
/// paths, config keys and io or TOML details as they are.
#[derive(Debug, Clone, PartialEq)]
pub enum ConfigNote {
    /// There is no config file at `path`.
    NoFile { path: PathBuf },
    /// The file at `path` could not be read: the io error's text.
    Unreadable { path: PathBuf, detail: String },
    /// The file is not a valid config.
    Malformed(ConfigLoadError),
    /// The config file's location is unknown: the error's text.
    CannotLocate { detail: String },
    /// The gain `what` (a config key) is NaN, so 1.0 is used.
    GainNaN { what: String },
    /// The gain `what` is outside [`MIN_GAIN`, `MAX_GAIN`] and clamped.
    ///
    /// [`MIN_GAIN`]: crate::hotkeys::MIN_GAIN
    /// [`MAX_GAIN`]: crate::hotkeys::MAX_GAIN
    GainClamped {
        what: String,
        value: f32,
        clamped: f32,
    },
    /// `master_gain` is NaN, so its `default` is used.
    MasterGainNaN { default: f32 },
    /// `[mic] virtual_device` is blank, so the platform's `default` is used.
    EmptyVirtualDevice { default: String },
}

impl ConfigNote {
    /// The note as a UI text.
    pub fn text(&self) -> Text {
        match self {
            ConfigNote::NoFile { path } => Text::NoteNoConfigFile {
                path: path.display().to_string(),
            },
            ConfigNote::Unreadable { path, detail } => Text::NoteUnreadable {
                path: path.display().to_string(),
                detail: detail.clone(),
            },
            ConfigNote::Malformed(err) => {
                let detail = match &err.kind {
                    ConfigLoadKind::Read(detail) | ConfigLoadKind::Parse(detail) => detail,
                };
                Text::NoteMalformed {
                    path: err.path.display().to_string(),
                    detail: detail.clone(),
                }
            }
            ConfigNote::CannotLocate { detail } => Text::NoteCannotLocate {
                detail: detail.clone(),
            },
            ConfigNote::GainNaN { what } => Text::NoteGainNaN { what: what.clone() },
            ConfigNote::GainClamped {
                what,
                value,
                clamped,
            } => Text::NoteGainClamped {
                what: what.clone(),
                value: value.to_string(),
                clamped: clamped.to_string(),
            },
            ConfigNote::MasterGainNaN { default } => Text::NoteMasterGainNaN {
                default: default.to_string(),
            },
            ConfigNote::EmptyVirtualDevice { default } => Text::NoteEmptyVirtualDevice {
                default: default.clone(),
            },
        }
    }
}

impl std::fmt::Display for ConfigNote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text().render(Lang::En))
    }
}

/// Parses config text read from `path`, without the file's own read: the
/// error is the typed [`ConfigLoadError`] (its kind
/// [`ConfigLoadKind::Parse`]).
pub fn parse_at(path: &Path, text: &str) -> Result<RawConfig, ConfigLoadError> {
    parse_detail(text).map_err(|detail| ConfigLoadError {
        path: path.to_owned(),
        kind: ConfigLoadKind::Parse(detail),
    })
}

/// The step of [`update_config`] that failed, with its io or TOML detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStep {
    /// Another editor held the edit lock past the timeout.
    LockBusy,
    /// The edit lock could not be taken: the io error's text.
    Lock(String),
    /// The path has no file name, so it has no lock file.
    NoFileName,
    /// The file could not be read: the io error's text.
    Read(String),
    /// The file is not a valid config: the TOML parser's message.
    Parse(String),
    /// The edit would leave an invalid config: the TOML parser's message.
    WouldBeInvalid(String),
    /// The file could not be written: the io error's text.
    Write(String),
}

impl UpdateStep {
    /// The failure of this step on the config at `path`, as a UI text.
    pub fn text(&self, path: &Path) -> Text {
        let path = path.display().to_string();
        match self {
            UpdateStep::LockBusy => Text::ConfigLockBusy { path },
            UpdateStep::Lock(detail) => Text::ConfigLockFailed {
                path,
                detail: detail.clone(),
            },
            UpdateStep::NoFileName => Text::ConfigNoFileName { path },
            UpdateStep::Read(detail) => Text::ConfigReadFailed {
                path,
                detail: detail.clone(),
            },
            UpdateStep::Parse(detail) => Text::ConfigUpdateParse {
                path,
                detail: detail.clone(),
            },
            UpdateStep::WouldBeInvalid(detail) => Text::ConfigUpdateInvalid {
                path,
                detail: detail.clone(),
            },
            UpdateStep::Write(detail) => Text::ConfigWriteFailed {
                path,
                detail: detail.clone(),
            },
        }
    }
}

/// Why a config `path` value does not resolve to a sound. Its `Display`
/// is the English text the logs and the CLI show; the window renders
/// [`ResolveError::text`] in its language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// The path is empty or only whitespace.
    EmptyPath,
    /// `builtin:<name>` names no built-in sound: the trimmed value.
    UnknownBuiltin { raw: String },
}

impl ResolveError {
    /// The error as a UI text.
    pub fn text(&self) -> Text {
        match self {
            ResolveError::EmptyPath => Text::SoundPathEmpty,
            ResolveError::UnknownBuiltin { raw } => Text::SoundUnknownBuiltin { raw: raw.clone() },
        }
    }
}

impl std::fmt::Display for ResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text().render(Lang::En))
    }
}

impl std::error::Error for ResolveError {}

/// Every built-in's `builtin:<name>` path, comma-separated, in registry
/// order: the names an unknown built-in's message lists.
pub fn available_builtins() -> String {
    let available: Vec<&str> = BUILTIN_SOUNDS.iter().map(|entry| entry.path).collect();
    available.join(", ")
}

/// Where a sound's audio comes from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SoundSource {
    /// A sound embedded in the app.
    Builtin(&'static BuiltinSound),
    /// A file on disk (absolute after resolution).
    File(PathBuf),
}

impl SoundSource {
    /// Resolves a config `path` value. `builtin:<name>` (prefix and name
    /// ignoring case) maps to an embedded sound, absolute paths are used as-is
    /// and relative paths are joined to `config_dir`.
    pub fn resolve(raw: &str, config_dir: &Path) -> Result<SoundSource, ResolveError> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err(ResolveError::EmptyPath);
        }
        if raw
            .get(..BUILTIN_PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(BUILTIN_PREFIX))
        {
            return match builtin(&raw[BUILTIN_PREFIX.len()..]) {
                Some(entry) => Ok(SoundSource::Builtin(entry)),
                None => Err(ResolveError::UnknownBuiltin {
                    raw: raw.to_owned(),
                }),
            };
        }
        let path = Path::new(raw);
        if path.is_absolute() {
            Ok(SoundSource::File(path.to_path_buf()))
        } else {
            Ok(SoundSource::File(config_dir.join(path)))
        }
    }

    /// Decodes the sound.
    pub fn load(&self) -> Result<Sound, LoadError> {
        match self {
            SoundSource::Builtin(entry) => Sound::load_bytes(entry.bytes, entry.path),
            SoundSource::File(path) => Sound::load_file(path),
        }
    }
}

/// Who holds a hotkey another entry also asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyOwner {
    /// `stop_all_hotkey`.
    StopAll,
    /// The `[[sound]]` entry at this index of the file.
    Sound(usize),
}

/// What became of a sound entry's hotkey during validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyOutcome {
    /// No hotkey (missing or blank), or the entry's path does not resolve,
    /// so it claims none.
    None,
    /// The entry holds this hotkey.
    Claimed(HotKey),
    /// The hotkey text does not parse.
    Invalid,
    /// An earlier owner already holds the same hotkey.
    Duplicate { owner: HotkeyOwner },
}

impl HotkeyOutcome {
    /// The hotkey this entry holds, if it claimed one.
    pub fn claimed(self) -> Option<HotKey> {
        match self {
            HotkeyOutcome::Claimed(hotkey) => Some(hotkey),
            _ => None,
        }
    }
}

/// A validated sound entry. Every `[[sound]]` entry of the file has one, in
/// file order, including those whose path does not resolve.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedSound {
    /// The entry's index in the file's `[[sound]]` array.
    pub index: usize,
    pub name: String,
    /// `Err(reason)` when the path does not resolve (an unknown built-in or
    /// an empty path); such an entry is listed but cannot play.
    pub source: Result<SoundSource, ResolveError>,
    pub hotkey: HotkeyOutcome,
    /// Clamped to [`crate::hotkeys::MIN_GAIN`, `crate::hotkeys::MAX_GAIN`].
    pub gain: f32,
}

/// A validated config, ready for the tray and the engine.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedConfig {
    /// Clamped to [`crate::hotkeys::MIN_GAIN`, `crate::hotkeys::MAX_GAIN`].
    pub master_gain: f32,
    pub stop_all_hotkey: Option<HotKey>,
    pub sounds: Vec<ResolvedSound>,
    pub mic: MicConfig,
    /// Whether closing the main window hides it (true) or quits the app.
    pub minimize_to_tray: bool,
}

/// The validated `[mic]` table.
#[derive(Debug, Clone, PartialEq)]
pub struct MicConfig {
    pub enabled: bool,
    /// The mic sink's device pattern, trimmed and never blank.
    pub virtual_device: String,
    /// Which of the devices `virtual_device` names to prefer: the
    /// platform's preference when `virtual_device` is the platform default
    /// (missing or blank in the file), `None` for a pattern the user set,
    /// which keeps first-match semantics.
    pub device_prefer: Option<String>,
    /// Whether the file sets a non-blank `virtual_device`, even one that
    /// spells the platform default.
    pub device_explicit: bool,
    /// Clamped to [`crate::hotkeys::MIN_GAIN`, `crate::hotkeys::MAX_GAIN`].
    pub sound_gain: f32,
    /// Clamped to [`crate::hotkeys::MIN_GAIN`, `crate::hotkeys::MAX_GAIN`].
    pub mic_gain: f32,
}

impl Default for MicConfig {
    /// Off, on the platform's default virtual device, at unity gains.
    fn default() -> Self {
        MicConfig {
            enabled: false,
            virtual_device: platform::default_virtual_device().to_string(),
            device_prefer: platform::default_virtual_device_preference().map(str::to_owned),
            device_explicit: false,
            sound_gain: default_gain(),
            mic_gain: default_gain(),
        }
    }
}

impl MicConfig {
    /// The virtual device this table names: what presence, the missing
    /// device block and the install compare.
    pub fn target(&self) -> DeviceTarget {
        DeviceTarget {
            pattern: self.virtual_device.clone(),
            prefer: self.device_prefer.clone(),
            explicit: self.device_explicit,
        }
    }

    /// The exact device UID the mic sink matches: see [`implicit_uid`].
    pub fn device_uid(&self) -> Option<&'static str> {
        implicit_uid(self.device_explicit, platform::default_virtual_device_uid())
    }
}

impl DeviceTarget {
    /// The exact device UID a lookup of this target matches: see
    /// [`implicit_uid`].
    pub fn uid(&self) -> Option<&'static str> {
        implicit_uid(self.explicit, platform::default_virtual_device_uid())
    }
}

/// The exact device UID the mic sink and presence match, which overrides
/// the pattern and the preference. Pure. The implicit target (no
/// `virtual_device` in the file) takes the platform's UID (`platform_uid`,
/// the Sound-Babound Mic driver's on macOS, none elsewhere); a pattern the
/// file sets keeps substring matching, even one that spells the default.
pub fn implicit_uid(explicit: bool, platform_uid: Option<&'static str>) -> Option<&'static str> {
    if explicit { None } else { platform_uid }
}

/// The virtual device the `[mic]` table names: the mic sink's pattern and
/// preference, and whether the file set the pattern itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceTarget {
    /// The mic sink's device pattern ([`MicConfig::virtual_device`]).
    pub pattern: String,
    /// Which of the matching devices to prefer
    /// ([`MicConfig::device_prefer`]).
    pub prefer: Option<String>,
    /// Whether the file sets the pattern ([`MicConfig::device_explicit`]).
    pub explicit: bool,
}

/// Edits the config file at `path` in place: reads it, parses it as a typed
/// [`RawConfig`] and as a [`DocumentMut`], runs `edit` on the document (with
/// the typed config to check against) and replaces the file with the result
/// atomically (a temp file in the same folder, then a rename), so a crash
/// leaves either the old or the new file. A symlink is written through to
/// the file it points at. Every key, comment and blank line that `edit`
/// leaves alone is kept. A file that does not parse as a config (bad TOML or
/// a wrong field type), an `edit` that fails, or a result that would not
/// parse, leaves the file untouched and is reported as an
/// [`EditFailure`] naming the path. Returns the new text, its typed config and the typed config the
/// edit was made on.
///
/// The whole read, edit and write runs under an exclusive lock on a lock
/// file next to the config (see [`lock_config`]), so two editors (say, the
/// tray toggling `[mic] enabled` and another process editing a sound) never
/// both edit the same version and lose one change: the second one reads the
/// file the first one wrote.
pub fn update_config(
    path: &Path,
    edit: impl FnOnce(&mut DocumentMut, &RawConfig) -> Result<(), EditError>,
) -> Result<Committed, EditFailure> {
    // Write through a symlink to the file it points at.
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let failed = |step| EditFailure::Update {
        path: path.clone(),
        step,
    };
    let _lock = lock_config(&path).map_err(failed)?;
    let text =
        fs::read_to_string(&path).map_err(|err| failed(UpdateStep::Read(err.to_string())))?;
    let before = parse_detail(&text).map_err(|detail| failed(UpdateStep::Parse(detail)))?;
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|err: toml_edit::TomlError| failed(UpdateStep::Parse(err.to_string())))?;
    edit(&mut doc, &before).map_err(|error| EditFailure::Edit {
        path: path.clone(),
        error,
    })?;
    let text = doc.to_string();
    let raw = parse_detail(&text).map_err(|detail| failed(UpdateStep::WouldBeInvalid(detail)))?;
    replace_file(&path, &text).map_err(|err| failed(UpdateStep::Write(err.to_string())))?;
    Ok(Committed { text, raw, before })
}

/// How long [`update_config`] waits for another editor's lock. An edit holds
/// it only for a read and a write of a small local file, so this is reached
/// only if that editor hangs; the edit then fails rather than block the
/// tray's event loop.
const LOCK_TIMEOUT: Duration = Duration::from_secs(5);

/// How often a lock held by another editor is tried again.
const LOCK_RETRY: Duration = Duration::from_millis(10);

/// Takes the exclusive edit lock of the config file at `path` (already
/// canonical): an OS file lock on the hidden `.<name>.lock` in the same
/// directory, created if missing and never removed (removing it would let
/// two editors lock different files). A separate file, because the config
/// itself is replaced by a rename on every save. Released when the returned
/// file is dropped, also when the process dies.
fn lock_config(path: &Path) -> Result<File, UpdateStep> {
    let name = path.file_name().ok_or(UpdateStep::NoFileName)?;
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_file_name(lock_name(name)))
        .map_err(|err| UpdateStep::Lock(err.to_string()))?;
    let deadline = Instant::now() + LOCK_TIMEOUT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(LOCK_RETRY);
            }
            Err(TryLockError::WouldBlock) => return Err(UpdateStep::LockBusy),
            Err(TryLockError::Error(err)) => return Err(UpdateStep::Lock(err.to_string())),
        }
    }
}

/// The lock file name for config file `name`: hidden, in the same directory.
fn lock_name(name: &OsStr) -> OsString {
    let mut lock = OsString::from(".");
    lock.push(name);
    lock.push(".lock");
    lock
}

/// Replaces `value` with `new`, keeping its spacing and any trailing comment
/// on the line.
pub fn replace_value(value: &mut Value, new: Value) {
    let decor = value.decor().clone();
    *value = new;
    *value.decor_mut() = decor;
}

/// Replaces `path` with `text` through a temp file and a rename.
///
/// The temp file has a name no other writer uses (see [`create_temp`]), so
/// even writers that do not share [`update_config`]'s lock each rename a
/// complete file of their own and the file is never a mix of two.
pub fn replace_file(path: &Path, text: &str) -> std::io::Result<()> {
    let name = path.file_name().ok_or_else(|| {
        std::io::Error::new(
            ErrorKind::InvalidInput,
            format!("path {} has no file name", path.display()),
        )
    })?;
    let pid = std::process::id();
    let candidates = std::iter::repeat_with(|| TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed))
        .take(TEMP_ATTEMPTS)
        .map(|seq| path.with_file_name(temp_name(name, pid, seq)));
    let (tmp, mut file) = create_temp(candidates)?;
    let written = (|| -> std::io::Result<()> {
        file.write_all(text.as_bytes())?;
        if let Ok(meta) = fs::metadata(path) {
            file.set_permissions(meta.permissions())?;
        }
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if let Err(err) = written {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// Numbers the temp files of this process.
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// How many temp names a save tries before it gives up.
const TEMP_ATTEMPTS: usize = 16;

/// The temp file name for config file `name`: hidden, in the same directory
/// (so the rename stays on one file system), unique per process and save.
fn temp_name(name: &OsStr, pid: u32, seq: u64) -> OsString {
    let mut tmp = OsString::from(".");
    tmp.push(name);
    tmp.push(format!(".{pid}.{seq}.tmp"));
    tmp
}

/// Creates the first of `candidates` that does not exist yet. Never opens an
/// existing file, so it cannot truncate or write into another writer's temp
/// file (or a stale one a crash left behind).
fn create_temp(candidates: impl IntoIterator<Item = PathBuf>) -> std::io::Result<(PathBuf, File)> {
    let mut last = None;
    for candidate in candidates {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => last = Some(err),
            Err(err) => return Err(err),
        }
    }
    Err(last
        .unwrap_or_else(|| std::io::Error::new(ErrorKind::AlreadyExists, "no free temp file name")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_edit::ConfigEdit;
    use crate::test_support::TempDir;

    /// Sets `[mic] enabled` through the one edit path.
    fn set_mic_enabled(path: &Path, enabled: bool) -> Result<(), EditFailure> {
        crate::config_edit::edit_config(path, ConfigEdit::SetMicEnabled(enabled)).map(drop)
    }

    /// The failed step of `err`, an update of the config at `path`.
    fn step_of(err: &EditFailure, path: &Path) -> UpdateStep {
        match err {
            EditFailure::Update { path: at, step } => {
                assert_eq!(at, &fs::canonicalize(path).unwrap());
                step.clone()
            }
            other => panic!("not an update failure: {other:?}"),
        }
    }

    fn write_config(dir: &TempDir, text: &str) -> PathBuf {
        let path = dir.path().join("config.toml");
        fs::write(&path, text).unwrap();
        path
    }

    /// The names of the files in `dir`, sorted.
    fn files_in(dir: &TempDir) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn default_template_lists_the_builtin_set_with_rimshot_on_a_hotkey() {
        let raw = parse(DEFAULT_CONFIG).unwrap();
        assert_eq!(raw.master_gain, DEFAULT_MASTER_GAIN);
        assert_eq!(raw.stop_all_hotkey.as_deref(), Some("CmdOrCtrl+Shift+0"));
        let expected: Vec<(String, String)> = BUILTIN_SOUNDS
            .iter()
            .filter(|entry| entry.name != "demo")
            .map(|entry| (entry.label.to_owned(), entry.path.to_owned()))
            .collect();
        assert_eq!(expected.len(), BUILTIN_SOUNDS.len() - 1);
        let listed: Vec<(String, String)> = raw
            .sounds
            .iter()
            .map(|sound| (sound.name.clone(), sound.path.clone()))
            .collect();
        assert_eq!(listed, expected);
        assert_eq!(raw.sounds[0].name, "Rimshot");
        assert_eq!(raw.sounds[0].hotkey.as_deref(), Some("CmdOrCtrl+Shift+1"));
        for sound in &raw.sounds[1..] {
            assert_eq!(sound.hotkey, None, "{}", sound.name);
        }
        for sound in &raw.sounds {
            assert_eq!(sound.gain, 1.0, "{}", sound.name);
            assert!(
                matches!(
                    SoundSource::resolve(&sound.path, Path::new(".")),
                    Ok(SoundSource::Builtin(_))
                ),
                "{}",
                sound.path
            );
        }
        // The file example stays commented out.
        assert!(DEFAULT_CONFIG.contains("# hotkey = \"CmdOrCtrl+Shift+2\""));
        assert_eq!(raw.mic, RawMic::default());
        // The setting is documented, commented out, and means true.
        assert!(DEFAULT_CONFIG.contains("\n# minimize_to_tray = true\n"));
        assert!(raw.minimize_to_tray);
        // The old dialog's wording is gone.
        assert!(!DEFAULT_CONFIG.contains("Settings…"));
        assert!(!DEFAULT_CONFIG.contains("Add built-in"));
        assert!(!DEFAULT_CONFIG.contains("settings window"));
    }

    #[test]
    fn minimize_to_tray_defaults_to_true_and_parses_both_values() {
        assert!(parse("").unwrap().minimize_to_tray);
        assert!(parse("master_gain = 0.5\n").unwrap().minimize_to_tray);
        assert!(parse("minimize_to_tray = true\n").unwrap().minimize_to_tray);
        assert!(
            !parse("minimize_to_tray = false\n")
                .unwrap()
                .minimize_to_tray
        );
        let err = parse("minimize_to_tray = \"no\"\n").unwrap_err();
        assert!(format!("{err:#}").contains("minimize_to_tray"), "{err:#}");
    }

    #[test]
    fn no_mic_table_means_mic_off() {
        let raw = parse("master_gain = 0.5\n").unwrap();
        assert_eq!(
            raw.mic,
            RawMic {
                enabled: false,
                virtual_device: None,
                sound_gain: 1.0,
                mic_gain: 1.0,
            }
        );
    }

    #[test]
    fn mic_table_parses_with_partial_keys() {
        let raw = parse("[mic]\nenabled = true\nvirtual_device = \"Cable\"\n").unwrap();
        assert!(raw.mic.enabled);
        assert_eq!(raw.mic.virtual_device.as_deref(), Some("Cable"));
        assert_eq!(raw.mic.sound_gain, 1.0);
        assert_eq!(raw.mic.mic_gain, 1.0);
        let err = parse("[mic]\nenabled = \"yes\"\n").unwrap_err();
        assert!(format!("{err:#}").contains("enabled"), "{err:#}");
    }

    #[test]
    fn mic_config_default_uses_the_platform_device() {
        let mic = MicConfig::default();
        assert!(!mic.enabled);
        assert_eq!(mic.virtual_device, platform::default_virtual_device());
        assert_eq!((mic.sound_gain, mic.mic_gain), (1.0, 1.0));
    }

    #[test]
    fn only_the_implicit_target_takes_the_platform_uid() {
        const UID: &str = "SoundBaboundMic_Device_UID";
        assert_eq!(implicit_uid(false, Some(UID)), Some(UID));
        assert_eq!(implicit_uid(true, Some(UID)), None);
        assert_eq!(implicit_uid(false, None), None);
        assert_eq!(implicit_uid(true, None), None);

        // The table and its target agree, on the platform's UID.
        let implicit = MicConfig::default();
        assert_eq!(
            implicit.device_uid(),
            platform::default_virtual_device_uid()
        );
        assert_eq!(implicit.target().uid(), implicit.device_uid());
        let explicit = MicConfig {
            device_explicit: true,
            ..MicConfig::default()
        };
        assert_eq!(explicit.device_uid(), None);
        assert_eq!(explicit.target().uid(), None);
    }

    #[test]
    fn temp_names_differ_per_process_and_save() {
        let name = OsStr::new("config.toml");
        assert_eq!(temp_name(name, 7, 3), ".config.toml.7.3.tmp");
        assert_ne!(temp_name(name, 7, 3), temp_name(name, 7, 4));
        assert_ne!(temp_name(name, 7, 3), temp_name(name, 8, 3));
    }

    #[test]
    fn create_temp_never_opens_an_existing_file() {
        let dir = TempDir::new("config-temp-busy");
        // Another writer's temp file (or a stale one) holds the first name.
        let busy = dir.path().join(".config.toml.1.0.tmp");
        fs::write(&busy, "someone else's").unwrap();
        let free = dir.path().join(".config.toml.1.1.tmp");
        let (tmp, file) = create_temp([busy.clone(), free.clone()]).unwrap();
        drop(file);
        assert_eq!(tmp, free);
        assert_eq!(fs::read_to_string(&busy).unwrap(), "someone else's");

        let err = create_temp([busy.clone()]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&busy).unwrap(), "someone else's");
    }

    #[test]
    fn concurrent_saves_never_mix_and_leave_no_temp_file() {
        let dir = TempDir::new("config-mic-concurrent");
        let path = write_config(&dir, DEFAULT_CONFIG);
        let savers: Vec<_> = (0..8)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for _ in 0..10 {
                        set_mic_enabled(&path, i % 2 == 0).unwrap();
                    }
                })
            })
            .collect();
        for saver in savers {
            saver.join().unwrap();
        }
        let text = fs::read_to_string(&path).unwrap();
        // One whole file from one of the writers.
        assert!(
            text == DEFAULT_CONFIG
                || text == DEFAULT_CONFIG.replace("enabled = false", "enabled = true"),
            "{text}"
        );
        assert_eq!(files_in(&dir), [".config.toml.lock", "config.toml"]);
    }

    #[test]
    fn concurrent_edits_never_lose_an_update() {
        let dir = TempDir::new("config-concurrent-edits");
        let path = write_config(&dir, "count = 0\n");
        let editors: Vec<_> = (0..8)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for _ in 0..10 {
                        update_config(&path, |doc, _| {
                            let count = doc["count"].as_integer().unwrap_or(0);
                            // Widen the window between the read and the write.
                            std::thread::sleep(Duration::from_millis(2));
                            doc["count"] = toml_edit::value(count + 1);
                            Ok(())
                        })
                        .unwrap();
                    }
                })
            })
            .collect();
        for editor in editors {
            editor.join().unwrap();
        }
        let doc: DocumentMut = fs::read_to_string(&path).unwrap().parse().unwrap();
        assert_eq!(doc["count"].as_integer(), Some(80));
    }

    #[test]
    fn an_edit_waits_for_the_lock_and_fails_after_the_timeout() {
        let dir = TempDir::new("config-lock-held");
        let path = write_config(&dir, DEFAULT_CONFIG);
        let held = lock_config(&path).unwrap();
        let started = Instant::now();
        let err = set_mic_enabled(&path, true).unwrap_err();
        assert!(started.elapsed() >= LOCK_TIMEOUT);
        assert_eq!(step_of(&err, &path), UpdateStep::LockBusy);
        assert_eq!(
            format!("{err:#}"),
            format!(
                "failed to lock config {}: another editor holds the config lock",
                fs::canonicalize(&path).unwrap().display()
            )
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), DEFAULT_CONFIG);
        drop(held);
        set_mic_enabled(&path, true).unwrap();
        assert!(
            parse(&fs::read_to_string(&path).unwrap())
                .unwrap()
                .mic
                .enabled
        );
    }

    #[test]
    fn a_failed_rename_removes_the_temp_file() {
        let dir = TempDir::new("config-rename-fails");
        // A non-empty directory cannot be replaced by a file.
        let target = dir.path().join("config.toml");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("keep"), "x").unwrap();
        assert!(replace_file(&target, "[mic]\n").is_err());
        assert_eq!(files_in(&dir), ["config.toml"]);
    }

    #[test]
    fn set_mic_enabled_leaves_other_temp_files_alone() {
        let dir = TempDir::new("config-mic-other-temp");
        let path = write_config(&dir, DEFAULT_CONFIG);
        // The fixed name the old code truncated.
        let other = dir.path().join(".config.toml.tmp");
        fs::write(&other, "in flight").unwrap();
        set_mic_enabled(&path, true).unwrap();
        assert!(
            parse(&fs::read_to_string(&path).unwrap())
                .unwrap()
                .mic
                .enabled
        );
        assert_eq!(fs::read_to_string(&other).unwrap(), "in flight");
        assert_eq!(
            files_in(&dir),
            [".config.toml.lock", ".config.toml.tmp", "config.toml"]
        );
    }

    #[test]
    fn missing_optional_fields_take_defaults() {
        let raw = parse("[[sound]]\nname = \"a\"\npath = \"a.wav\"\n").unwrap();
        assert_eq!(raw.master_gain, 0.5);
        assert_eq!(raw.stop_all_hotkey, None);
        assert_eq!(
            raw.sounds,
            vec![RawSound {
                name: "a".into(),
                path: "a.wav".into(),
                hotkey: None,
                gain: 1.0,
            }]
        );
    }

    #[test]
    fn the_master_gain_defaults_to_one_half() {
        assert_eq!(DEFAULT_MASTER_GAIN, 0.5);
        assert_eq!(parse(DEFAULT_CONFIG).unwrap().master_gain, 0.5);
        assert!(
            DEFAULT_CONFIG.contains("# Default: 0.5.\nmaster_gain = 0.5\n"),
            "the template documents and sets 0.5"
        );
        assert_eq!(parse("").unwrap().master_gain, 0.5);
        assert_eq!(parse("[mic]\nenabled = true\n").unwrap().master_gain, 0.5);
        assert_eq!(RawConfig::default().master_gain, 0.5);
    }

    #[test]
    fn an_explicit_master_gain_of_one_is_kept() {
        assert_eq!(parse("master_gain = 1.0\n").unwrap().master_gain, 1.0);
    }

    #[test]
    fn the_sound_and_mic_gains_still_default_to_one() {
        let raw =
            parse("[mic]\nenabled = true\n[[sound]]\nname = \"a\"\npath = \"a.wav\"\n").unwrap();
        assert_eq!(raw.sounds[0].gain, 1.0);
        assert_eq!(raw.mic.sound_gain, 1.0);
        assert_eq!(raw.mic.mic_gain, 1.0);
        assert_eq!(RawMic::default().sound_gain, 1.0);
        assert_eq!(RawMic::default().mic_gain, 1.0);
        assert_eq!(MicConfig::default().sound_gain, 1.0);
        assert_eq!(MicConfig::default().mic_gain, 1.0);
        let template = parse(DEFAULT_CONFIG).unwrap();
        assert_eq!(template.mic.sound_gain, 1.0);
        assert_eq!(template.mic.mic_gain, 1.0);
        assert!(template.sounds.iter().all(|sound| sound.gain == 1.0));
    }

    #[test]
    fn empty_file_is_a_valid_empty_config() {
        assert_eq!(parse("").unwrap(), RawConfig::default());
    }

    #[test]
    fn malformed_toml_gives_readable_error() {
        let err = parse("master_gain = \n[[sound]\n").unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.starts_with("invalid config"), "{msg}");
        assert!(msg.contains("line"), "error should point at a line: {msg}");
    }

    #[test]
    fn wrong_type_gives_readable_error() {
        let err = parse("master_gain = \"loud\"\n").unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("master_gain"), "{msg}");
    }

    #[test]
    fn missing_required_field_is_an_error() {
        let err = parse("[[sound]]\nname = \"a\"\n").unwrap_err();
        assert!(format!("{err:#}").contains("path"));
    }

    #[test]
    fn load_missing_file_names_the_path() {
        let err = load(Path::new("/definitely/not/here/config.toml")).unwrap_err();
        assert!(format!("{err:#}").contains("/definitely/not/here/config.toml"));
    }

    #[test]
    fn resolve_builtin_demo() {
        let dir = Path::new("/cfg");
        assert_eq!(
            SoundSource::resolve("builtin:demo", dir),
            Ok(SoundSource::Builtin(DEMO))
        );
        assert_eq!(
            SoundSource::resolve(" BUILTIN:Demo ", dir),
            Ok(SoundSource::Builtin(DEMO))
        );
    }

    #[test]
    fn resolve_absolute_path_as_is() {
        let abs = std::env::temp_dir().join("x.wav");
        assert!(abs.is_absolute());
        assert_eq!(
            SoundSource::resolve(abs.to_str().unwrap(), Path::new("/cfg")),
            Ok(SoundSource::File(abs))
        );
    }

    #[test]
    fn resolve_relative_path_joins_config_dir() {
        let dir = std::env::temp_dir().join("cfg");
        assert_eq!(
            SoundSource::resolve("sounds/a.wav", &dir),
            Ok(SoundSource::File(dir.join("sounds/a.wav")))
        );
    }

    #[test]
    fn resolve_rejects_empty_and_unknown_builtin() {
        let dir = Path::new("/cfg");
        assert_eq!(
            SoundSource::resolve("  ", dir),
            Err(ResolveError::EmptyPath)
        );
        let err = SoundSource::resolve("builtin:nope", dir)
            .unwrap_err()
            .to_string();
        assert!(err.contains("builtin:nope"), "{err}");
        for text in ["builtin:", "builtin: airhorn"] {
            let err = SoundSource::resolve(text, dir).unwrap_err().to_string();
            assert!(err.contains("available:"), "{text}: {err}");
        }
    }

    #[test]
    fn unknown_builtin_lists_the_available_names() {
        let err = SoundSource::resolve("builtin:nope", Path::new("/cfg"))
            .unwrap_err()
            .to_string();
        for entry in BUILTIN_SOUNDS {
            assert!(err.contains(entry.path), "{err} lacks {}", entry.path);
        }
    }

    #[test]
    fn builtin_prefix_and_name_are_case_insensitive() {
        let dir = Path::new("/cfg");
        assert_eq!(
            SoundSource::resolve("BUILTIN:DEMO", dir),
            Ok(SoundSource::Builtin(DEMO))
        );
        let airhorn = builtin("airhorn").unwrap();
        assert_eq!(
            SoundSource::resolve("BUILTIN:AirHorn", dir),
            Ok(SoundSource::Builtin(airhorn))
        );
        assert_eq!(builtin("AIRHORN"), Some(airhorn));
        assert_eq!(builtin("nope"), None);
        // A non-ASCII path shorter or longer than the prefix is still a path.
        assert!(matches!(
            SoundSource::resolve("é.wav", dir),
            Ok(SoundSource::File(_))
        ));
    }

    #[test]
    fn builtin_equality_and_debug_use_the_name_only() {
        let airhorn = builtin("airhorn").unwrap();
        assert_eq!(airhorn, builtin("airhorn").unwrap());
        assert_ne!(airhorn, DEMO);
        let text = format!("{airhorn:?}");
        assert!(text.contains("airhorn"), "{text}");
        assert!(text.len() < 100, "bytes must not print: {text}");
    }

    #[test]
    fn builtin_demo_decodes() {
        let sound = SoundSource::Builtin(DEMO).load().unwrap();
        assert_eq!(sound.sample_rate(), 44_100);
        assert_eq!(sound.channels(), 1);
        assert!(sound.frames() > 0);
    }

    #[test]
    fn every_builtin_decodes_with_frames() {
        for entry in BUILTIN_SOUNDS {
            let sound = SoundSource::Builtin(entry)
                .load()
                .unwrap_or_else(|err| panic!("{} fails to decode: {err}", entry.path));
            assert!(sound.frames() > 0, "{} is empty", entry.path);
            assert_eq!(sound.label(), entry.path);
        }
    }

    #[test]
    fn builtin_names_are_unique_valid_and_labelled() {
        let mut seen = std::collections::HashSet::new();
        for entry in BUILTIN_SOUNDS {
            assert!(seen.insert(entry.name), "duplicate {}", entry.name);
            assert!(
                !entry.name.is_empty()
                    && entry
                        .name
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "bad name {:?}",
                entry.name
            );
            assert_eq!(entry.path, format!("builtin:{}", entry.name));
            assert!(
                !entry.label.trim().is_empty(),
                "{} has no label",
                entry.name
            );
        }
        assert_eq!(BUILTIN_SOUNDS[0].name, "demo");
        assert_eq!(BUILTIN_SOUNDS[1].name, "rimshot");
        assert_eq!(DEFAULT_SOUND, builtin("rimshot").unwrap());
        assert_eq!(BUILTIN_SOUNDS.len(), 13);
    }

    #[test]
    fn every_builtin_lasts_at_most_six_seconds() {
        for entry in BUILTIN_SOUNDS {
            let sound = SoundSource::Builtin(entry).load().unwrap();
            let seconds = sound.frames() as f64 / f64::from(sound.sample_rate());
            assert!(seconds <= 6.0, "{} lasts {seconds} s", entry.path);
        }
    }

    #[test]
    fn builtin_bytes_stay_within_the_budget() {
        let total: usize = BUILTIN_SOUNDS.iter().map(|entry| entry.bytes.len()).sum();
        assert!(total < 600_000, "built-in sounds take {total} bytes");
    }

    fn sounds_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/sounds")
    }

    #[test]
    fn sources_md_lists_exactly_the_registry_without_the_demo() {
        let text = fs::read_to_string(sounds_dir().join("SOURCES.md")).unwrap();
        let rows: Vec<&str> = text
            .lines()
            .filter(|line| line.starts_with("| `builtin:"))
            .collect();
        for row in &rows {
            assert!(row.ends_with("| CC0 1.0 |"), "not CC0: {row}");
        }
        // `SOURCES.md` follows `sources.txt` order and the registry follows
        // display order, so they are compared as sets.
        let listed: Vec<&str> = rows
            .iter()
            .filter_map(|row| row.strip_prefix("| `builtin:")?.split('`').next())
            .collect();
        let listed_set: std::collections::BTreeSet<&str> = listed.iter().copied().collect();
        assert_eq!(listed_set.len(), listed.len(), "duplicate row: {listed:?}");
        let expected: std::collections::BTreeSet<&str> = BUILTIN_SOUNDS
            .iter()
            .filter(|entry| entry.name != "demo")
            .map(|entry| entry.name)
            .collect();
        assert_eq!(listed_set, expected);
    }

    #[test]
    fn the_ogg_files_in_the_assets_folder_are_the_registry_without_the_demo() {
        let mut found = std::collections::BTreeSet::new();
        for item in fs::read_dir(sounds_dir()).unwrap() {
            let path = item.unwrap().path();
            if path.extension().and_then(OsStr::to_str) != Some("ogg") {
                continue;
            }
            let stem = path.file_stem().and_then(OsStr::to_str).unwrap();
            found.insert(stem.to_owned());
        }
        let expected: std::collections::BTreeSet<String> = BUILTIN_SOUNDS
            .iter()
            .filter(|entry| entry.name != "demo")
            .map(|entry| entry.name.to_owned())
            .collect();
        assert_eq!(found, expected);
    }

    #[test]
    fn missing_file_source_fails_to_load() {
        let src = SoundSource::File(PathBuf::from("/definitely/not/here.wav"));
        assert!(matches!(src.load(), Err(LoadError::Io { .. })));
    }

    #[test]
    fn an_update_of_a_file_that_cannot_be_read_names_the_read() {
        let dir = TempDir::new("config-english-update-read");
        // A directory where the file should be: the lock is taken, the read
        // fails.
        let path = dir.path().join("config.toml");
        fs::create_dir(&path).unwrap();
        let canonical = fs::canonicalize(&path).unwrap();
        let io = fs::read_to_string(&canonical).unwrap_err();
        let err = set_mic_enabled(&path, true).unwrap_err();
        assert_eq!(step_of(&err, &path), UpdateStep::Read(io.to_string()));
        assert_eq!(
            format!("{err:#}"),
            format!("failed to read config {}: {io}", canonical.display())
        );
    }

    #[test]
    fn an_update_of_a_file_that_does_not_parse_names_the_update() {
        let dir = TempDir::new("config-english-update-parse");
        let text = "master_gain = [\n";
        let path = write_config(&dir, text);
        let canonical = fs::canonicalize(&path).unwrap();
        let toml = toml::from_str::<RawConfig>(text).unwrap_err();
        let err = set_mic_enabled(&path, true).unwrap_err();
        assert_eq!(step_of(&err, &path), UpdateStep::Parse(toml.to_string()));
        assert_eq!(
            format!("{err:#}"),
            format!(
                "failed to update config {}: invalid config: {toml}",
                canonical.display()
            )
        );
    }

    #[test]
    fn an_update_that_would_leave_an_invalid_config_says_so() {
        let dir = TempDir::new("config-english-update-invalid");
        let path = write_config(&dir, DEFAULT_CONFIG);
        let canonical = fs::canonicalize(&path).unwrap();
        let mut written = String::new();
        let err = update_config(&path, |doc, _| {
            doc["master_gain"] = toml_edit::value("loud");
            written = doc.to_string();
            Ok(())
        })
        .unwrap_err();
        let toml = toml::from_str::<RawConfig>(&written).unwrap_err();
        assert_eq!(
            step_of(&err, &path),
            UpdateStep::WouldBeInvalid(toml.to_string())
        );
        assert_eq!(
            format!("{err:#}"),
            format!(
                "failed to update config {}: the edit would leave an invalid config: \
                 invalid config: {toml}",
                canonical.display()
            )
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), DEFAULT_CONFIG);
    }

    #[cfg(unix)]
    #[test]
    fn an_update_that_cannot_write_names_the_write() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new("config-english-update-write");
        let path = write_config(&dir, DEFAULT_CONFIG);
        let canonical = fs::canonicalize(&path).unwrap();
        // The lock file exists; then no temp file can be created.
        set_mic_enabled(&path, false).unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
        let io = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.path().join("probe"))
            .unwrap_err();
        let result = set_mic_enabled(&path, true);
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        let err = result.unwrap_err();
        assert_eq!(step_of(&err, &path), UpdateStep::Write(io.to_string()));
        assert_eq!(
            format!("{err:#}"),
            format!("failed to write config {}: {io}", canonical.display())
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_path_without_a_file_name_fails_at_the_lock() {
        let err = set_mic_enabled(Path::new("/"), true).unwrap_err();
        assert_eq!(
            err,
            EditFailure::Update {
                path: PathBuf::from("/"),
                step: UpdateStep::NoFileName
            }
        );
        assert_eq!(err.to_string(), "failed to lock config /: no file name");
    }

    #[test]
    fn every_update_step_renders_in_both_languages() {
        let path = Path::new("/cfg/config.toml");
        let cases = [
            (
                UpdateStep::LockBusy,
                "failed to lock config /cfg/config.toml: another editor holds the config lock",
                "не удалось заблокировать конфигурацию /cfg/config.toml: её заблокировал \
                 другой редактор",
            ),
            (
                UpdateStep::Lock("Permission denied".to_owned()),
                "failed to lock config /cfg/config.toml: Permission denied",
                "не удалось заблокировать конфигурацию /cfg/config.toml: Permission denied",
            ),
            (
                UpdateStep::NoFileName,
                "failed to lock config /cfg/config.toml: no file name",
                "не удалось заблокировать конфигурацию /cfg/config.toml: в пути нет имени файла",
            ),
            (
                UpdateStep::Read("Is a directory".to_owned()),
                "failed to read config /cfg/config.toml: Is a directory",
                "не удалось прочитать конфигурацию /cfg/config.toml: Is a directory",
            ),
            (
                UpdateStep::Parse("expected `=`".to_owned()),
                "failed to update config /cfg/config.toml: invalid config: expected `=`",
                "не удалось изменить конфигурацию /cfg/config.toml: ошибка в конфигурации: \
                 expected `=`",
            ),
            (
                UpdateStep::WouldBeInvalid("expected `=`".to_owned()),
                "failed to update config /cfg/config.toml: the edit would leave an invalid \
                 config: invalid config: expected `=`",
                "не удалось изменить конфигурацию /cfg/config.toml: после изменения \
                 конфигурация стала бы недопустимой: ошибка в конфигурации: expected `=`",
            ),
            (
                UpdateStep::Write("disk full".to_owned()),
                "failed to write config /cfg/config.toml: disk full",
                "не удалось записать конфигурацию /cfg/config.toml: disk full",
            ),
        ];
        for (step, en, ru) in cases {
            let failure = EditFailure::Update {
                path: path.to_owned(),
                step: step.clone(),
            };
            assert_eq!(failure.to_string(), en, "{step:?}");
            assert_eq!(failure.text().render(Lang::En), en, "{step:?}");
            assert_eq!(failure.text().render(Lang::Ru), ru, "{step:?}");
        }
    }

    #[test]
    fn a_load_error_renders_in_both_languages() {
        let read = ConfigLoadError {
            path: PathBuf::from("/cfg/config.toml"),
            kind: ConfigLoadKind::Read("Is a directory".to_owned()),
        };
        assert_eq!(
            read.to_string(),
            "failed to read config /cfg/config.toml: Is a directory"
        );
        assert_eq!(
            read.text().render(Lang::Ru),
            "не удалось прочитать конфигурацию /cfg/config.toml: Is a directory"
        );
        let parse = ConfigLoadError {
            path: PathBuf::from("/cfg/config.toml"),
            kind: ConfigLoadKind::Parse("expected `=`".to_owned()),
        };
        assert_eq!(
            parse.to_string(),
            "failed to parse config /cfg/config.toml: invalid config: expected `=`"
        );
        assert_eq!(
            parse.text().render(Lang::Ru),
            "не удалось разобрать конфигурацию /cfg/config.toml: ошибка в конфигурации: \
             expected `=`"
        );
        // A reload's failure is the load error, unchanged.
        let failure = EditFailure::Load(parse.clone());
        assert_eq!(failure.to_string(), parse.to_string());
        assert_eq!(failure.text(), parse.text());
    }

    #[test]
    fn an_unknown_built_in_and_an_empty_path_read_as_today() {
        let unknown = SoundSource::resolve("builtin:nope", Path::new("/cfg")).unwrap_err();
        assert_eq!(
            unknown,
            ResolveError::UnknownBuiltin {
                raw: "builtin:nope".to_owned()
            }
        );
        assert_eq!(
            unknown.to_string(),
            "unknown built-in sound \"builtin:nope\"; available: builtin:demo, \
             builtin:rimshot, builtin:airhorn, builtin:drumroll, builtin:crickets, \
             builtin:applause, builtin:sad-trombone, builtin:bell, builtin:buzzer, \
             builtin:ding, builtin:boing, builtin:laugh, builtin:slide-whistle"
        );
        assert_eq!(unknown.text().render(Lang::En), unknown.to_string());
        assert_eq!(
            unknown.text().render(Lang::Ru),
            "неизвестный встроенный звук \"builtin:nope\"; доступны: builtin:demo, \
             builtin:rimshot, builtin:airhorn, builtin:drumroll, builtin:crickets, \
             builtin:applause, builtin:sad-trombone, builtin:bell, builtin:buzzer, \
             builtin:ding, builtin:boing, builtin:laugh, builtin:slide-whistle"
        );
        let empty = SoundSource::resolve("  ", Path::new("/cfg")).unwrap_err();
        assert_eq!(empty, ResolveError::EmptyPath);
        assert_eq!(empty.to_string(), "path is empty");
        assert_eq!(empty.text().render(Lang::En), "path is empty");
        assert_eq!(empty.text().render(Lang::Ru), "путь пуст");
    }
}
