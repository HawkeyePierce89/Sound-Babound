//! What the tray menu and the global hotkeys do.
//!
//! This module is UI-free: it maps menu item ids and hotkey ids to
//! [`Action`]s, owns the decoded sounds, and applies a config to anything
//! implementing [`AudioControl`]. The tray only wires events to it.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use babound_engine::{BuildErrorKind, CaptureStatus, Engine, MicSettings, MicStatus, Sound};
use global_hotkey::hotkey::HotKey;

use crate::config::{self, DEFAULT_CONFIG, MicConfig, RawConfig, ResolvedConfig};
use crate::config_edit::{ConfigEdit, edit_config};
use crate::platform::MicrophoneAccess;
use crate::sound_list::{self, DecodeCache, IdCounter, SoundId, SoundList};
use crate::{hotkeys, platform};

/// Something the tray can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Play this sound of the board's list.
    Play(SoundId),
    StopAll,
    /// Turn the virtual mic on or off, and save that to the config.
    ToggleMic,
    Reload,
    OpenConfigFolder,
    Quit,
}

/// Menu id of the "Stop all" item.
pub const MENU_STOP_ALL: &str = "stop-all";
/// Menu id of the "Mic to call" item.
pub const MENU_TOGGLE_MIC: &str = "toggle-mic";
/// Menu id of the "Reload config" item.
pub const MENU_RELOAD: &str = "reload";
/// Menu id of the "Open config folder" item.
pub const MENU_OPEN_CONFIG: &str = "open-config";
/// Menu id of the "Quit" item.
pub const MENU_QUIT: &str = "quit";

/// Menu id of the sound `id`.
pub fn sound_menu_id(id: SoundId) -> String {
    format!("sound-{id}")
}

/// A sound as listed in the tray menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundItem {
    pub id: SoundId,
    pub menu_id: String,
    pub label: String,
    /// The hotkey to register for it: the one it claimed, and only if it can
    /// play.
    pub hotkey: Option<HotKey>,
    /// Why it cannot play (an unknown built-in, or a missing or undecodable
    /// file); `None` if it can.
    pub unplayable: Option<String>,
}

impl SoundItem {
    pub fn new(
        id: SoundId,
        label: &str,
        hotkey: Option<HotKey>,
        unplayable: Option<String>,
    ) -> SoundItem {
        SoundItem {
            id,
            menu_id: sound_menu_id(id),
            label: label.to_owned(),
            hotkey,
            unplayable,
        }
    }
}

/// Maps menu item ids and hotkey ids to actions for one config.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionMap {
    sound_items: Vec<SoundItem>,
    menu: HashMap<String, Action>,
    hotkeys: HashMap<u32, Action>,
    hotkey_list: Vec<HotKey>,
    master_gain: f32,
    mic: MicConfig,
}

impl ActionMap {
    /// Builds the map from `config`'s gain, mic and stop-all hotkey and
    /// the sounds in display order. Item `id` becomes [`Action::Play`]`(id)`.
    /// Every sound gets a menu item, including those whose hotkey was
    /// skipped during validation and those that cannot play.
    pub fn new(config: &ResolvedConfig, sound_items: Vec<SoundItem>) -> ActionMap {
        let mut menu = HashMap::new();
        let mut hotkeys = HashMap::new();
        let mut hotkey_list = Vec::new();

        for item in &sound_items {
            menu.insert(item.menu_id.clone(), Action::Play(item.id));
            if let Some(hotkey) = item.hotkey {
                hotkeys.insert(hotkey.id(), Action::Play(item.id));
                hotkey_list.push(hotkey);
            }
        }
        if let Some(hotkey) = config.stop_all_hotkey {
            hotkeys.insert(hotkey.id(), Action::StopAll);
            hotkey_list.push(hotkey);
        }
        for (id, action) in [
            (MENU_STOP_ALL, Action::StopAll),
            (MENU_TOGGLE_MIC, Action::ToggleMic),
            (MENU_RELOAD, Action::Reload),
            (MENU_OPEN_CONFIG, Action::OpenConfigFolder),
            (MENU_QUIT, Action::Quit),
        ] {
            menu.insert(id.to_string(), action);
        }

        ActionMap {
            sound_items,
            menu,
            hotkeys,
            hotkey_list,
            master_gain: config.master_gain,
            mic: config.mic.clone(),
        }
    }

    /// The action of a menu item, if the id is known.
    pub fn for_menu_id(&self, id: &str) -> Option<Action> {
        self.menu.get(id).copied()
    }

    /// The action of a hotkey, if the id is known.
    pub fn for_hotkey(&self, id: u32) -> Option<Action> {
        self.hotkeys.get(&id).copied()
    }

    /// The sounds in display order.
    pub fn sound_items(&self) -> &[SoundItem] {
        &self.sound_items
    }

    /// Every hotkey to register: sound hotkeys in order, then stop-all.
    pub fn hotkeys(&self) -> &[HotKey] {
        &self.hotkey_list
    }

    /// The validated (clamped) master gain.
    pub fn master_gain(&self) -> f32 {
        self.master_gain
    }

    /// The validated `[mic]` table.
    pub fn mic(&self) -> &MicConfig {
        &self.mic
    }
}

/// The audio controls the tray needs from the engine.
pub trait AudioControl {
    /// Queues a play. Returns false if the engine rejected it (no output
    /// stream, or a full command queue).
    fn play(&self, sound: &Sound, gain: f32) -> bool;
    /// Queues a master gain change. Returns false if the engine rejected it.
    fn set_master_gain(&self, gain: f32) -> bool;
    /// Turns the mic path on (`Some`), off (`None`) or changes it. Fails if
    /// the mic path cannot be started; it is then off.
    fn set_mic(&mut self, settings: Option<MicSettings>) -> Result<()>;
    /// Whether every mic path stopped so far has ended. False while a stop
    /// that timed out left a mic stream running; true for a control
    /// without threads of its own.
    fn mic_stopped(&mut self) -> bool {
        true
    }
    /// Starts a mic path that [`AudioControl::set_mic`] deferred until a
    /// stopped one had ended; does nothing otherwise. Fails if it cannot be
    /// started; it is then off.
    fn resume_mic(&mut self) -> Result<()> {
        Ok(())
    }
}

impl AudioControl for Engine {
    fn play(&self, sound: &Sound, gain: f32) -> bool {
        Engine::play(self, sound, gain)
    }

    fn set_master_gain(&self, gain: f32) -> bool {
        Engine::set_master_gain(self, gain)
    }

    fn set_mic(&mut self, settings: Option<MicSettings>) -> Result<()> {
        Engine::set_mic(self, settings).context("failed to start the mic path")
    }

    fn mic_stopped(&mut self) -> bool {
        Engine::mic_stopped(self)
    }

    fn resume_mic(&mut self) -> Result<()> {
        Engine::resume_mic(self).context("failed to start the mic path")
    }
}

/// The engine's mic settings for `mic`: `None` when the mic is off.
/// See [`settings_for`].
pub fn mic_settings(mic: &MicConfig, capture: bool) -> Option<MicSettings> {
    mic.enabled.then(|| settings_for(mic, capture))
}

