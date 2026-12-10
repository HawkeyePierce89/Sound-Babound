//! What the tray menu and the global hotkeys do.
//!
//! This module is UI-free: it maps menu item ids and hotkey ids to
//! [`Action`]s, owns the decoded sounds, and turns a config's mic table into
//! the settings of anything implementing [`AudioControl`]. The controller
//! applies configs with it; the tray only wires events to it.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use babound_engine::{BuildErrorKind, CaptureStatus, Engine, MicSettings, MicStatus, Sound};
use global_hotkey::hotkey::HotKey;

use crate::config::{self, DEFAULT_CONFIG, MicConfig, RawConfig, ResolvedConfig};
use crate::platform::MicrophoneAccess;
use crate::sound_list::{self, DecodeCache, IdCounter, SoundId, SoundList, Unplayable};
use crate::text::Text;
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
/// Menu id of the "Open Sound-Babound" item. It is not an [`Action`] of
/// the board: the shell's menu forwarder turns its click into the same
/// show request as a Dock click or a second launch.
pub const MENU_OPEN: &str = "open";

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
    pub unplayable: Option<Unplayable>,
}

impl SoundItem {
    pub fn new(
        id: SoundId,
        label: &str,
        hotkey: Option<HotKey>,
        unplayable: Option<Unplayable>,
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
    minimize_to_tray: bool,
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
            minimize_to_tray: config.minimize_to_tray,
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

    /// Whether closing the main window hides it (true) or quits the app.
    pub fn minimize_to_tray(&self) -> bool {
        self.minimize_to_tray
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
    /// Whether the last gains-only [`AudioControl::set_mic`] was refused (a
    /// full command queue), so the caller should send the same settings
    /// again. False for a control that never refuses.
    fn mic_gains_pending(&self) -> bool {
        false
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

    fn mic_gains_pending(&self) -> bool {
        Engine::mic_gains_pending(self)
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
        device_uid: mic.device_uid().map(str::to_owned),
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

    /// Whether the last decision kept the capture off (the permission was
    /// denied).
    pub fn denied(&self) -> bool {
        self.decided == Some(false)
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

/// Turns the mic path on, off or changes it to match `mic`. A failure is
/// logged; the mic path is then off.
pub fn apply_mic(control: &mut impl AudioControl, mic: &MicConfig, capture: bool) {
    if let Err(err) = control.set_mic(mic_settings(mic, capture)) {
        tracing::error!("{err:#}; running without the mic path");
    }
}

/// The text of the tray's "Mic to call" item. While turning the mic on is
/// refused (`presence::mic_toggle`), the item reads
/// [`Text::MicToggleRefused`] instead.
pub fn mic_toggle_label(enabled: bool) -> Text {
    if enabled {
        Text::MicToggleOn
    } else {
        Text::MicToggleOff
    }
}

/// The text of the tray's mic status line. `not_found` is the platform's
/// note for a virtual device that no output matches (see
/// `platform::virtual_mic_not_found`). The capture state is appended only
/// when the microphone cannot be heard, with a short reason when the capture
/// is unavailable ([`capture_unavailable_reason`]).
pub fn mic_status_label(status: &MicStatus, not_found: Text) -> Text {
    match status {
        MicStatus::Off => Text::MicStatusOff,
        MicStatus::Starting => Text::MicStatusStarting,
        MicStatus::NotFound(_) => Text::MicStatusNotFound {
            note: Box::new(not_found),
        },
        MicStatus::Failed(_) => Text::MicStatusError,
        MicStatus::Active { device, capture } => match capture {
            CaptureStatus::Running(_) | CaptureStatus::Starting => Text::MicStatusActive {
                device: device.clone(),
            },
            CaptureStatus::Disabled => Text::MicStatusActiveDenied {
                device: device.clone(),
            },
            CaptureStatus::Unavailable { kind, .. } => Text::MicStatusActiveUnavailable {
                device: device.clone(),
                kind: *kind,
            },
        },
    }
}

/// A short reason, for the tray's status line and the mic indicator, why
/// the capture failed to build with this kind of error. The full error is in
/// the log.
pub fn capture_unavailable_reason(kind: BuildErrorKind) -> Text {
    match kind {
        BuildErrorKind::FeedbackExcluded => Text::CaptureFeedbackExcluded,
        BuildErrorKind::NoDevice => Text::CaptureNoDevice,
        BuildErrorKind::DeviceNotFound => Text::CaptureDeviceNotFound,
        BuildErrorKind::UnsupportedFormat | BuildErrorKind::Backend => Text::CaptureError,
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
    sounds: HashMap<SoundId, Result<LoadedSound, Unplayable>>,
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
                Ok(source) => cache
                    .get(source, &row.name)
                    .map(|sound| LoadedSound {
                        sound,
                        gain: row.gain,
                    })
                    .map_err(Unplayable::Load),
                Err(reason) => Err(Unplayable::Resolve(reason.clone())),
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

    /// The sound list in display order.
    pub fn list(&self) -> &SoundList {
        &self.list
    }

    /// How many decodes the board's cache ran.
    #[cfg(test)]
    pub fn decodes(&self) -> usize {
        self.cache.decodes()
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

/// The folder relative sound paths of the config at `path` resolve against.
pub fn config_dir_of(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new("."))
}

/// Reads, validates and decodes the config at `path`.
#[cfg(test)]
pub fn load_board(path: &Path) -> Result<Soundboard> {
    let raw = config::load(path)?;
    Ok(Soundboard::load(&raw, config_dir_of(path)))
}

/// The built-in default config (the built-in sound set).
pub fn fallback_config() -> Result<RawConfig> {
    config::parse(DEFAULT_CONFIG).context("built-in default config is invalid")
}

/// The board of the built-in default config.
pub fn fallback_board() -> Result<Soundboard> {
    Ok(Soundboard::load(&fallback_config()?, Path::new(".")))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::PathBuf;

    use global_hotkey::hotkey::{Code, Modifiers};

    use std::fs;

    use super::*;
    use crate::config::DEMO;
    use crate::lang::Lang;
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
            SoundItem::new(
                SoundId(5),
                "gone",
                None,
                Some(Unplayable::Resolve(crate::config::ResolveError::EmptyPath)),
            ),
        ]
    }

    fn sample_map() -> ActionMap {
        ActionMap::new(&sample_config(), sample_items())
    }

    fn map_of(config: &ResolvedConfig) -> ActionMap {
        ActionMap::new(config, Vec::new())
    }

    fn mic_on(device: &str) -> MicConfig {
        MicConfig {
            enabled: true,
            virtual_device: device.into(),
            device_prefer: None,
            device_explicit: true,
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
        // "Open Sound-Babound" is the shell's show request, not a board
        // action.
        assert_eq!(map.for_menu_id(MENU_OPEN), None);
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
    fn playing_an_unplayable_sound_logs_its_reason_as_today() {
        let dir = TempDir::new("actions-unplayable-log");
        let path = write_config(
            &dir,
            "[[sound]]\nname = \"gone\"\npath = \"builtin:nope\"\n",
        );
        let board = load_board(&path).unwrap();
        let gone = item(&board, "gone").id;
        let audio = FakeAudio::new();
        let logs = crate::test_support::capture_logs(|| board.play(gone, &audio));
        assert_eq!(
            logs,
            [format!(
                "WARN unknown built-in sound \"builtin:nope\"; available: {}; \
                 the sound cannot play id={gone}",
                crate::config::available_builtins()
            )]
        );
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
                .to_string()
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
    fn mic_settings_follow_the_config_and_the_platform_exclusions() {
        assert_eq!(mic_settings(&MicConfig::default(), true), None);
        for capture in [true, false] {
            assert_eq!(
                mic_settings(&mic_on("My Cable"), capture),
                Some(MicSettings {
                    device_match: "My Cable".into(),
                    device_prefer: None,
                    device_uid: None,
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
    fn only_the_implicit_target_carries_the_platform_uid() {
        // The file names no device: the platform's UID (the driver's on
        // macOS, none elsewhere).
        let implicit = MicConfig {
            enabled: true,
            ..MicConfig::default()
        };
        assert_eq!(
            settings_for(&implicit, true).device_uid.as_deref(),
            platform::default_virtual_device_uid()
        );
        // A pattern the file sets, even the default's spelling, matches by
        // name only.
        let spelled = MicConfig {
            device_explicit: true,
            ..implicit.clone()
        };
        assert_eq!(spelled.virtual_device, platform::default_virtual_device());
        assert_eq!(settings_for(&spelled, true).device_uid, None);
        assert_eq!(settings_for(&mic_on("BlackHole"), true).device_uid, None);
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
    fn the_gate_reports_its_last_decision() {
        let mut gate = CaptureGate::default();
        assert!(!gate.denied(), "nothing decided yet");
        let on = mic_on("Cable");
        gate.capture(MicrophoneAccess::Denied, &on);
        assert!(gate.denied());
        gate.capture(MicrophoneAccess::Undetermined, &on);
        assert!(!gate.denied());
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
    fn the_mic_toggle_maps_to_its_action() {
        let map = sample_map();
        assert_eq!(map.for_menu_id(MENU_TOGGLE_MIC), Some(Action::ToggleMic));
    }

    #[test]
    fn mic_toggle_label_names_the_state() {
        assert_eq!(mic_toggle_label(true).render(Lang::En), "Mic to call: on");
        assert_eq!(mic_toggle_label(false).render(Lang::En), "Mic to call: off");
        assert_eq!(
            mic_toggle_label(true).render(Lang::Ru),
            "Микрофон в звонок: вкл."
        );
        assert_eq!(
            mic_toggle_label(false).render(Lang::Ru),
            "Микрофон в звонок: выкл."
        );
    }

    /// Every mic status, with its status line in English and in Russian.
    fn every_status_label() -> Vec<(MicStatus, &'static str, &'static str)> {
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
        vec![
            (
                MicStatus::Off,
                "Virtual mic: off",
                "Виртуальный микрофон: выключен",
            ),
            (
                MicStatus::Starting,
                "Virtual mic: starting",
                "Виртуальный микрофон: запуск",
            ),
            (
                MicStatus::NotFound("BlackHole".into()),
                "Virtual mic: not found, install the Sound-Babound Mic driver",
                "Виртуальный микрофон: не найден, установите драйвер Sound-Babound Mic",
            ),
            (
                MicStatus::Failed("device busy".into()),
                "Virtual mic: error, see log",
                "Виртуальный микрофон: ошибка, см. журнал",
            ),
            (
                active(CaptureStatus::Running("MacBook Mic".into())),
                "Virtual mic: BlackHole 2ch (active)",
                "Виртуальный микрофон: BlackHole 2ch (активен)",
            ),
            (
                active(CaptureStatus::Starting),
                "Virtual mic: BlackHole 2ch (active)",
                "Виртуальный микрофон: BlackHole 2ch (активен)",
            ),
            (
                active(CaptureStatus::Disabled),
                "Virtual mic: BlackHole 2ch (active, microphone access denied)",
                "Виртуальный микрофон: BlackHole 2ch (активен, доступ к микрофону запрещён)",
            ),
            (
                unavailable(BuildErrorKind::FeedbackExcluded),
                "Virtual mic: BlackHole 2ch (active, microphone unavailable: \
                 default input is the virtual mic device)",
                "Виртуальный микрофон: BlackHole 2ch (активен, микрофон недоступен: \
                 вход по умолчанию — виртуальный микрофон)",
            ),
            (
                unavailable(BuildErrorKind::NoDevice),
                "Virtual mic: BlackHole 2ch (active, microphone unavailable: no input device)",
                "Виртуальный микрофон: BlackHole 2ch (активен, микрофон недоступен: \
                 нет устройства ввода)",
            ),
            (
                unavailable(BuildErrorKind::DeviceNotFound),
                "Virtual mic: BlackHole 2ch (active, microphone unavailable: \
                 input device not found)",
                "Виртуальный микрофон: BlackHole 2ch (активен, микрофон недоступен: \
                 устройство ввода не найдено)",
            ),
            (
                unavailable(BuildErrorKind::UnsupportedFormat),
                "Virtual mic: BlackHole 2ch (active, microphone unavailable: error, see log)",
                "Виртуальный микрофон: BlackHole 2ch (активен, микрофон недоступен: \
                 ошибка, см. журнал)",
            ),
            (
                unavailable(BuildErrorKind::Backend),
                "Virtual mic: BlackHole 2ch (active, microphone unavailable: error, see log)",
                "Виртуальный микрофон: BlackHole 2ch (активен, микрофон недоступен: \
                 ошибка, см. журнал)",
            ),
        ]
    }

    #[test]
    fn mic_status_labels_cover_every_status() {
        for (status, en, ru) in every_status_label() {
            let label = mic_status_label(&status, Text::MicNotFoundMacos);
            assert_eq!(label.render(Lang::En), en, "{status:?}");
            assert_eq!(label.render(Lang::Ru), ru, "{status:?}");
        }
        // The platform note is used verbatim, so Linux reads naturally.
        let linux = mic_status_label(
            &MicStatus::NotFound("sound_babound_sink".into()),
            Text::MicNotFoundLinux,
        );
        assert_eq!(
            linux.render(Lang::En),
            "Virtual mic: could not create it, see log"
        );
        assert_eq!(
            linux.render(Lang::Ru),
            "Виртуальный микрофон: не удалось создать, см. журнал"
        );
    }

    #[test]
    fn the_status_shows_a_real_name_as_it_is_and_no_name_translated() {
        use babound_engine::DeviceName;

        let active = |device| MicStatus::Active {
            device,
            capture: CaptureStatus::Starting,
        };
        // A device without a name: the placeholder in the language.
        let unknown = mic_status_label(&active(DeviceName::Unknown), Text::MicNotFoundMacos);
        assert_eq!(
            unknown.render(Lang::En),
            "Virtual mic: <unknown device> (active)"
        );
        assert_eq!(
            unknown.render(Lang::Ru),
            "Виртуальный микрофон: <неизвестное устройство> (активен)"
        );
        // A real device named exactly like the placeholder keeps its name.
        let lookalike = mic_status_label(
            &active(DeviceName::Named("<unknown device>".into())),
            Text::MicNotFoundMacos,
        );
        assert_eq!(
            lookalike.render(Lang::Ru),
            "Виртуальный микрофон: <unknown device> (активен)"
        );
    }

    #[test]
    fn every_platform_note_reads_in_both_languages() {
        for (note, en, ru) in [
            (
                Text::MicNotFoundMacos,
                "not found, install the Sound-Babound Mic driver",
                "не найден, установите драйвер Sound-Babound Mic",
            ),
            (
                Text::MicNotFoundWindows,
                "not found, install VB-CABLE from the Sound-Babound window",
                "не найден, установите VB-CABLE из окна Sound-Babound",
            ),
            (
                Text::MicNotFoundLinux,
                "could not create it, see log",
                "не удалось создать, см. журнал",
            ),
            (
                Text::MicNotFoundOther,
                "not found, check [mic] virtual_device",
                "не найден, проверьте [mic] virtual_device",
            ),
        ] {
            assert_eq!(note.render(Lang::En), en);
            assert_eq!(note.render(Lang::Ru), ru);
        }
        // This platform's note is one of them.
        assert!(matches!(
            platform::virtual_mic_not_found(),
            Text::MicNotFoundMacos
                | Text::MicNotFoundWindows
                | Text::MicNotFoundLinux
                | Text::MicNotFoundOther
        ));
    }

    #[test]
    fn every_capture_unavailable_reason_reads_as_today() {
        for (kind, en, ru) in [
            (
                BuildErrorKind::FeedbackExcluded,
                "default input is the virtual mic device",
                "вход по умолчанию — виртуальный микрофон",
            ),
            (
                BuildErrorKind::NoDevice,
                "no input device",
                "нет устройства ввода",
            ),
            (
                BuildErrorKind::DeviceNotFound,
                "input device not found",
                "устройство ввода не найдено",
            ),
            (
                BuildErrorKind::UnsupportedFormat,
                "error, see log",
                "ошибка, см. журнал",
            ),
            (
                BuildErrorKind::Backend,
                "error, see log",
                "ошибка, см. журнал",
            ),
        ] {
            let reason = capture_unavailable_reason(kind);
            assert_eq!(reason.render(Lang::En), en, "{kind:?}");
            assert_eq!(reason.render(Lang::Ru), ru, "{kind:?}");
        }
    }
}