/// The engine's mic settings for `mic`, whether or not it is enabled.
/// The capture refuses the platform's virtual inputs for the configured
/// device. `capture` is false when the microphone may not be opened, so the
/// mic sink carries the sounds only.
pub fn settings_for(mic: &MicConfig, capture: bool) -> MicSettings {
    MicSettings {
        device_match: mic.virtual_device.clone(),
        device_prefer: mic.device_prefer.clone(),
        excluded_inputs: platform::virtual_input_exclusions(&mic.virtual_device),
        sound_gain: mic.sound_gain,
        mic_gain: mic.mic_gain,
        capture,
    }
}

/// Turns the OS microphone permission into the `capture` flag of
/// [`mic_settings`], and warns once when a denial keeps the capture off.
///
/// The warning is logged only while the mic is enabled, and again only after
/// the permission stopped being denied in between.
#[derive(Debug, Default)]
pub struct CaptureGate {
    denial_logged: bool,
    /// The last decision, which the caller applied.
    decided: Option<bool>,
}

impl CaptureGate {
    /// Whether the capture may be opened for `mic` under `access`.
    pub fn capture(&mut self, access: MicrophoneAccess, mic: &MicConfig) -> bool {
        let allowed = access.allows_capture();
        self.decided = Some(allowed);
        if allowed {
            self.denial_logged = false;
        } else if mic.enabled && !self.denial_logged {
            self.denial_logged = true;
            tracing::warn!(
                "microphone access is denied; the virtual mic carries the sounds only. \
                 Allow Sound-Babound under System Settings > Privacy & Security > Microphone"
            );
        }
        allowed
    }
}

/// Re-reads the microphone permission (`access`) while `mic` is enabled and,
/// if it changed the capture flag since the gate's last decision, re-applies
/// the mic path with the new flag. The tray calls it on every mic poll, so a
/// permission granted or denied while the app runs (including the answer to
/// the first-run prompt) takes effect without a toggle or a reload. Returns
/// whether the mic path was re-applied.
pub fn recheck_capture(
    control: &mut impl AudioControl,
    mic: &MicConfig,
    gate: &mut CaptureGate,
    access: MicrophoneAccess,
) -> bool {
    if !mic.enabled {
        return false;
    }
    let before = gate.decided;
    let capture = gate.capture(access, mic);
    if before == Some(capture) {
        return false;
    }
    apply_mic(control, mic, capture);
    true
}

/// Applies the engine-wide parts of a config: the master gain and the mic
/// path (see [`mic_settings`] for `capture`). Called at startup and after
/// every successful reload. A mic path that fails to start is logged, and
/// the app runs without it.
pub fn apply_config(control: &mut impl AudioControl, map: &ActionMap, capture: bool) {
    if !control.set_master_gain(map.master_gain()) {
        tracing::warn!(
            master_gain = map.master_gain(),
            "engine command queue is full; master gain not applied"
        );
    }
    apply_mic(control, map.mic(), capture);
}

/// Turns the mic path on, off or changes it to match `mic`. A failure is
/// logged; the mic path is then off.
fn apply_mic(control: &mut impl AudioControl, mic: &MicConfig, capture: bool) {
    if let Err(err) = control.set_mic(mic_settings(mic, capture)) {
        tracing::error!("{err:#}; running without the mic path");
    }
}

/// The tray's "Mic to call" toggle.
///
/// Flips `[mic] enabled` on `board`, saves it to the config file at `path`
/// through [`edit_config`] and applies the mic path. A successful save takes
/// the whole `[mic]` table from the committed file. A save that fails (or no
/// known config file) is logged, and the flip still applies until the app
/// quits. `capture` decides the capture flag from the new `[mic]` config.
/// Returns whether the mic is now enabled.
pub fn toggle_mic(
    control: &mut impl AudioControl,
    board: &mut Soundboard,
    path: Option<&Path>,
    capture: impl FnOnce(&MicConfig) -> bool,
) -> bool {
    let enabled = !board.map.mic.enabled;
    board.map.mic.enabled = enabled;
    match path {
        Some(path) => match edit_config(path, ConfigEdit::SetMicEnabled(enabled)) {
            Ok(committed) => {
                let mut warnings = Vec::new();
                board.map.mic = hotkeys::resolve_mic(&committed.raw.mic, &mut warnings);
                for warning in &warnings {
                    tracing::warn!("{warning}");
                }
            }
            Err(err) => {
                tracing::warn!("{err:#}; the mic setting applies until the app quits");
            }
        },
        None => tracing::warn!(
            "the config file location is unknown; the mic setting applies until the app quits"
        ),
    }
    let mic = board.map().mic();
    let capture = capture(mic);
    apply_mic(control, mic, capture);
    tracing::info!(enabled, "virtual mic toggled");
    enabled
}

/// The text of the tray's "Mic to call" item.
pub fn mic_toggle_label(enabled: bool) -> &'static str {
    if enabled {
        "Mic to call: on"
    } else {
        "Mic to call: off"
    }
}

/// The text of the tray's mic status line. `not_found` is the platform's
/// note for a virtual device that no output matches (see
/// `platform::virtual_mic_not_found`). The capture state is appended only
/// when the microphone cannot be heard, with a short reason when the capture
/// is unavailable ([`capture_unavailable_reason`]).
pub fn mic_status_label(status: &MicStatus, not_found: &str) -> String {
    match status {
        MicStatus::Off => "Virtual mic: off".to_string(),
        MicStatus::Starting => "Virtual mic: starting".to_string(),
        MicStatus::NotFound(_) => format!("Virtual mic: {not_found}"),
        MicStatus::Failed(_) => "Virtual mic: error, see log".to_string(),
        MicStatus::Active { device, capture } => match capture {
            CaptureStatus::Running(_) | CaptureStatus::Starting => {
                format!("Virtual mic: {device} (active)")
            }
            CaptureStatus::Disabled => {
                format!("Virtual mic: {device} (active, microphone access denied)")
            }
            CaptureStatus::Unavailable { kind, .. } => format!(
                "Virtual mic: {device} (active, microphone unavailable: {})",
                capture_unavailable_reason(*kind)
            ),
        },
    }
}

/// A short reason, for the tray's status line, why the capture failed to
/// build with this kind of error. The full error is in the log.
fn capture_unavailable_reason(kind: BuildErrorKind) -> &'static str {
    match kind {
        BuildErrorKind::FeedbackExcluded => "default input is the virtual mic device",
        BuildErrorKind::NoDevice => "no input device",
        BuildErrorKind::DeviceNotFound => "input device not found",
        BuildErrorKind::UnsupportedFormat | BuildErrorKind::Backend => "error, see log",
    }
}

/// A decoded sound with its per-sound gain.
#[derive(Debug, Clone)]
struct LoadedSound {
    sound: Sound,
    gain: f32,
}

/// The sound list of one config, its decoded sounds and its [`ActionMap`].
#[derive(Debug)]
pub struct Soundboard {
    map: ActionMap,
    list: SoundList,
    /// Every row's sound, or why it cannot play.
    sounds: HashMap<SoundId, Result<LoadedSound, String>>,
    ids: IdCounter,
    cache: DecodeCache,
}

impl Soundboard {
    /// Builds the board of `resolved` with fresh ids from `ids`, decoding
    /// its sources synchronously (each once, through `cache`). A row that
    /// does not resolve or fails to decode stays listed with its reason.
    fn new(resolved: &ResolvedConfig, mut ids: IdCounter, cache: DecodeCache) -> Soundboard {
        let list = SoundList::compose(resolved, &mut ids);
        Soundboard::assemble(resolved, list, ids, cache)
    }

    fn assemble(
        resolved: &ResolvedConfig,
        list: SoundList,
        ids: IdCounter,
        mut cache: DecodeCache,
    ) -> Soundboard {
        let mut sounds = HashMap::with_capacity(list.rows().len());
        let mut items = Vec::with_capacity(list.rows().len());
        for row in list.rows() {
            let loaded = match &row.source {
                Ok(source) => cache.get(source, &row.name).map(|sound| LoadedSound {
                    sound,
                    gain: row.gain,
                }),
                Err(reason) => Err(reason.clone()),
            };
            // An unplayable row keeps its claim but registers nothing, so
            // its hotkey stays free for other apps.
            let hotkey = row.hotkey.claimed().filter(|_| loaded.is_ok());
            items.push(SoundItem::new(
                row.id,
                &row.name,
                hotkey,
                loaded.as_ref().err().cloned(),
            ));
            sounds.insert(row.id, loaded);
        }
        cache.retain_used(&list);
        Soundboard {
            map: ActionMap::new(resolved, items),
            list,
            sounds,
            ids,
            cache,
        }
    }

    /// The board of `raw`, a config living in `config_dir`, with ids from 0
    /// and an empty decode cache. Logs the validation warnings.
    pub fn load(raw: &RawConfig, config_dir: &Path) -> Soundboard {
        Soundboard::new(
            &resolve_logged(raw, config_dir),
            IdCounter::default(),
            DecodeCache::default(),
        )
    }

    /// The board of a reloaded config: fresh ids that never repeat one of
    /// this board's, and an empty decode cache, so changed files are read
    /// again.
    pub fn reloaded(&self, raw: &RawConfig, config_dir: &Path) -> Soundboard {
        Soundboard::new(
            &resolve_logged(raw, config_dir),
            self.ids.continued(),
            DecodeCache::default(),
        )
    }

    /// Rebuilds the board for `raw` after an edit that changed the entries
    /// by `change`: every row still there keeps its id, and only sources
    /// this board has not decoded are decoded.
    #[allow(dead_code)] // wired in task 12
    pub fn rebuild(&mut self, raw: &RawConfig, config_dir: &Path, change: sound_list::ListChange) {
        let resolved = resolve_logged(raw, config_dir);
        let mut ids = std::mem::take(&mut self.ids);
        let list = self.list.recompose(&resolved, change, &mut ids);
        let cache = std::mem::take(&mut self.cache);
        *self = Soundboard::assemble(&resolved, list, ids, cache);
    }

    pub fn map(&self) -> &ActionMap {
        &self.map
    }

    /// Plays sound `id` at its gain. An unknown id or an unplayable sound is
    /// logged and ignored.
    pub fn play(&self, id: SoundId, control: &impl AudioControl) {
        let entry = match self.sounds.get(&id) {
            Some(Ok(entry)) => entry,
            Some(Err(reason)) => {
                tracing::warn!(%id, "{reason}; the sound cannot play");
                return;
            }
            None => {
                tracing::warn!(%id, "no such sound");
                return;
            }
        };
        if !control.play(&entry.sound, entry.gain) {
            tracing::warn!(
                sound = entry.sound.label(),
                "no output stream or engine command queue is full; play dropped"
            );
        }
    }
}

/// Validates `raw` as a config living in `config_dir` and logs the
/// warnings.
fn resolve_logged(raw: &RawConfig, config_dir: &Path) -> ResolvedConfig {
    let (resolved, warnings) = hotkeys::resolve(raw, config_dir);
    for warning in &warnings {
        tracing::warn!("{warning}");
    }
    resolved
}

/// Parses `text` and builds its board, see [`board_from_raw`].
fn board_from_text(text: &str, config_dir: &Path) -> Result<Soundboard> {
    Ok(Soundboard::load(&config::parse(text)?, config_dir))
}

fn config_dir_of(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new("."))
}

/// Reads, validates and decodes the config at `path`.
#[cfg(test)]
pub fn load_board(path: &Path) -> Result<Soundboard> {
    let raw = config::load(path)?;
    Ok(Soundboard::load(&raw, config_dir_of(path)))
}

/// The board of the built-in default config (the built-in sound set).
pub fn fallback_board() -> Result<Soundboard> {
    board_from_text(DEFAULT_CONFIG, Path::new(".")).context("built-in default config is invalid")
}

/// The board to start with. Falls back to the built-in default config if
/// the config file is unknown, unreadable or malformed, so the tray always
/// starts. A malformed file is logged at error level with its path; the
/// caller keeps the path, so the fixed file can be loaded with a reload.
pub fn startup_board(path: Option<&Path>) -> Result<Soundboard> {
    let Some(path) = path else {
        tracing::warn!("no config file; using the built-in default config");
        return fallback_board();
    };
    match fs::read_to_string(path) {
        Ok(text) => match board_from_text(&text, config_dir_of(path)) {
            Ok(board) => Ok(board),
            Err(err) => {
                tracing::error!(
                    path = %path.display(),
                    "failed to parse config: {err:#}; using the built-in default config \
                     until the file is fixed and reloaded"
                );
                fallback_board()
            }
        },
        Err(err) => {
            tracing::warn!(
                path = %path.display(),
                "cannot read config ({err}); using the built-in default config"
            );
            fallback_board()
        }
    }
}

/// Reloads the config at `path` in place of `current`.
///
/// The new board has fresh ids and decodes every sound again. On success
/// `install` receives the new board (to swap hotkeys and the
/// menu), then [`apply_config`] sends the new master gain and mic settings to
/// `control`, and the board is returned for the caller to keep. `capture`
/// decides the capture flag from the new `[mic]` config. If loading or
/// `install` fails, `control` is not touched and the error is returned.
pub fn reload(
    control: &mut impl AudioControl,
    current: &Soundboard,
    path: &Path,
    capture: impl FnOnce(&MicConfig) -> bool,
    install: impl FnOnce(&Soundboard) -> Result<()>,
) -> Result<Soundboard> {
    let raw = config::load(path)?;
    let board = current.reloaded(&raw, config_dir_of(path));
    install(&board)?;
    let capture = capture(board.map().mic());
    apply_config(control, board.map(), capture);
    Ok(board)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::PathBuf;

    use global_hotkey::hotkey::{Code, Modifiers};

    use super::*;
    use crate::config::DEMO;
    use crate::test_support::TempDir;

    /// Records every call; `accept` decides the return value of the queue
    /// pushes and `fail_mic` makes `set_mic` fail.
    struct FakeAudio {
        plays: RefCell<Vec<(String, f32)>>,
        gains: RefCell<Vec<f32>>,
        mics: Vec<Option<MicSettings>>,
        accept: bool,
        fail_mic: bool,
    }

    impl FakeAudio {
        fn new() -> FakeAudio {
            FakeAudio {
                plays: RefCell::new(Vec::new()),
                gains: RefCell::new(Vec::new()),
                mics: Vec::new(),
                accept: true,
                fail_mic: false,
            }
        }
    }

    impl AudioControl for FakeAudio {
        fn play(&self, sound: &Sound, gain: f32) -> bool {
            self.plays
                .borrow_mut()
                .push((sound.label().to_string(), gain));
            self.accept
        }

        fn set_master_gain(&self, gain: f32) -> bool {
            self.gains.borrow_mut().push(gain);
            self.accept
        }

        fn set_mic(&mut self, settings: Option<MicSettings>) -> Result<()> {
            self.mics.push(settings);
            if self.fail_mic {
                anyhow::bail!("no thread for you");
            }
            Ok(())
        }
    }

    fn hk(code: Code) -> HotKey {
        HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), code)
    }

    fn sample_config() -> ResolvedConfig {
        ResolvedConfig {
            master_gain: 0.75,
            stop_all_hotkey: Some(hk(Code::Digit0)),
            sounds: Vec::new(),
            mic: MicConfig::default(),
            minimize_to_tray: true,
        }
    }

    /// Three sounds with ids out of order (ids follow the board, not the
    /// position); the second's hotkey was skipped during validation, and
    /// the fourth cannot play.
    fn sample_items() -> Vec<SoundItem> {
        vec![
            SoundItem::new(SoundId(7), "one", Some(hk(Code::Digit1)), None),
            SoundItem::new(SoundId(3), "no hotkey", None, None),
            SoundItem::new(SoundId(12), "three", Some(hk(Code::Digit3)), None),
            SoundItem::new(SoundId(5), "gone", None, Some("missing".into())),
        ]
    }

    fn sample_map() -> ActionMap {
        ActionMap::new(&sample_config(), sample_items())
    }

    /// The board a reload replaces, when the test does not care which.
    fn empty_board() -> Soundboard {
        Soundboard::load(&RawConfig::default(), Path::new("."))
    }

    fn map_of(config: &ResolvedConfig) -> ActionMap {
        ActionMap::new(config, Vec::new())
    }

    fn mic_on(device: &str) -> MicConfig {
        MicConfig {
            enabled: true,
            virtual_device: device.into(),
            device_prefer: None,
            sound_gain: 0.5,
            mic_gain: 2.0,
        }
    }

    fn write_config(dir: &TempDir, text: &str) -> PathBuf {
        let path = dir.path().join("config.toml");
        fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn sounds_map_to_their_ids_in_display_order() {
        let map = sample_map();
        let labels: Vec<_> = map.sound_items().iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["one", "no hotkey", "three", "gone"]);
        for item in map.sound_items() {
            assert_eq!(item.menu_id, format!("sound-{}", item.id.0));
            assert_eq!(map.for_menu_id(&item.menu_id), Some(Action::Play(item.id)));
        }
        assert_eq!(map.for_menu_id("sound-0"), None);
    }

    #[test]
    fn hotkeys_map_to_actions() {
        let map = sample_map();
        assert_eq!(
            map.for_hotkey(hk(Code::Digit1).id()),
            Some(Action::Play(SoundId(7)))
        );
        assert_eq!(
            map.for_hotkey(hk(Code::Digit3).id()),
            Some(Action::Play(SoundId(12)))
        );
        assert_eq!(map.for_hotkey(hk(Code::Digit0).id()), Some(Action::StopAll));
        assert_eq!(map.for_hotkey(hk(Code::Digit9).id()), None);
        assert_eq!(
            map.hotkeys(),
            [hk(Code::Digit1), hk(Code::Digit3), hk(Code::Digit0)]
        );
    }

    #[test]
    fn fixed_menu_items_map_to_actions() {
        let map = sample_map();
        assert_eq!(map.for_menu_id(MENU_STOP_ALL), Some(Action::StopAll));
        assert_eq!(map.for_menu_id("settings"), None);
        assert_eq!(map.for_menu_id(MENU_RELOAD), Some(Action::Reload));
        assert_eq!(
            map.for_menu_id(MENU_OPEN_CONFIG),
            Some(Action::OpenConfigFolder)
        );
        assert_eq!(map.for_menu_id(MENU_QUIT), Some(Action::Quit));
        assert_eq!(map.for_menu_id("sound-99"), None);
        assert_eq!(map.for_menu_id("bogus"), None);
    }

    #[test]
    fn empty_config_has_only_fixed_items() {
        let map = map_of(&ResolvedConfig {
            master_gain: 1.0,
            stop_all_hotkey: None,
            sounds: Vec::new(),
            mic: MicConfig::default(),
            minimize_to_tray: true,
        });
        assert!(map.sound_items().is_empty());
        assert!(map.hotkeys().is_empty());
        assert_eq!(map.for_menu_id(MENU_QUIT), Some(Action::Quit));
    }

    #[test]
    fn master_gain_is_carried_from_the_config() {
        assert_eq!(sample_map().master_gain(), 0.75);
    }

    #[test]
    fn master_gain_is_carried_after_clamping() {
        let raw = config::parse("master_gain = 9.0\n").unwrap();
        let (resolved, _) = hotkeys::resolve(&raw, Path::new("/cfg"));
        assert_eq!(map_of(&resolved).master_gain(), hotkeys::MAX_GAIN);
    }

    #[test]
    fn apply_config_sets_master_gain() {
        let mut fake = FakeAudio::new();
        apply_config(&mut fake, &sample_map(), true);
        assert_eq!(*fake.gains.borrow(), [0.75]);
        assert!(fake.plays.borrow().is_empty());
    }

    #[test]
    fn apply_config_survives_a_full_queue() {
        let mut fake = FakeAudio {
            accept: false,
            ..FakeAudio::new()
        };
        apply_config(&mut fake, &sample_map(), true);
        assert_eq!(*fake.gains.borrow(), [0.75]);
    }

    #[test]
    fn startup_applies_the_config_master_gain() {
        let dir = TempDir::new("actions-startup");
        let path = write_config(&dir, "master_gain = 0.5\n");
        let board = startup_board(Some(&path)).unwrap();
        let mut fake = FakeAudio::new();
        apply_config(&mut fake, board.map(), true);
        assert_eq!(*fake.gains.borrow(), [0.5]);
    }

    fn item_labels(board: &Soundboard) -> Vec<String> {
        board
            .map()
            .sound_items()
            .iter()
            .map(|item| item.label.clone())
            .collect()
    }

    /// The labels of the built-in sounds except the demo, in registry order.
    fn template_labels() -> Vec<String> {
        crate::config::BUILTIN_SOUNDS
            .iter()
            .skip(1)
            .map(|entry| entry.label.to_owned())
            .collect()
    }

    #[test]
    fn the_default_template_puts_every_builtin_in_the_menu_with_rimshot_and_stop_all_bound() {
        let board = fallback_board().unwrap();
        let map = board.map();
        assert_eq!(item_labels(&board), template_labels());
        for item in map.sound_items() {
            assert_eq!(map.for_menu_id(&item.menu_id), Some(Action::Play(item.id)));
            assert_eq!(item.unplayable, None);
        }
        assert_eq!(map.hotkeys().len(), 2);
        let actions: Vec<Option<Action>> = map
            .hotkeys()
            .iter()
            .map(|hotkey| map.for_hotkey(hotkey.id()))
            .collect();
        assert!(actions.contains(&Some(Action::StopAll)), "{actions:?}");
        // Rimshot is the first sound.
        let rimshot = map.sound_items()[0].id;
        assert!(
            actions.contains(&Some(Action::Play(rimshot))),
            "{actions:?}"
        );
    }

    #[test]
    fn startup_falls_back_to_the_default_template_when_unreadable() {
        let dir = TempDir::new("actions-unreadable");
        let missing = dir.path().join("missing.toml");
        for board in [
            startup_board(Some(&missing)).unwrap(),
            startup_board(None).unwrap(),
        ] {
            assert_eq!(item_labels(&board), template_labels());
            assert_eq!(board.map().master_gain(), 1.0);
        }
    }

    #[test]
    fn startup_falls_back_on_malformed_config() {
        let dir = TempDir::new("actions-malformed");
        let path = write_config(&dir, "master_gain = [\n");
        let board = startup_board(Some(&path)).unwrap();
        assert_eq!(item_labels(&board), template_labels());
        assert_eq!(board.map().master_gain(), 1.0);
        let mut fake = FakeAudio::new();
        apply_config(&mut fake, board.map(), true);
        assert_eq!(*fake.gains.borrow(), [1.0]);
    }

    #[test]
    fn reload_after_a_malformed_startup_installs_the_fixed_file() {
        let dir = TempDir::new("actions-malformed-fixed");
        let path = write_config(&dir, "master_gain = [\n");
        let mut fake = FakeAudio::new();
        apply_config(&mut fake, startup_board(Some(&path)).unwrap().map(), true);

        fs::write(
            &path,
            "master_gain = 0.5\n[[sound]]\nname = \"fixed\"\npath = \"builtin:demo\"\n",
        )
        .unwrap();
        let mut installed = Vec::new();
        let board = reload(
            &mut fake,
            &empty_board(),
            &path,
            |_| true,
            |board| {
                installed.extend(board.map().sound_items().iter().map(|i| i.label.clone()));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(installed.len(), 13);
        assert_eq!(installed.last().map(String::as_str), Some("fixed"));
        assert_eq!(board.map().master_gain(), 0.5);
        assert_eq!(*fake.gains.borrow(), [1.0, 0.5]);
    }

    #[test]
    fn successful_reload_installs_and_applies_the_new_gain() {
        let dir = TempDir::new("actions-reload");
        let path = write_config(&dir, "master_gain = 1.0\n");
        let mut fake = FakeAudio::new();
        apply_config(&mut fake, startup_board(Some(&path)).unwrap().map(), true);

        fs::write(
            &path,
            "master_gain = 2.5\n[[sound]]\nname = \"demo\"\npath = \"builtin:demo\"\n",
        )
        .unwrap();
        let mut installed = Vec::new();
        let board = reload(
            &mut fake,
            &empty_board(),
            &path,
            |_| true,
            |board| {
                installed.push(board.map().sound_items().len());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(installed, [13]);
        assert_eq!(board.map().master_gain(), 2.5);
        assert_eq!(*fake.gains.borrow(), [1.0, 2.5]);
    }

    #[test]
    fn failed_reload_leaves_the_engine_untouched() {
        let dir = TempDir::new("actions-reload-bad");
        let path = write_config(&dir, "master_gain = [\n");
        let mut fake = FakeAudio::new();
        let mut installed = false;
        let err = reload(
            &mut fake,
            &empty_board(),
            &path,
            |_| true,
            |_| {
                installed = true;
                Ok(())
            },
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("config"), "{err:#}");
        assert!(!installed);
        assert!(fake.gains.borrow().is_empty());
        assert!(fake.plays.borrow().is_empty());

        // A missing file is a failed reload too.
        fs::remove_file(&path).unwrap();
        assert!(
            reload(
                &mut fake,
                &empty_board(),
                &path,
                |_| true,
                |_| {
                    installed = true;
                    Ok(())
                }
            )
            .is_err()
        );
        assert!(!installed);
        assert!(fake.gains.borrow().is_empty());
        assert!(fake.mics.is_empty());
    }

    #[test]
    fn failed_install_does_not_apply_the_config() {
        let dir = TempDir::new("actions-install-bad");
        let path = write_config(&dir, "master_gain = 0.25\n");
        let mut fake = FakeAudio::new();
        let err = reload(
            &mut fake,
            &empty_board(),
            &path,
            |_| true,
            |_| anyhow::bail!("menu failed"),
        )
        .unwrap_err();
        assert!(err.to_string().contains("menu failed"));
        assert!(fake.gains.borrow().is_empty());
        assert!(fake.mics.is_empty());
    }

    fn ids_by_label(board: &Soundboard) -> HashMap<String, SoundId> {
        board
            .map()
            .sound_items()
            .iter()
            .map(|item| (item.label.clone(), item.id))
            .collect()
    }

    fn item<'a>(board: &'a Soundboard, label: &str) -> &'a SoundItem {
        board
            .map()
            .sound_items()
            .iter()
            .find(|item| item.label == label)
            .unwrap()
    }

    #[test]
    fn unplayable_sounds_are_listed_with_their_reason_and_register_no_hotkey() {
        let dir = TempDir::new("actions-decode");
        fs::write(dir.path().join("junk.wav"), b"not audio").unwrap();
        let path = write_config(
            &dir,
            "[[sound]]\nname = \"a\"\npath = \"builtin:demo\"\n\
             [[sound]]\nname = \"junk\"\npath = \"junk.wav\"\nhotkey = \"Ctrl+Shift+2\"\n\
             [[sound]]\nname = \"gone\"\npath = \"builtin:nope\"\nhotkey = \"Ctrl+Shift+3\"\n\
             [[sound]]\nname = \"missing\"\npath = \"missing.wav\"\n\
             [[sound]]\nname = \"c\"\npath = \"builtin:demo\"\ngain = 0.5\n\
             hotkey = \"Ctrl+Shift+2\"\n\
             [[sound]]\nname = \"d\"\npath = \"builtin:demo\"\nhotkey = \"Ctrl+Shift+3\"\n",
        );
        let board = load_board(&path).unwrap();
        let labels: Vec<_> = board.map().sound_items()[12..]
            .iter()
            .map(|i| i.label.as_str())
            .collect();
        assert_eq!(labels, ["a", "junk", "gone", "missing", "c", "d"]);
        for (label, playable) in [
            ("a", true),
            ("junk", false),
            ("gone", false),
            ("missing", false),
            ("c", true),
            ("d", true),
        ] {
            assert_eq!(
                item(&board, label).unplayable.is_none(),
                playable,
                "{label}"
            );
        }
        assert!(
            item(&board, "gone")
                .unplayable
                .as_ref()
                .unwrap()
                .contains("builtin:nope")
        );

        // The undecodable file keeps its claim on Ctrl+Shift+2 without
        // registering it, so "c" has no hotkey; the unknown built-in never
        // claims Ctrl+Shift+3, so "d" holds it.
        let ctrl_shift = |code| HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), code);
        assert_eq!(item(&board, "junk").hotkey, None);
        assert_eq!(item(&board, "c").hotkey, None);
        assert_eq!(item(&board, "d").hotkey, Some(ctrl_shift(Code::Digit3)));
        assert_eq!(board.map().hotkeys(), [ctrl_shift(Code::Digit3)]);

        let fake = FakeAudio::new();
        let ids = ids_by_label(&board);
        board.play(ids["junk"], &fake);
        board.play(ids["gone"], &fake);
        board.play(SoundId(999), &fake);
        assert!(fake.plays.borrow().is_empty());
        board.play(ids["c"], &fake);
        assert_eq!(*fake.plays.borrow(), [(DEMO.path.to_string(), 0.5)]);
    }

    #[test]
    fn loading_an_old_demo_only_file_lists_thirteen_rows_and_leaves_it_alone() {
        let dir = TempDir::new("actions-demo-only");
        let text = "# mine\n[[sound]]\nname = \"Demo\"\npath = \"builtin:demo\"\n";
        let path = write_config(&dir, text);
        let board = load_board(&path).unwrap();
        assert_eq!(board.map().sound_items().len(), 13);
        assert_eq!(board.map().sound_items()[12].label, "Demo");
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }

    const EDITABLE: &str = "[[sound]]\nname = \"a\"\npath = \"builtin:demo\"\n\
         [[sound]]\nname = \"b\"\npath = \"builtin:demo\"\nhotkey = \"Ctrl+Shift+4\"\n\
         [[sound]]\nname = \"c\"\npath = \"builtin:demo\"\n";

    #[test]
    fn a_metadata_rebuild_keeps_the_ids_and_decodes_nothing() {
        let dir = Path::new("/cfg");
        let mut board = Soundboard::load(&config::parse(EDITABLE).unwrap(), dir);
        let before = ids_by_label(&board);
        let decodes = board.cache.decodes();
        assert_eq!(decodes, 13);

        let renamed = EDITABLE
            .replace("name = \"b\"", "name = \"bee\"")
            .replace("Ctrl+Shift+4", "Ctrl+Shift+5");
        board.rebuild(
            &config::parse(&renamed).unwrap(),
            dir,
            sound_list::ListChange::Metadata,
        );
        assert_eq!(board.cache.decodes(), decodes);
        let after = ids_by_label(&board);
        assert_eq!(after["bee"], before["b"]);
        for label in ["a", "c", "Rimshot", "Bell"] {
            assert_eq!(after[label], before[label], "{label}");
        }
        let bee = after["bee"];
        let new_key = HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::Digit5);
        assert_eq!(
            board.map().for_hotkey(new_key.id()),
            Some(Action::Play(bee))
        );
    }

    #[test]
    fn a_removal_and_an_add_keep_the_other_ids_and_a_reload_renews_them_all() {
        let dir = Path::new("/cfg");
        let mut board = Soundboard::load(&config::parse(EDITABLE).unwrap(), dir);
        let before = ids_by_label(&board);

        let removed = EDITABLE.replace(
            "[[sound]]\nname = \"b\"\npath = \"builtin:demo\"\nhotkey = \"Ctrl+Shift+4\"\n",
            "",
        );
        board.rebuild(
            &config::parse(&removed).unwrap(),
            dir,
            sound_list::ListChange::Removed(1),
        );
        let after = ids_by_label(&board);
        assert!(!after.contains_key("b"));
        assert_eq!(after["a"], before["a"]);
        assert_eq!(after["c"], before["c"]);
        assert!(board.map().hotkeys().is_empty());
        assert!(!board.sounds.contains_key(&before["b"]));

        let added = format!("{removed}[[sound]]\nname = \"d\"\npath = \"builtin:demo\"\n");
        board.rebuild(
            &config::parse(&added).unwrap(),
            dir,
            sound_list::ListChange::Added,
        );
        let with_d = ids_by_label(&board);
        assert_eq!(with_d["a"], before["a"]);
        assert!(!before.values().any(|id| *id == with_d["d"]));
        // The demo was decoded once, for the first load.
        assert_eq!(board.cache.decodes(), 13);

        let reloaded = board.reloaded(&config::parse(&added).unwrap(), dir);
        let fresh = ids_by_label(&reloaded);
        assert!(
            fresh
                .values()
                .all(|id| !with_d.values().any(|old| old == id))
        );
        assert!(
            fresh
                .values()
                .all(|id| !before.values().any(|old| old == id))
        );
        // A reload decodes everything again.
        assert_eq!(reloaded.cache.decodes(), 13);
    }

    #[test]
    fn play_survives_a_full_queue() {
        let board = fallback_board().unwrap();
        let fake = FakeAudio {
            accept: false,
            ..FakeAudio::new()
        };
        board.play(board.map().sound_items()[0].id, &fake);
        assert_eq!(fake.plays.borrow().len(), 1);
    }

    #[test]
    fn apply_config_turns_the_mic_off_when_disabled() {
        let mut fake = FakeAudio::new();
        apply_config(&mut fake, &sample_map(), true);
        assert_eq!(fake.mics, [None]);
    }

    #[test]
    fn mic_settings_follow_the_config_and_the_platform_exclusions() {
        assert_eq!(mic_settings(&MicConfig::default(), true), None);
        for capture in [true, false] {
            assert_eq!(
                mic_settings(&mic_on("My Cable"), capture),
                Some(MicSettings {
                    device_match: "My Cable".into(),
                    device_prefer: None,
                    excluded_inputs: platform::virtual_input_exclusions("My Cable"),
                    sound_gain: 0.5,
                    mic_gain: 2.0,
                    capture,
                })
            );
        }
    }

    #[test]
    fn mic_settings_carry_the_device_preference() {
        let preferring = MicConfig {
            device_prefer: Some("2ch".into()),
            ..mic_on("BlackHole")
        };
        let settings = settings_for(&preferring, true);
        assert_eq!(settings.device_match, "BlackHole");
        assert_eq!(settings.device_prefer.as_deref(), Some("2ch"));
        assert_eq!(settings_for(&mic_on("BlackHole"), true).device_prefer, None);
    }

    #[test]
    fn apply_config_sends_the_mic_settings() {
        let config = ResolvedConfig {
            mic: mic_on("My Cable"),
            ..sample_config()
        };
        let mut fake = FakeAudio::new();
        apply_config(&mut fake, &map_of(&config), false);
        assert_eq!(*fake.gains.borrow(), [0.75]);
        assert_eq!(fake.mics, [mic_settings(&config.mic, false)]);
        let sent = fake.mics[0].as_ref().unwrap();
        assert!(!sent.capture);
        assert_eq!(sent.device_match, "My Cable");
    }

    #[test]
    fn apply_config_survives_a_mic_that_fails_to_start() {
        let config = ResolvedConfig {
            mic: mic_on("My Cable"),
            ..sample_config()
        };
        let mut fake = FakeAudio {
            fail_mic: true,
            ..FakeAudio::new()
        };
        apply_config(&mut fake, &map_of(&config), true);
        assert_eq!(*fake.gains.borrow(), [0.75]);
        assert_eq!(fake.mics.len(), 1);
    }

    #[test]
    fn reload_applies_the_mic_table() {
        let dir = TempDir::new("actions-reload-mic");
        let path = write_config(&dir, "master_gain = 1.0\n");
        let mut fake = FakeAudio::new();
        apply_config(&mut fake, startup_board(Some(&path)).unwrap().map(), true);

        fs::write(
            &path,
            "[mic]\nenabled = true\nvirtual_device = \"Cable\"\nmic_gain = 0.25\n",
        )
        .unwrap();
        let board = reload(&mut fake, &empty_board(), &path, |_| true, |_| Ok(())).unwrap();
        assert!(board.map().mic().enabled);
        assert_eq!(fake.mics.len(), 2);
        assert_eq!(fake.mics[0], None);
        let sent = fake.mics[1].as_ref().unwrap();
        assert_eq!(sent.device_match, "Cable");
        assert_eq!(sent.mic_gain, 0.25);
        assert_eq!(sent.sound_gain, 1.0);
        assert!(sent.capture);

        // Turning it off again in the file turns the mic path off.
        fs::write(&path, "[mic]\nenabled = false\n").unwrap();
        reload(&mut fake, &empty_board(), &path, |_| true, |_| Ok(())).unwrap();
        assert_eq!(fake.mics.last(), Some(&None));
    }

    #[test]
    fn only_a_denied_microphone_turns_the_capture_off() {
        let mic = mic_on("Cable");
        for access in [
            MicrophoneAccess::Granted,
            MicrophoneAccess::Undetermined,
            MicrophoneAccess::Unknown,
        ] {
            assert!(CaptureGate::default().capture(access, &mic), "{access:?}");
        }
        assert!(!CaptureGate::default().capture(MicrophoneAccess::Denied, &mic));
    }

    #[test]
    fn a_denial_is_logged_once_per_change_and_only_with_the_mic_on() {
        let mut gate = CaptureGate::default();
        let off = MicConfig::default();
        assert!(!gate.capture(MicrophoneAccess::Denied, &off));
        assert!(!gate.denial_logged, "no warning while the mic is off");

        let on = mic_on("Cable");
        assert!(!gate.capture(MicrophoneAccess::Denied, &on));
        assert!(gate.denial_logged);
        assert!(!gate.capture(MicrophoneAccess::Denied, &on));
        assert!(gate.denial_logged, "still denied: no second warning");

        assert!(gate.capture(MicrophoneAccess::Granted, &on));
        assert!(!gate.denial_logged, "a grant re-arms the warning");
    }

    #[test]
    fn recheck_reapplies_the_mic_only_when_the_capture_flag_changes() {
        let mut fake = FakeAudio::new();
        let mut gate = CaptureGate::default();
        let on = mic_on("Cable");
        // Startup: the permission is not asked yet, so the capture opens.
        assert!(gate.capture(MicrophoneAccess::Undetermined, &on));

        // Still allowed (the prompt was answered "allow"): nothing to do.
        assert!(!recheck_capture(
            &mut fake,
            &on,
            &mut gate,
            MicrophoneAccess::Granted
        ));
        assert!(fake.mics.is_empty());

        // Denied at the prompt: the mic path restarts without the capture.
        assert!(recheck_capture(
            &mut fake,
            &on,
            &mut gate,
            MicrophoneAccess::Denied
        ));
        assert_eq!(fake.mics, [mic_settings(&on, false)]);
        assert!(gate.denial_logged);
        assert!(!recheck_capture(
            &mut fake,
            &on,
            &mut gate,
            MicrophoneAccess::Denied
        ));
        assert_eq!(fake.mics.len(), 1);

        // Allowed later in System Settings: the capture comes back.
        assert!(recheck_capture(
            &mut fake,
            &on,
            &mut gate,
            MicrophoneAccess::Granted
        ));
        assert_eq!(fake.mics[1], mic_settings(&on, true));
    }

    #[test]
    fn recheck_does_nothing_with_the_mic_off() {
        let mut fake = FakeAudio::new();
        let mut gate = CaptureGate::default();
        let off = MicConfig::default();
        assert!(gate.capture(MicrophoneAccess::Granted, &off));
        assert!(!recheck_capture(
            &mut fake,
            &off,
            &mut gate,
            MicrophoneAccess::Denied
        ));
        assert!(fake.mics.is_empty());
        assert!(!gate.denial_logged);
    }

    #[test]
    fn reload_decides_the_capture_from_the_new_mic_config() {
        let dir = TempDir::new("actions-reload-capture");
        let path = write_config(&dir, "[mic]\nenabled = true\nvirtual_device = \"Cable\"\n");
        let mut fake = FakeAudio::new();
        let mut seen = None;
        reload(
            &mut fake,
            &empty_board(),
            &path,
            |mic| {
                seen = Some(mic.clone());
                false
            },
            |_| Ok(()),
        )
        .unwrap();
        let seen = seen.unwrap();
        assert!(seen.enabled);
        assert_eq!(seen.virtual_device, "Cable");
        assert!(!fake.mics[0].as_ref().unwrap().capture);
    }

    #[test]
    fn the_mic_toggle_maps_to_its_action() {
        let map = sample_map();
        assert_eq!(map.for_menu_id(MENU_TOGGLE_MIC), Some(Action::ToggleMic));
    }

    #[test]
    fn mic_toggle_label_names_the_state() {
        assert_eq!(mic_toggle_label(true), "Mic to call: on");
        assert_eq!(mic_toggle_label(false), "Mic to call: off");
    }

    #[test]
    fn mic_status_labels_cover_every_status() {
        let hint = "not found, install BlackHole";
        let active = |capture| MicStatus::Active {
            device: "BlackHole 2ch".into(),
            capture,
        };
        let unavailable = |kind| {
            active(CaptureStatus::Unavailable {
                kind,
                error: "the full error".into(),
            })
        };
        let cases = [
            (MicStatus::Off, "Virtual mic: off"),
            (MicStatus::Starting, "Virtual mic: starting"),
            (
                MicStatus::NotFound("BlackHole".into()),
                "Virtual mic: not found, install BlackHole",
            ),
            (
                MicStatus::Failed("device busy".into()),
                "Virtual mic: error, see log",
            ),
            (
                active(CaptureStatus::Running("MacBook Mic".into())),
                "Virtual mic: BlackHole 2ch (active)",
            ),
            (
                active(CaptureStatus::Starting),
                "Virtual mic: BlackHole 2ch (active)",
            ),
            (
                active(CaptureStatus::Disabled),
                "Virtual mic: BlackHole 2ch (active, microphone access denied)",
            ),
            (
                unavailable(BuildErrorKind::FeedbackExcluded),
                "Virtual mic: BlackHole 2ch (active, microphone unavailable: \
                 default input is the virtual mic device)",
            ),
            (
                unavailable(BuildErrorKind::NoDevice),
                "Virtual mic: BlackHole 2ch (active, microphone unavailable: no input device)",
            ),
            (
                unavailable(BuildErrorKind::DeviceNotFound),
                "Virtual mic: BlackHole 2ch (active, microphone unavailable: \
                 input device not found)",
            ),
            (
                unavailable(BuildErrorKind::UnsupportedFormat),
                "Virtual mic: BlackHole 2ch (active, microphone unavailable: error, see log)",
            ),
            (
                unavailable(BuildErrorKind::Backend),
                "Virtual mic: BlackHole 2ch (active, microphone unavailable: error, see log)",
            ),
        ];
        for (status, label) in cases {
            assert_eq!(mic_status_label(&status, hint), label, "{status:?}");
        }
        // The platform note is used verbatim, so Linux reads naturally.
        assert_eq!(
            mic_status_label(
                &MicStatus::NotFound("sound_babound_sink".into()),
                "could not create it, see log"
            ),
            "Virtual mic: could not create it, see log"
        );
    }

    const MIC_CONFIG: &str = "# my comment\nmaster_gain = 0.5\n\n\
                              [mic]\nenabled = false # keep me\nvirtual_device = \"Cable\"\n";

    #[test]
    fn toggle_mic_persists_and_applies() {
        let dir = TempDir::new("actions-toggle");
        let path = write_config(&dir, MIC_CONFIG);
        let mut board = load_board(&path).unwrap();
        let mut fake = FakeAudio::new();

        assert!(toggle_mic(&mut fake, &mut board, Some(&path), |_| true));
        assert!(board.map().mic().enabled);
        assert_eq!(fake.mics, [mic_settings(board.map().mic(), true)]);
        assert_eq!(fake.mics[0].as_ref().unwrap().device_match, "Cable");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("enabled = true # keep me"), "{text}");
        assert!(text.contains("# my comment"), "{text}");
        assert!(load_board(&path).unwrap().map().mic().enabled);

        assert!(!toggle_mic(&mut fake, &mut board, Some(&path), |_| true));
        assert!(!board.map().mic().enabled);
        assert_eq!(fake.mics.last(), Some(&None));
        assert!(!load_board(&path).unwrap().map().mic().enabled);
        // Only the mic changed: no gain or play was sent.
        assert!(fake.gains.borrow().is_empty());
        assert!(fake.plays.borrow().is_empty());
    }

    #[test]
    fn toggle_mic_applies_even_when_saving_fails() {
        let dir = TempDir::new("actions-toggle-bad");
        // Startup fell back to the built-in config: the file is malformed.
        let path = write_config(&dir, "master_gain = [\n");
        let mut board = startup_board(Some(&path)).unwrap();
        let mut fake = FakeAudio::new();

        assert!(toggle_mic(&mut fake, &mut board, Some(&path), |_| true));
        assert!(board.map().mic().enabled);
        assert_eq!(fake.mics.len(), 1);
        assert!(fake.mics[0].is_some());
        assert_eq!(fs::read_to_string(&path).unwrap(), "master_gain = [\n");

        // No config file at all: applied too.
        let mut board = fallback_board().unwrap();
        assert!(toggle_mic(&mut fake, &mut board, None, |_| true));
        assert_eq!(fake.mics.len(), 2);
        assert!(fake.mics[1].is_some());
    }

    #[test]
    fn toggle_mic_takes_the_mic_table_from_the_committed_file() {
        let dir = TempDir::new("actions-toggle-committed");
        let path = write_config(&dir, MIC_CONFIG);
        let mut board = load_board(&path).unwrap();
        // The file's device changed by hand since the board was loaded.
        fs::write(&path, MIC_CONFIG.replace("\"Cable\"", "\"Other cable\"")).unwrap();
        let mut fake = FakeAudio::new();

        assert!(toggle_mic(&mut fake, &mut board, Some(&path), |_| true));
        assert!(board.map().mic().enabled);
        assert_eq!(board.map().mic().virtual_device, "Other cable");
        assert_eq!(fake.mics[0].as_ref().unwrap().device_match, "Other cable");
    }

    #[test]
    fn toggle_mic_refuses_to_save_a_file_with_a_wrong_field_type() {
        let dir = TempDir::new("actions-toggle-wrong-type");
        let text = "master_gain = \"loud\"\n[mic]\nenabled = false\n";
        let path = write_config(&dir, text);
        let mut board = startup_board(Some(&path)).unwrap();
        let mut fake = FakeAudio::new();

        // Refused, bytes unchanged; the flip still applies until the app quits.
        assert!(toggle_mic(&mut fake, &mut board, Some(&path), |_| true));
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert!(board.map().mic().enabled);
        assert!(fake.mics[0].is_some());
    }

    #[test]
    fn toggle_mic_decides_the_capture_from_the_flipped_config() {
        let dir = TempDir::new("actions-toggle-capture");
        let path = write_config(&dir, MIC_CONFIG);
        let mut board = load_board(&path).unwrap();
        let mut fake = FakeAudio::new();
        let mut seen = None;
        toggle_mic(&mut fake, &mut board, Some(&path), |mic| {
            seen = Some(mic.enabled);
            false
        });
        assert_eq!(seen, Some(true));
        assert!(!fake.mics[0].as_ref().unwrap().capture);
    }

    #[test]
    fn reload_with_a_changed_mic_table_keeps_hotkeys_and_sounds() {
        let dir = TempDir::new("actions-reload-mic-only");
        let sounds = "stop_all_hotkey = \"Ctrl+Shift+0\"\n\
                      [[sound]]\nname = \"demo\"\npath = \"builtin:demo\"\nhotkey = \"Ctrl+Shift+1\"\n";
        let path = write_config(
            &dir,
            &format!("{sounds}[mic]\nenabled = true\nmic_gain = 1.0\n"),
        );
        let before = load_board(&path).unwrap();
        let mut fake = FakeAudio::new();
        apply_config(&mut fake, before.map(), true);

        fs::write(
            &path,
            format!("{sounds}[mic]\nenabled = true\nmic_gain = 0.5\n"),
        )
        .unwrap();
        let mut installed = None;
        let after = reload(
            &mut fake,
            &before,
            &path,
            |_| true,
            |board| {
                installed = Some((
                    board.map().hotkeys().to_vec(),
                    board.map().sound_items().to_vec(),
                ));
                Ok(())
            },
        )
        .unwrap();
        let (hotkeys, sounds) = installed.unwrap();
        assert_eq!(hotkeys, before.map().hotkeys());
        // The same sounds, under fresh ids.
        let same = |items: &[SoundItem]| -> Vec<(String, Option<HotKey>, bool)> {
            items
                .iter()
                .map(|item| (item.label.clone(), item.hotkey, item.unplayable.is_none()))
                .collect()
        };
        assert_eq!(same(&sounds), same(before.map().sound_items()));
        let before_ids: Vec<SoundId> = before.map().sound_items().iter().map(|i| i.id).collect();
        assert!(sounds.iter().all(|item| !before_ids.contains(&item.id)));
        assert_eq!(fake.mics.len(), 2);
        assert_eq!(fake.mics[0].as_ref().unwrap().mic_gain, 1.0);
        assert_eq!(fake.mics[1].as_ref().unwrap().mic_gain, 0.5);
        assert_eq!(fake.mics[1], mic_settings(after.map().mic(), true));
        // The master gain is re-sent unchanged.
        assert_eq!(*fake.gains.borrow(), [1.0, 1.0]);
    }
}
