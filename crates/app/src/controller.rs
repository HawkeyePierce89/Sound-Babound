//! The controller: the committed config and applying it.
//!
//! [`Controller`] owns, on the event loop thread, the config path, whether
//! the file is usable ([`ConfigState`]), the board of the committed config
//! (with its decode cache), the audio, the registered global hotkeys and the
//! master gain still waiting for the engine. Every edit, from the tray or
//! the window, goes through [`Controller::edit`]: it is saved first, and
//! only a committed file is applied, as a diff that decodes only new sources
//! and never touches the voices that are playing.
//!
//! While the window captures a hotkey, the controller is suspended
//! ([`Controller::suspend`]): every hotkey is unregistered and edits defer
//! their registration until [`Controller::resume`] registers the latest
//! committed bindings. Each suspension bumps the [`HotkeyGeneration`] that
//! the forwarding handler stamps on every hotkey event, so a press queued
//! before it is dropped ([`hotkey_is_current`]).

use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Result;
use global_hotkey::GlobalHotKeyManager;
use global_hotkey::hotkey::HotKey;

use crate::actions::{self, ActionMap, AudioControl, CaptureGate, Soundboard};
use crate::config::{self, ConfigLoadError, RawConfig};
use crate::config_edit::{ConfigEdit, EditFailure, EntryTarget, edit_config};
use crate::lang::Lang;
use crate::platform::{self, MicrophoneAccess};
use crate::sound_list::{ListChange, SoundId, SoundList};
use crate::text::Text;

/// One committed version of the config file.
#[derive(Debug, Clone, PartialEq)]
pub struct Revision {
    /// Grows with every successful edit and reload.
    pub number: u64,
    /// The committed config, as the file holds it.
    pub raw: RawConfig,
}

/// Whether the config file can be edited.
#[derive(Debug, Clone, PartialEq)]
pub enum ConfigState {
    /// The board is the file's committed config (the built-in default
    /// config when the file location is unknown).
    Ok(Revision),
    /// The file did not load (it does not parse, or cannot be read). The
    /// board is the one in use before (the built-in default config at
    /// startup) and edits are refused until a reload succeeds. The error
    /// names the file.
    Broken(ConfigLoadError),
}

/// Why the controller refused an edit or a reload without trying it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The config file did not load; it must be fixed and reloaded first.
    Broken,
    /// The config file location is unknown.
    NoConfigFile,
    /// The app is quitting.
    ShuttingDown,
}

impl Refusal {
    /// The refusal as a UI text.
    pub fn text(self) -> Text {
        match self {
            Refusal::Broken => Text::RefusalBroken,
            Refusal::NoConfigFile => Text::RefusalNoConfigFile,
            Refusal::ShuttingDown => Text::RefusalShuttingDown,
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text().render(Lang::En))
    }
}

impl std::error::Error for Refusal {}

/// What a successful reload invalidated: every sound has a fresh id, so
/// name drafts, an audition and a hotkey capture aimed at an old id are
/// stale and must be dropped.
#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invalidated;

/// The latest committed master gain until the engine accepts it. A full
/// command queue rejects a change; the value is then kept and retried on
/// every loop tick until it is accepted or a newer value replaces it.
#[derive(Debug, Default)]
pub struct GainRetry {
    pending: Option<f32>,
}

impl GainRetry {
    /// Sends `gain`, replacing any value still pending, and keeps it for a
    /// retry if the engine rejects it.
    pub fn set(&mut self, gain: f32, control: &impl AudioControl) {
        self.pending = Some(gain);
        if self.retry(control) {
            tracing::warn!(
                master_gain = gain,
                "engine command queue is full; the master gain will be retried"
            );
        }
    }

    /// Sends the pending value again, if there is one. Returns whether a
    /// value is still pending.
    pub fn retry(&mut self, control: &impl AudioControl) -> bool {
        if let Some(gain) = self.pending
            && control.set_master_gain(gain)
        {
            tracing::debug!(master_gain = gain, "master gain applied");
            self.pending = None;
        }
        self.pending.is_some()
    }

    /// The value waiting for the engine.
    #[cfg(test)]
    pub fn pending(&self) -> Option<f32> {
        self.pending
    }

    /// Forgets the pending value (on shutdown).
    pub fn clear(&mut self) {
        self.pending = None;
    }
}

/// The board change an edit makes, which decides the ids of a rebuild.
/// Pure.
pub fn list_change(edit: &ConfigEdit) -> ListChange {
    match edit {
        ConfigEdit::AddSound { .. } => ListChange::Added,
        ConfigEdit::RemoveSound {
            target: EntryTarget::Entry { index, .. },
        }
        | ConfigEdit::RemoveSound {
            target:
                EntryTarget::Canonical {
                    expected: Some((index, _)),
                    ..
                },
        } => ListChange::Removed(*index),
        // A built-in row with no entry cannot be removed: the edit is
        // refused before the change is used.
        ConfigEdit::RemoveSound { .. }
        | ConfigEdit::SetName { .. }
        | ConfigEdit::SetHotkey { .. }
        | ConfigEdit::SetStopAllHotkey(_)
        | ConfigEdit::SetMasterGain(_)
        | ConfigEdit::SetMinimizeToTray(_)
        | ConfigEdit::SetMicEnabled(_)
        | ConfigEdit::SetMicSoundGain(_)
        | ConfigEdit::SetMicInputGain(_) => ListChange::Metadata,
    }
}

/// The suspension generation, shared between the controller (which bumps
/// it on every suspension) and the global hotkey forwarding handler (which
/// stamps it on every event it forwards). Cheap to clone.
#[derive(Debug, Clone, Default)]
pub struct HotkeyGeneration(Arc<AtomicU64>);

impl HotkeyGeneration {
    /// The generation to stamp on an event now.
    pub fn current(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }

    /// Starts a new generation and returns it.
    fn bump(&self) -> u64 {
        self.0.fetch_add(1, Ordering::AcqRel) + 1
    }
}

/// Whether a hotkey event stamped with generation `stamped` still counts:
/// never while the hotkeys are suspended, and never for an event stamped
/// before the latest suspension (`current`), even once resumed. Pure.
pub fn hotkey_is_current(stamped: u64, current: u64, suspended: bool) -> bool {
    !suspended && stamped >= current
}

/// What [`Hotkeys`] needs from the OS hotkey manager. A recording fake
/// stands in for it in tests.
pub trait HotkeyBackend {
    fn register(&self, hotkey: HotKey) -> global_hotkey::Result<()>;
    fn unregister(&self, hotkey: HotKey) -> global_hotkey::Result<()>;
}

impl HotkeyBackend for GlobalHotKeyManager {
    fn register(&self, hotkey: HotKey) -> global_hotkey::Result<()> {
        GlobalHotKeyManager::register(self, hotkey)
    }

    fn unregister(&self, hotkey: HotKey) -> global_hotkey::Result<()> {
        GlobalHotKeyManager::unregister(self, hotkey)
    }
}

/// The registered global hotkeys.
pub struct Hotkeys<M = GlobalHotKeyManager> {
    /// `None` when global hotkeys are unavailable (Wayland, or the manager
    /// failed to start).
    manager: Option<M>,
    registered: Vec<HotKey>,
}

impl<M> Hotkeys<M> {
    pub fn disabled() -> Hotkeys<M> {
        Hotkeys::with_manager(None)
    }

    pub fn with_manager(manager: Option<M>) -> Hotkeys<M> {
        Hotkeys {
            manager,
            registered: Vec::new(),
        }
    }

    /// How many hotkeys are registered.
    pub fn len(&self) -> usize {
        self.registered.len()
    }
}

impl Hotkeys {
    /// Starts the hotkey manager if the platform supports global hotkeys.
    pub fn start() -> Hotkeys {
        if !platform::global_hotkeys_supported() {
            tracing::warn!(
                "global hotkeys are not supported in a Wayland session; \
                 sounds can still be played from the tray menu"
            );
            return Hotkeys::disabled();
        }
        match GlobalHotKeyManager::new() {
            Ok(manager) => Hotkeys::with_manager(Some(manager)),
            Err(err) => {
                tracing::warn!("cannot start global hotkeys: {err}; use the tray menu");
                Hotkeys::disabled()
            }
        }
    }
}

impl<M: HotkeyBackend> Hotkeys<M> {
    /// Registers each hotkey. A refusal is logged and that hotkey skipped;
    /// returns the ids the OS refused. Without a manager nothing is tried
    /// and nothing is refused.
    pub fn register(&mut self, hotkeys: &[HotKey]) -> Vec<u32> {
        let Some(manager) = &self.manager else {
            return Vec::new();
        };
        let mut refused = Vec::new();
        for &hotkey in hotkeys {
            match manager.register(hotkey) {
                Ok(()) => {
                    tracing::debug!(%hotkey, "hotkey registered");
                    self.registered.push(hotkey);
                }
                Err(err) => {
                    tracing::warn!(%hotkey, "cannot register hotkey: {err}; skipped");
                    refused.push(hotkey.id());
                }
            }
        }
        refused
    }

    pub fn unregister_all(&mut self) {
        let Some(manager) = &self.manager else {
            return;
        };
        for hotkey in self.registered.drain(..) {
            if let Err(err) = manager.unregister(hotkey) {
                tracing::debug!(%hotkey, "cannot unregister hotkey: {err}");
            }
        }
    }

    /// Swaps the registered set for `hotkeys`. Everything old is unregistered
    /// first, so a hotkey kept across a reload registers cleanly. Returns
    /// the ids the OS refused.
    pub fn replace(&mut self, hotkeys: &[HotKey]) -> Vec<u32> {
        self.unregister_all();
        self.register(hotkeys)
    }

    /// Brings the registered set to `wanted`, touching only what changed:
    /// unregisters the hotkeys no longer wanted and registers the new ones,
    /// except those in `skip` (the OS refused them before). A hotkey kept by
    /// the edit stays registered throughout. Returns the newly refused ids.
    pub fn update(&mut self, wanted: &[HotKey], skip: &HashSet<u32>) -> Vec<u32> {
        let Some(manager) = &self.manager else {
            return Vec::new();
        };
        self.registered.retain(|&hotkey| {
            if wanted.contains(&hotkey) {
                return true;
            }
            if let Err(err) = manager.unregister(hotkey) {
                tracing::debug!(%hotkey, "cannot unregister hotkey: {err}");
            }
            false
        });
        let new: Vec<HotKey> = wanted
            .iter()
            .copied()
            .filter(|hotkey| !self.registered.contains(hotkey) && !skip.contains(&hotkey.id()))
            .collect();
        self.register(&new)
    }
}

/// The committed config and everything applied from it. See the module
/// docs.
pub struct Controller<A, H = GlobalHotKeyManager> {
    /// `None` if the config file location is unknown; edits and reloads
    /// are then refused.
    path: Option<PathBuf>,
    state: ConfigState,
    /// The number the next revision gets.
    next_revision: u64,
    board: Soundboard,
    /// `None` once taken for the shutdown.
    audio: Option<A>,
    hotkeys: Hotkeys<H>,
    /// Ids of the committed hotkeys the OS refused to register.
    refused: HashSet<u32>,
    /// Whether a hotkey capture holds every hotkey unregistered.
    suspended: bool,
    generation: HotkeyGeneration,
    gain: GainRetry,
    /// Whether the audio refused the last mic gains change (a full command
    /// queue), so [`Controller::retry_gains`] sends the mic settings again.
    mic_gains_pending: bool,
    /// Turns the microphone permission into the mic path's capture flag.
    capture_gate: CaptureGate,
    /// Reads the microphone permission (the platform's, or a fake).
    access: fn() -> MicrophoneAccess,
    shutting_down: bool,
}

impl<A: AudioControl, H: HotkeyBackend> Controller<A, H> {
    /// Loads the config at `path` and applies its master gain and mic
    /// settings to `audio`. A file that does not load gives the built-in
    /// default config's board with [`ConfigState::Broken`] (logged), so the
    /// app always starts; the path is kept, so the fixed file can be
    /// reloaded. Without a path the built-in default config is used and
    /// nothing can be saved. Hotkeys are registered later, by
    /// [`Controller::install_hotkeys`]. `access` reads the microphone
    /// permission.
    pub fn start(
        path: Option<PathBuf>,
        audio: A,
        access: fn() -> MicrophoneAccess,
    ) -> Result<Controller<A, H>> {
        let (board, state) = initial_board(path.as_deref())?;
        let mut controller = Controller {
            path,
            state,
            next_revision: 1,
            board,
            audio: Some(audio),
            hotkeys: Hotkeys::disabled(),
            refused: HashSet::new(),
            suspended: false,
            generation: HotkeyGeneration::default(),
            gain: GainRetry::default(),
            mic_gains_pending: false,
            capture_gate: CaptureGate::default(),
            access,
            shutting_down: false,
        };
        controller.apply_gain();
        controller.apply_mic();
        Ok(controller)
    }

    /// Takes over `hotkeys` and registers the board's hotkeys with it
    /// (once resumed, if suspended).
    pub fn install_hotkeys(&mut self, hotkeys: Hotkeys<H>) {
        self.hotkeys = hotkeys;
        self.register_all();
    }

    /// The generation to share with the hotkey forwarding handler.
    pub fn hotkey_generation(&self) -> HotkeyGeneration {
        self.generation.clone()
    }

    /// Whether a hotkey event stamped with `stamped` is acted on (see
    /// [`hotkey_is_current`]).
    pub fn accepts_hotkey(&self, stamped: u64) -> bool {
        hotkey_is_current(stamped, self.generation.current(), self.suspended)
    }

    /// Ids of the committed hotkeys the OS refused to register: saved in
    /// the file, but not available.
    pub fn refused(&self) -> &HashSet<u32> {
        &self.refused
    }

    /// Suspends the hotkeys for a capture: bumps the generation (so events
    /// already stamped are dropped) and unregisters every hotkey. Edits
    /// and reloads defer their registration until [`Controller::resume`].
    /// Returns the new generation.
    pub fn suspend(&mut self) -> u64 {
        self.suspended = true;
        let generation = self.generation.bump();
        self.hotkeys.unregister_all();
        tracing::debug!(generation, "hotkeys suspended");
        generation
    }

    /// Ends a suspension: registers the latest committed bindings, except
    /// those the OS refused before while the config keeps them. Nothing
    /// without a suspension or once shutting down.
    pub fn resume(&mut self) {
        if !self.suspended || self.shutting_down {
            return;
        }
        self.suspended = false;
        self.update_hotkeys();
        tracing::debug!(hotkeys = self.hotkeys.len(), "hotkeys resumed");
    }

    /// The board of the committed config.
    pub fn map(&self) -> &ActionMap {
        self.board.map()
    }

    /// The sound list of the committed config, in display order.
    pub fn sound_list(&self) -> &SoundList {
        self.board.list()
    }

    #[cfg(test)]
    pub fn board(&self) -> &Soundboard {
        &self.board
    }

    pub fn audio(&self) -> Option<&A> {
        self.audio.as_ref()
    }

    pub fn audio_mut(&mut self) -> Option<&mut A> {
        self.audio.as_mut()
    }

    /// How many hotkeys are registered.
    pub fn hotkey_count(&self) -> usize {
        self.hotkeys.len()
    }

    /// The current committed revision; `None` while the file is broken.
    #[cfg(test)]
    pub fn revision(&self) -> Option<&Revision> {
        match &self.state {
            ConfigState::Ok(revision) => Some(revision),
            ConfigState::Broken(_) => None,
        }
    }

    /// The config file's path; `None` if its location is unknown.
    pub fn config_path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn config_state(&self) -> &ConfigState {
        &self.state
    }

    /// Whether closing the main window hides it (true) or quits the app:
    /// the committed value, true for a missing key and for the fallback
    /// board.
    pub fn minimize_to_tray(&self) -> bool {
        self.board.map().minimize_to_tray()
    }

    /// Plays sound `id` (see [`Soundboard::play`]). Nothing after shutdown.
    pub fn play(&self, id: SoundId) {
        if let Some(audio) = &self.audio {
            self.board.play(id, audio);
        }
    }

    /// Saves `edit` to the config file and applies the committed result.
    ///
    /// Refused (with a [`Refusal`]) while the file is broken, without a
    /// config file and once shutting down. A failed save changes nothing at
    /// runtime and returns its error ([`EditFailure::Edit`] for a refused
    /// target).
    /// On success the revision grows and only the diff is applied: changed
    /// hotkeys, a changed master gain and a changed `[mic]` table. Sounds
    /// already decoded are reused, and playing voices continue.
    ///
    /// The edit is made on the file as it is on disk. If it no longer holds
    /// the committed revision (edited by hand since the last load), the
    /// diff would keep ids for entries that moved, so the result is applied
    /// in full instead, as a reload does: fresh ids (the window sees every
    /// old row as removed), every hotkey, the gain and the mic settings.
    pub fn edit(&mut self, edit: ConfigEdit) -> Result<(), EditFailure> {
        let path = self.editable_path()?;
        let change = list_change(&edit);
        let committed = edit_config(&path, edit)?;
        let changed_on_disk = match &self.state {
            ConfigState::Ok(revision) => !same_config(&revision.raw, &committed.before),
            ConfigState::Broken(_) => true,
        };
        if changed_on_disk {
            tracing::info!("the config file changed on disk since it was loaded; applied in full");
            self.apply_in_full(&path, committed.raw);
        } else {
            self.commit(&path, committed.raw, change);
        }
        Ok(())
    }

    /// The tray's "Mic to call" toggle: flips `[mic] enabled` through
    /// [`Controller::edit`]. A save that fails applies nothing. Returns
    /// whether the mic is now enabled.
    pub fn toggle_mic(&mut self) -> Result<bool, EditFailure> {
        let enabled = !self.board.map().mic().enabled;
        self.edit(ConfigEdit::SetMicEnabled(enabled))?;
        let enabled = self.board.map().mic().enabled;
        tracing::info!(enabled, "virtual mic toggled");
        Ok(enabled)
    }

    /// Re-reads the config file and applies it in full: a new board with
    /// fresh ids and every sound decoded again, every hotkey registered
    /// again, the master gain and the mic settings sent again (the engine
    /// restarts the mic path only if its device changed).
    ///
    /// A file that does not load keeps the current board and makes the
    /// state [`ConfigState::Broken`]; its error is returned. A successful
    /// reload makes the state `Ok` again and reports what it invalidated.
    pub fn reload(&mut self) -> Result<Invalidated, EditFailure> {
        if self.shutting_down {
            return Err(Refusal::ShuttingDown.into());
        }
        let Some(path) = self.path.clone() else {
            return Err(Refusal::NoConfigFile.into());
        };
        let raw = match config::load(&path) {
            Ok(raw) => raw,
            Err(err) => {
                self.state = ConfigState::Broken(err.clone());
                return Err(err.into());
            }
        };
        self.apply_in_full(&path, raw);
        Ok(Invalidated)
    }

    /// Re-applies the mic path if the microphone permission changed the
    /// capture flag since it was last decided (see
    /// [`actions::recheck_capture`]).
    pub fn recheck_capture(&mut self) -> bool {
        let Some(audio) = &mut self.audio else {
            return false;
        };
        let applied = actions::recheck_capture(
            audio,
            self.board.map().mic(),
            &mut self.capture_gate,
            (self.access)(),
        );
        if applied {
            self.mic_gains_pending = audio.mic_gains_pending();
        }
        applied
    }

    /// Whether the mic is on and its capture is kept off because the
    /// microphone permission was denied (the capture gate's last decision).
    pub fn capture_denied(&self) -> bool {
        self.board.map().mic().enabled && self.capture_gate.denied()
    }

    /// Retries a master gain the engine rejected and, while the engine has
    /// not taken the last mic gains change, sends the board's mic settings
    /// again. Returns whether either is still pending, so the loop wakes
    /// again for it.
    pub fn retry_gains(&mut self) -> bool {
        let Some(audio) = &self.audio else {
            return false;
        };
        let master = self.gain.retry(audio);
        if self.mic_gains_pending {
            self.apply_mic();
        }
        master || self.mic_gains_pending
    }

    /// Starts the shutdown (step 1 of [`lifecycle::Shutdown`]): from now on
    /// edits and reloads are refused, and a resume registers nothing.
    ///
    /// [`lifecycle::Shutdown`]: crate::lifecycle::Shutdown
    pub fn begin_shutdown(&mut self) {
        self.shutting_down = true;
    }

    /// Settles the accepted writes (step 2 of the shutdown). They are
    /// synchronous, so they are on disk already; only the pending master
    /// and mic gain retries are dropped.
    pub fn settle_writes(&mut self) {
        self.gain.clear();
        self.mic_gains_pending = false;
    }

    /// Unregisters every hotkey for good (step 3 of the shutdown).
    pub fn unregister_hotkeys(&mut self) {
        self.hotkeys.unregister_all();
    }

    /// Hands the audio over for its shutdown; `None` if already taken.
    pub fn take_audio(&mut self) -> Option<A> {
        self.audio.take()
    }

    /// The config path, if edits are allowed now.
    fn editable_path(&self) -> Result<PathBuf, Refusal> {
        if self.shutting_down {
            return Err(Refusal::ShuttingDown);
        }
        if let ConfigState::Broken(_) = self.state {
            return Err(Refusal::Broken);
        }
        self.path.clone().ok_or(Refusal::NoConfigFile)
    }

    /// Applies `raw`, read from `path`, in full: a new board with fresh ids
    /// and every sound decoded again, every hotkey registered again, the
    /// master gain and the mic settings sent again.
    fn apply_in_full(&mut self, path: &Path, raw: RawConfig) {
        // The old sounds are released here; voices still playing them hold
        // their own handles, freed through the garbage queue.
        self.board = self.board.reloaded(&raw, actions::config_dir_of(path));
        self.register_all();
        self.apply_gain();
        self.apply_mic();
        self.state = ConfigState::Ok(self.next_revision(raw));
    }

    /// Applies the committed `raw` of an edit that changed the entries by
    /// `change`.
    fn commit(&mut self, path: &Path, raw: RawConfig, change: ListChange) {
        let old_gain = self.board.map().master_gain();
        let mic_changed = match &self.state {
            ConfigState::Ok(revision) => revision.raw.mic != raw.mic,
            ConfigState::Broken(_) => true,
        };
        self.board
            .rebuild(&raw, actions::config_dir_of(path), change);
        self.update_hotkeys();
        if self.board.map().master_gain() != old_gain {
            self.apply_gain();
        }
        if mic_changed {
            self.apply_mic();
        }
        self.state = ConfigState::Ok(self.next_revision(raw));
    }

    /// Registers every hotkey of the board again, trying refused ones too.
    /// While suspended, only forgets the refusals, so the resume tries
    /// every hotkey.
    fn register_all(&mut self) {
        if self.suspended || self.shutting_down {
            self.refused.clear();
            return;
        }
        self.refused = self
            .hotkeys
            .replace(self.board.map().hotkeys())
            .into_iter()
            .collect();
    }

    /// Registers only the hotkeys the board changed; a hotkey refused
    /// before is not tried again while the config keeps it. While
    /// suspended (or shutting down), nothing is registered.
    fn update_hotkeys(&mut self) {
        let wanted = self.board.map().hotkeys();
        let ids: HashSet<u32> = wanted.iter().map(HotKey::id).collect();
        self.refused.retain(|id| ids.contains(id));
        if self.suspended || self.shutting_down {
            return;
        }
        let refused = self.hotkeys.update(wanted, &self.refused);
        self.refused.extend(refused);
    }

    /// Sends the board's master gain through the retry.
    fn apply_gain(&mut self) {
        if let Some(audio) = &self.audio {
            self.gain.set(self.board.map().master_gain(), audio);
        }
    }

    /// Sends the board's mic settings, deciding the capture from the
    /// microphone permission, and remembers whether the audio refused a
    /// gains change, for [`Controller::retry_gains`].
    fn apply_mic(&mut self) {
        let Some(audio) = &mut self.audio else {
            return;
        };
        let mic = self.board.map().mic();
        let capture = self.capture_gate.capture((self.access)(), mic);
        actions::apply_mic(audio, mic, capture);
        self.mic_gains_pending = audio.mic_gains_pending();
    }

    fn next_revision(&mut self, raw: RawConfig) -> Revision {
        let number = self.next_revision;
        self.next_revision += 1;
        Revision { number, raw }
    }
}

/// Whether `a` and `b` hold the same config. Compared through their debug
/// text, so a NaN gain (which TOML allows) still equals itself.
fn same_config(a: &RawConfig, b: &RawConfig) -> bool {
    a == b || format!("{a:?}") == format!("{b:?}")
}

/// The board and state to start with, see [`Controller::start`].
fn initial_board(path: Option<&Path>) -> Result<(Soundboard, ConfigState)> {
    let Some(path) = path else {
        tracing::warn!("no config file; using the built-in default config");
        let raw = actions::fallback_config()?;
        let board = Soundboard::load(&raw, Path::new("."));
        return Ok((board, ConfigState::Ok(Revision { number: 0, raw })));
    };
    match config::load(path) {
        Ok(raw) => {
            let board = Soundboard::load(&raw, actions::config_dir_of(path));
            Ok((board, ConfigState::Ok(Revision { number: 0, raw })))
        }
        Err(err) => {
            tracing::error!(
                "{err:#}; using the built-in default config until the file is fixed and reloaded"
            );
            Ok((actions::fallback_board()?, ConfigState::Broken(err)))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::fs;

    use babound_engine::{MicSettings, Sound};
    use global_hotkey::hotkey::{Code, Modifiers};

    use super::*;
    use crate::actions::mic_settings;
    use crate::config::{DEFAULT_CONFIG, DEFAULT_MASTER_GAIN, RawSound, builtin};
    use crate::config_edit::EditError;
    use crate::test_support::TempDir;

    /// Records every call; `accept_gain` decides whether the engine takes a
    /// master gain.
    struct FakeAudio {
        plays: RefCell<Vec<String>>,
        /// Every master gain sent, accepted or not.
        gains: RefCell<Vec<f32>>,
        accept_gain: Cell<bool>,
        mics: Vec<Option<MicSettings>>,
        /// What `mic_gains_pending` reports: the engine refused the last
        /// gains change.
        mic_gains_pending: Cell<bool>,
    }

    impl FakeAudio {
        fn new() -> FakeAudio {
            FakeAudio {
                plays: RefCell::new(Vec::new()),
                gains: RefCell::new(Vec::new()),
                accept_gain: Cell::new(true),
                mics: Vec::new(),
                mic_gains_pending: Cell::new(false),
            }
        }
    }

    impl AudioControl for FakeAudio {
        fn play(&self, sound: &Sound, _gain: f32) -> bool {
            self.plays.borrow_mut().push(sound.label().to_string());
            true
        }

        fn set_master_gain(&self, gain: f32) -> bool {
            self.gains.borrow_mut().push(gain);
            self.accept_gain.get()
        }

        fn set_mic(&mut self, settings: Option<MicSettings>) -> Result<()> {
            self.mics.push(settings);
            Ok(())
        }

        fn mic_gains_pending(&self) -> bool {
            self.mic_gains_pending.get()
        }
    }

    /// Tracks what the OS would have registered, and rejects like it does.
    #[derive(Default)]
    struct FakeBackend {
        live: RefCell<HashSet<HotKey>>,
        /// Every successful registration, in order.
        registrations: RefCell<Vec<HotKey>>,
        /// Hotkeys the "OS" refuses (taken by another app).
        taken: HashSet<HotKey>,
    }

    impl HotkeyBackend for FakeBackend {
        fn register(&self, hotkey: HotKey) -> global_hotkey::Result<()> {
            if self.taken.contains(&hotkey) {
                return Err(global_hotkey::Error::FailedToRegister(hotkey.to_string()));
            }
            if !self.live.borrow_mut().insert(hotkey) {
                return Err(global_hotkey::Error::AlreadyRegistered(hotkey));
            }
            self.registrations.borrow_mut().push(hotkey);
            Ok(())
        }

        fn unregister(&self, hotkey: HotKey) -> global_hotkey::Result<()> {
            if self.live.borrow_mut().remove(&hotkey) {
                Ok(())
            } else {
                Err(global_hotkey::Error::FailedToUnRegister(hotkey))
            }
        }
    }

    type TestController = Controller<FakeAudio, FakeBackend>;

    fn key(code: Code) -> HotKey {
        HotKey::new(Some(Modifiers::SHIFT), code)
    }

    fn ctrl_shift(code: Code) -> HotKey {
        HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), code)
    }

    fn with_backend(backend: FakeBackend) -> Hotkeys<FakeBackend> {
        Hotkeys::with_manager(Some(backend))
    }

    fn live(hotkeys: &Hotkeys<FakeBackend>) -> HashSet<HotKey> {
        hotkeys.manager.as_ref().unwrap().live.borrow().clone()
    }

    fn registrations(hotkeys: &Hotkeys<FakeBackend>) -> Vec<HotKey> {
        hotkeys
            .manager
            .as_ref()
            .unwrap()
            .registrations
            .borrow()
            .clone()
    }

    fn granted() -> MicrophoneAccess {
        MicrophoneAccess::Granted
    }

    fn denied() -> MicrophoneAccess {
        MicrophoneAccess::Denied
    }

    fn write_config(dir: &TempDir, text: &str) -> PathBuf {
        let path = dir.path().join("config.toml");
        fs::write(&path, text).unwrap();
        path
    }

    /// A controller on the config file `text`, with a fake hotkey manager.
    fn started(dir: &TempDir, text: &str) -> (TestController, PathBuf) {
        let path = write_config(dir, text);
        let mut controller =
            TestController::start(Some(path.clone()), FakeAudio::new(), granted).unwrap();
        controller.install_hotkeys(with_backend(FakeBackend::default()));
        (controller, path)
    }

    fn audio(controller: &TestController) -> &FakeAudio {
        controller.audio().unwrap()
    }

    fn labels(controller: &TestController) -> Vec<String> {
        controller
            .map()
            .sound_items()
            .iter()
            .map(|item| item.label.clone())
            .collect()
    }

    fn ids_by_label(controller: &TestController) -> HashMap<String, SoundId> {
        controller
            .map()
            .sound_items()
            .iter()
            .map(|item| (item.label.clone(), item.id))
            .collect()
    }

    /// The labels of the built-in sounds except the demo, in registry order.
    fn template_labels() -> Vec<String> {
        config::listed_builtins()
            .iter()
            .map(|entry| entry.label.to_owned())
            .collect()
    }

    fn revision_number(controller: &TestController) -> Option<u64> {
        controller.revision().map(|revision| revision.number)
    }

    fn refusal(err: &EditFailure) -> Option<Refusal> {
        match err {
            EditFailure::Refused(refusal) => Some(*refusal),
            _ => None,
        }
    }

    const MIC_CONFIG: &str = "# my comment\nmaster_gain = 0.5\n\n\
                              [mic]\nenabled = false # keep me\nvirtual_device = \"Cable\"\n";

    /// Stop all, one built-in with a hotkey and one user entry.
    const EDITABLE: &str = "stop_all_hotkey = \"Ctrl+Shift+0\"\n\
                            [[sound]]\nname = \"Rim\"\npath = \"builtin:rimshot\"\nhotkey = \"Ctrl+Shift+1\"\n\
                            [[sound]]\nname = \"Mine\"\npath = \"builtin:demo\"\nhotkey = \"Ctrl+Shift+2\"\n";

    fn mine() -> RawSound {
        RawSound {
            name: "Mine".into(),
            path: "builtin:demo".into(),
            hotkey: Some("Ctrl+Shift+2".into()),
            gain: 1.0,
        }
    }

    // --- Hotkeys -----------------------------------------------------------

    #[test]
    fn replace_keeps_a_hotkey_shared_by_old_and_new_config() {
        let (a, b, c) = (key(Code::Digit1), key(Code::Digit2), key(Code::Digit3));
        let mut hotkeys = with_backend(FakeBackend::default());
        assert!(hotkeys.register(&[a, b]).is_empty());
        assert!(hotkeys.replace(&[b, c]).is_empty());
        assert_eq!(hotkeys.registered, vec![b, c]);
        assert_eq!(live(&hotkeys), HashSet::from([b, c]));
    }

    #[test]
    fn failed_registration_is_skipped_and_reported() {
        let (a, c) = (key(Code::Digit1), key(Code::Digit3));
        let mut hotkeys = with_backend(FakeBackend {
            taken: HashSet::from([c]),
            ..FakeBackend::default()
        });
        assert_eq!(hotkeys.register(&[a, c]), [c.id()]);
        assert_eq!(hotkeys.registered, vec![a]);
        assert_eq!(live(&hotkeys), HashSet::from([a]));
        // Quitting later unregisters only what was registered, cleanly.
        hotkeys.unregister_all();
        assert!(hotkeys.registered.is_empty());
        assert!(live(&hotkeys).is_empty());
    }

    #[test]
    fn unregister_all_leaves_nothing_registered() {
        let mut hotkeys = with_backend(FakeBackend::default());
        hotkeys.register(&[key(Code::Digit1), key(Code::Digit2)]);
        hotkeys.unregister_all();
        assert!(hotkeys.registered.is_empty());
        assert!(live(&hotkeys).is_empty());
    }

    #[test]
    fn disabled_hotkeys_register_nothing_and_refuse_nothing() {
        let mut hotkeys = Hotkeys::<FakeBackend>::disabled();
        assert!(hotkeys.register(&[key(Code::Digit1)]).is_empty());
        assert!(hotkeys.registered.is_empty());
        assert!(hotkeys.replace(&[key(Code::Digit2)]).is_empty());
        assert!(
            hotkeys
                .update(&[key(Code::Digit3)], &HashSet::new())
                .is_empty()
        );
        assert_eq!(hotkeys.len(), 0);
    }

    #[test]
    fn update_touches_only_the_changed_hotkeys() {
        let (a, b, c, d) = (
            key(Code::Digit1),
            key(Code::Digit2),
            key(Code::Digit3),
            key(Code::Digit4),
        );
        let mut hotkeys = with_backend(FakeBackend {
            taken: HashSet::from([d]),
            ..FakeBackend::default()
        });
        hotkeys.register(&[a, b]);
        assert_eq!(hotkeys.update(&[b, c, d], &HashSet::new()), [d.id()]);
        assert_eq!(live(&hotkeys), HashSet::from([b, c]));
        // `b` was registered once, never again.
        assert_eq!(registrations(&hotkeys), [a, b, c]);
        // A refused hotkey in `skip` is not tried again.
        assert!(
            hotkeys
                .update(&[b, c, d], &HashSet::from([d.id()]))
                .is_empty()
        );
        assert_eq!(registrations(&hotkeys), [a, b, c]);
    }

    // --- The diff of an edit -------------------------------------------

    #[test]
    fn only_adds_and_removals_change_the_list() {
        let rimshot = builtin("rimshot").unwrap();
        let canonical = |expected| EntryTarget::Canonical {
            builtin: rimshot,
            expected,
        };
        let entry = EntryTarget::Entry {
            index: 3,
            expected: mine(),
        };
        let add = ConfigEdit::AddSound {
            name: "x".into(),
            path: "x.wav".into(),
        };
        assert_eq!(list_change(&add), ListChange::Added);
        assert_eq!(
            list_change(&ConfigEdit::RemoveSound {
                target: entry.clone()
            }),
            ListChange::Removed(3)
        );
        assert_eq!(
            list_change(&ConfigEdit::RemoveSound {
                target: canonical(Some((1, mine())))
            }),
            ListChange::Removed(1)
        );
        for edit in [
            ConfigEdit::RemoveSound {
                target: canonical(None),
            },
            ConfigEdit::SetName {
                target: entry.clone(),
                name: "y".into(),
            },
            ConfigEdit::SetHotkey {
                target: canonical(None),
                hotkey: Some("Shift+1".into()),
            },
            ConfigEdit::SetStopAllHotkey(None),
            ConfigEdit::SetMasterGain(0.5),
            ConfigEdit::SetMinimizeToTray(false),
            ConfigEdit::SetMicEnabled(true),
            ConfigEdit::SetMicSoundGain(0.7),
            ConfigEdit::SetMicInputGain(1.3),
        ] {
            assert_eq!(list_change(&edit), ListChange::Metadata, "{edit:?}");
        }
    }

    // --- Startup -----------------------------------------------------------

    #[test]
    fn startup_applies_the_config_master_gain_and_mic() {
        let dir = TempDir::new("controller-startup");
        let (controller, _) = started(
            &dir,
            "master_gain = 0.8\nminimize_to_tray = false\n\
             [mic]\nenabled = true\nvirtual_device = \"Cable\"\n",
        );
        assert_eq!(*audio(&controller).gains.borrow(), [0.8]);
        assert_eq!(
            audio(&controller).mics,
            [mic_settings(controller.map().mic(), true)]
        );
        assert_eq!(revision_number(&controller), Some(0));
        assert!(!controller.minimize_to_tray());
    }

    #[test]
    fn startup_registers_the_hotkeys_once_installed() {
        let dir = TempDir::new("controller-startup-hotkeys");
        let path = write_config(&dir, EDITABLE);
        let mut controller = TestController::start(Some(path), FakeAudio::new(), granted).unwrap();
        assert_eq!(controller.hotkey_count(), 0);
        controller.install_hotkeys(with_backend(FakeBackend {
            taken: HashSet::from([ctrl_shift(Code::Digit2)]),
            ..FakeBackend::default()
        }));
        assert_eq!(controller.hotkey_count(), 2);
        assert_eq!(
            controller.refused,
            HashSet::from([ctrl_shift(Code::Digit2).id()])
        );
    }

    #[test]
    fn startup_without_a_config_file_uses_the_template_and_saves_nothing() {
        let mut controller = TestController::start(None, FakeAudio::new(), granted).unwrap();
        assert_eq!(labels(&controller), template_labels());
        assert_eq!(controller.config_path(), None);
        assert_eq!(
            controller.sound_list().rows().len(),
            template_labels().len()
        );
        assert!(controller.minimize_to_tray());
        assert_eq!(
            controller.revision().map(|revision| &revision.raw),
            Some(&config::parse(DEFAULT_CONFIG).unwrap())
        );
        let err = controller.toggle_mic().unwrap_err();
        assert_eq!(refusal(&err), Some(Refusal::NoConfigFile));
        let err = controller.reload().unwrap_err();
        assert_eq!(refusal(&err), Some(Refusal::NoConfigFile));
        // Only the startup's mic off was sent.
        assert_eq!(audio(&controller).mics, [None]);
    }

    #[test]
    fn a_broken_file_at_start_sends_the_default_master_gain() {
        let dir = TempDir::new("controller-broken-start-gain");
        let (controller, _) = started(&dir, "master_gain = 0.8\n[[sound]\n");
        assert!(matches!(controller.config_state(), ConfigState::Broken(_)));
        assert_eq!(controller.map().master_gain(), 0.5);
        assert_eq!(*audio(&controller).gains.borrow(), [0.5]);
    }

    #[test]
    fn a_start_without_a_config_path_sends_the_default_master_gain() {
        let controller = TestController::start(None, FakeAudio::new(), granted).unwrap();
        assert_eq!(controller.map().master_gain(), 0.5);
        assert_eq!(*audio(&controller).gains.borrow(), [0.5]);
    }

    #[test]
    fn a_failed_reload_keeps_the_committed_master_gain_and_sends_none() {
        let dir = TempDir::new("controller-reload-keeps-gain");
        let (mut controller, path) = started(&dir, "master_gain = 0.8\n");
        assert_eq!(*audio(&controller).gains.borrow(), [0.8]);

        fs::write(&path, "master_gain = [\n").unwrap();
        assert!(controller.reload().is_err());
        assert_eq!(controller.map().master_gain(), 0.8);
        assert_eq!(*audio(&controller).gains.borrow(), [0.8]);
        assert_eq!(controller.gain.pending(), None);
    }

    #[test]
    fn a_broken_file_at_start_gives_the_fallback_board_and_refuses_edits() {
        let dir = TempDir::new("controller-broken-start");
        for (text, tag) in [
            ("master_gain = [\n", "malformed"),
            (
                "master_gain = \"loud\"\n[mic]\nenabled = false\n",
                "wrong type",
            ),
        ] {
            let (mut controller, path) = started(&dir, text);
            assert_eq!(labels(&controller), template_labels(), "{tag}");
            assert_eq!(
                *audio(&controller).gains.borrow(),
                [DEFAULT_MASTER_GAIN],
                "{tag}"
            );
            assert!(controller.minimize_to_tray(), "{tag}");
            assert_eq!(controller.revision(), None, "{tag}");
            assert_eq!(controller.config_path(), Some(path.as_path()), "{tag}");
            match controller.config_state() {
                ConfigState::Broken(error) => {
                    assert!(error.to_string().contains("config.toml"), "{tag}: {error}");
                    assert_eq!(error.path, path, "{tag}");
                }
                state => panic!("{tag}: {state:?}"),
            }
            // The mic toggle saves nothing and applies nothing.
            let err = controller.toggle_mic().unwrap_err();
            assert_eq!(refusal(&err), Some(Refusal::Broken), "{tag}");
            assert!(!controller.map().mic().enabled, "{tag}");
            assert_eq!(audio(&controller).mics.len(), 1, "{tag}");
            let err = controller.edit(ConfigEdit::SetMasterGain(0.5)).unwrap_err();
            assert_eq!(refusal(&err), Some(Refusal::Broken), "{tag}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text, "{tag}");
        }
    }

    // --- Edits -------------------------------------------------------------

    #[test]
    fn toggle_mic_persists_and_applies() {
        let dir = TempDir::new("controller-toggle");
        let (mut controller, path) = started(&dir, MIC_CONFIG);
        assert_eq!(audio(&controller).mics, [None]);

        assert!(controller.toggle_mic().unwrap());
        assert!(controller.map().mic().enabled);
        assert_eq!(
            audio(&controller).mics[1],
            mic_settings(controller.map().mic(), true)
        );
        assert_eq!(
            audio(&controller).mics[1].as_ref().unwrap().device_match,
            "Cable"
        );
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("enabled = true # keep me"), "{text}");
        assert!(text.contains("# my comment"), "{text}");
        assert!(config::load(&path).unwrap().mic.enabled);
        assert_eq!(revision_number(&controller), Some(1));

        assert!(!controller.toggle_mic().unwrap());
        assert_eq!(audio(&controller).mics.last(), Some(&None));
        assert!(!config::load(&path).unwrap().mic.enabled);
        assert_eq!(revision_number(&controller), Some(2));
        // Only the mic changed: no gain or play was sent after startup.
        assert_eq!(*audio(&controller).gains.borrow(), [0.5]);
        assert!(audio(&controller).plays.borrow().is_empty());
    }

    #[test]
    fn toggle_mic_takes_the_mic_table_from_the_committed_file() {
        let dir = TempDir::new("controller-toggle-committed");
        let (mut controller, path) = started(&dir, MIC_CONFIG);
        // The file's device changed by hand since it was loaded.
        fs::write(&path, MIC_CONFIG.replace("\"Cable\"", "\"Other cable\"")).unwrap();
        assert!(controller.toggle_mic().unwrap());
        assert_eq!(controller.map().mic().virtual_device, "Other cable");
        assert_eq!(
            audio(&controller).mics[1].as_ref().unwrap().device_match,
            "Other cable"
        );
    }

    #[test]
    fn toggle_mic_decides_the_capture_from_the_permission() {
        let dir = TempDir::new("controller-toggle-capture");
        let path = write_config(&dir, MIC_CONFIG);
        let mut controller = TestController::start(Some(path), FakeAudio::new(), denied).unwrap();
        controller.toggle_mic().unwrap();
        assert!(!audio(&controller).mics[1].as_ref().unwrap().capture);
    }

    #[test]
    fn a_mic_toggle_that_fails_to_save_applies_nothing() {
        let dir = TempDir::new("controller-toggle-fails");
        let (mut controller, path) = started(&dir, MIC_CONFIG);
        // The file broke after startup.
        fs::write(&path, "master_gain = \"loud\"\n").unwrap();
        assert!(controller.toggle_mic().is_err());
        assert!(!controller.map().mic().enabled);
        assert_eq!(audio(&controller).mics, [None]);
        assert_eq!(revision_number(&controller), Some(0));
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "master_gain = \"loud\"\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_write_leaves_the_runtime_unchanged() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new("controller-write-fails");
        let (mut controller, path) = started(&dir, EDITABLE);
        let ids = ids_by_label(&controller);
        let live_before = live(&controller.hotkeys);
        // A first edit creates the lock file; then no temp file can be made.
        controller
            .edit(ConfigEdit::SetMinimizeToTray(true))
            .unwrap();
        let text = fs::read_to_string(&path).unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
        let results = [
            controller.edit(ConfigEdit::SetMasterGain(0.25)),
            controller.toggle_mic().map(|_| ()),
            controller.edit(ConfigEdit::SetStopAllHotkey(None)),
        ];
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        for result in results {
            let err = result.unwrap_err();
            assert!(
                format!("{err:#}").contains("failed to write config"),
                "{err:#}"
            );
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert_eq!(*audio(&controller).gains.borrow(), [DEFAULT_MASTER_GAIN]);
        assert_eq!(audio(&controller).mics, [None]);
        assert_eq!(controller.map().master_gain(), DEFAULT_MASTER_GAIN);
        assert!(!controller.map().mic().enabled);
        assert_eq!(ids_by_label(&controller), ids);
        assert_eq!(live(&controller.hotkeys), live_before);
        assert_eq!(revision_number(&controller), Some(1));
    }

    #[test]
    fn a_changed_target_is_refused_and_changes_nothing() {
        let dir = TempDir::new("controller-target-changed");
        let (mut controller, path) = started(&dir, EDITABLE);
        let stale = RawSound {
            name: "Theirs".into(),
            ..mine()
        };
        let err = controller
            .edit(ConfigEdit::SetName {
                target: EntryTarget::Entry {
                    index: 1,
                    expected: stale,
                },
                name: "Ours".into(),
            })
            .unwrap_err();
        assert!(
            matches!(
                &err,
                EditFailure::Edit {
                    error: EditError::TargetChanged,
                    ..
                }
            ),
            "{err:?}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), EDITABLE);
        assert!(labels(&controller).contains(&"Mine".to_string()));
        assert_eq!(revision_number(&controller), Some(0));
    }

    #[test]
    fn a_name_edit_keeps_the_ids_and_decodes_nothing() {
        let dir = TempDir::new("controller-rename");
        let (mut controller, path) = started(&dir, EDITABLE);
        let ids = ids_by_label(&controller);
        let decodes = controller.board().decodes();
        let registered = registrations(&controller.hotkeys);

        controller
            .edit(ConfigEdit::SetName {
                target: EntryTarget::Entry {
                    index: 1,
                    expected: mine(),
                },
                name: "Ours".into(),
            })
            .unwrap();
        assert_eq!(controller.board().decodes(), decodes);
        let after = ids_by_label(&controller);
        assert_eq!(after["Ours"], ids["Mine"]);
        assert_eq!(after["Rimshot"], ids["Rimshot"]);
        assert!(fs::read_to_string(&path).unwrap().contains("\"Ours\""));
        // Nothing else was applied: no hotkey, gain or mic.
        assert_eq!(registrations(&controller.hotkeys), registered);
        assert_eq!(*audio(&controller).gains.borrow(), [DEFAULT_MASTER_GAIN]);
        assert_eq!(audio(&controller).mics, [None]);
        assert_eq!(revision_number(&controller), Some(1));
    }

    #[test]
    fn an_edit_after_a_hand_edit_applies_the_file_in_full_under_fresh_ids() {
        let dir = TempDir::new("controller-hand-edit");
        let (mut controller, path) = started(&dir, EDITABLE);
        let ids = ids_by_label(&controller);

        // An entry inserted by hand above "Mine", without a reload: "Mine"
        // is now entry 2, and entry 1 is a new sound.
        let text = EDITABLE.replace(
            "[[sound]]\nname = \"Mine\"",
            "[[sound]]\nname = \"Hand\"\npath = \"builtin:demo\"\n[[sound]]\nname = \"Mine\"",
        );
        fs::write(&path, text).unwrap();
        controller.edit(ConfigEdit::SetMasterGain(0.75)).unwrap();

        let after = ids_by_label(&controller);
        assert!(after.contains_key("Hand"));
        // No old id carries over to a row of the changed file.
        for (label, id) in &after {
            assert!(!ids.values().any(|old| old == id), "{label} kept an old id");
        }
        assert_eq!(*audio(&controller).gains.borrow(), [0.5, 0.75]);
        assert_eq!(revision_number(&controller), Some(1));

        // The next edit on the unchanged file is a diff again: ids stay.
        controller.edit(ConfigEdit::SetMasterGain(0.25)).unwrap();
        assert_eq!(ids_by_label(&controller), after);
    }

    #[test]
    fn removing_an_entry_unregisters_its_hotkey_and_keeps_the_other_ids() {
        let dir = TempDir::new("controller-remove");
        let text = format!(
            "{EDITABLE}[[sound]]\nname = \"Later\"\npath = \"builtin:demo\"\nhotkey = \"Ctrl+Shift+4\"\n"
        );
        let (mut controller, _) = started(&dir, &text);
        let ids = ids_by_label(&controller);
        let decodes = controller.board().decodes();

        controller
            .edit(ConfigEdit::RemoveSound {
                target: EntryTarget::Entry {
                    index: 1,
                    expected: mine(),
                },
            })
            .unwrap();
        let after = ids_by_label(&controller);
        assert!(!after.contains_key("Mine"));
        assert!(!after.values().any(|id| *id == ids["Mine"]));
        // The entry after it moved up a place and kept its id.
        assert_eq!(after["Later"], ids["Later"]);
        assert_eq!(after["Rimshot"], ids["Rimshot"]);
        assert!(!live(&controller.hotkeys).contains(&ctrl_shift(Code::Digit2)));
        assert!(live(&controller.hotkeys).contains(&ctrl_shift(Code::Digit4)));
        assert_eq!(controller.board().decodes(), decodes);
    }

    #[test]
    fn an_added_sound_gets_a_new_id_and_reuses_decoded_sources() {
        let dir = TempDir::new("controller-add");
        let (mut controller, _) = started(&dir, EDITABLE);
        let ids = ids_by_label(&controller);
        let decodes = controller.board().decodes();

        controller
            .edit(ConfigEdit::AddSound {
                name: "Again".into(),
                path: "builtin:demo".into(),
            })
            .unwrap();
        let after = ids_by_label(&controller);
        for (label, id) in &ids {
            assert_eq!(after[label], *id, "{label} changed its id");
        }
        assert!(!ids.values().any(|id| *id == after["Again"]));
        // The demo is decoded already, for "Mine".
        assert_eq!(controller.board().decodes(), decodes);
    }

    #[test]
    fn a_hotkey_on_a_built_in_without_an_entry_keeps_its_row_id() {
        let dir = TempDir::new("controller-builtin-hotkey");
        let (mut controller, path) = started(&dir, EDITABLE);
        let bell = builtin("bell").unwrap();
        let id = ids_by_label(&controller)[bell.label];

        controller
            .edit(ConfigEdit::SetHotkey {
                target: EntryTarget::Canonical {
                    builtin: bell,
                    expected: None,
                },
                hotkey: Some("Ctrl+Shift+5".into()),
            })
            .unwrap();
        assert_eq!(ids_by_label(&controller)[bell.label], id);
        assert!(live(&controller.hotkeys).contains(&ctrl_shift(Code::Digit5)));
        assert!(fs::read_to_string(&path).unwrap().contains("builtin:bell"));
    }

    #[test]
    fn a_nan_gain_still_counts_as_the_committed_file() {
        let dir = TempDir::new("controller-nan-gain");
        let text = EDITABLE.replace(
            "path = \"builtin:demo\"",
            "path = \"builtin:demo\"\ngain = nan",
        );
        let (mut controller, _) = started(&dir, &text);
        let ids = ids_by_label(&controller);
        controller.edit(ConfigEdit::SetMasterGain(0.5)).unwrap();
        // A diff, not a full apply: every id stays.
        assert_eq!(ids_by_label(&controller), ids);

        // The entry with the NaN gain still matches its expected value.
        controller
            .edit(ConfigEdit::SetName {
                target: EntryTarget::Entry {
                    index: 1,
                    expected: RawSound {
                        gain: f32::NAN,
                        ..mine()
                    },
                },
                name: "Ours".into(),
            })
            .unwrap();
        assert_eq!(ids_by_label(&controller)["Ours"], ids["Mine"]);
    }

    #[test]
    fn a_hotkey_edit_registers_only_the_changed_hotkey() {
        let dir = TempDir::new("controller-hotkey-edit");
        let (mut controller, _) = started(&dir, EDITABLE);
        let mine_id = ids_by_label(&controller)["Mine"];
        controller
            .edit(ConfigEdit::SetHotkey {
                target: EntryTarget::Entry {
                    index: 1,
                    expected: mine(),
                },
                hotkey: Some("Ctrl+Shift+3".into()),
            })
            .unwrap();
        let (one, two, three, zero) = (
            ctrl_shift(Code::Digit1),
            ctrl_shift(Code::Digit2),
            ctrl_shift(Code::Digit3),
            ctrl_shift(Code::Digit0),
        );
        assert_eq!(live(&controller.hotkeys), HashSet::from([one, three, zero]));
        // The startup's three, then only the new one.
        let registered = registrations(&controller.hotkeys);
        assert_eq!(registered.len(), 4);
        assert_eq!(registered[3], three);
        assert!(!live(&controller.hotkeys).contains(&two));
        assert_eq!(
            controller.map().for_hotkey(three.id()),
            Some(actions::Action::Play(mine_id))
        );
    }

    #[test]
    fn a_refused_hotkey_is_tried_again_only_once_the_config_drops_it() {
        let dir = TempDir::new("controller-refused");
        let path = write_config(&dir, EDITABLE);
        let mut controller = TestController::start(Some(path), FakeAudio::new(), granted).unwrap();
        let two = ctrl_shift(Code::Digit2);
        controller.install_hotkeys(with_backend(FakeBackend {
            taken: HashSet::from([two]),
            ..FakeBackend::default()
        }));
        assert_eq!(controller.refused, HashSet::from([two.id()]));
        // An unrelated edit keeps the refusal without trying again.
        controller.edit(ConfigEdit::SetMasterGain(0.5)).unwrap();
        assert_eq!(controller.refused, HashSet::from([two.id()]));
        // Dropping the hotkey forgets the refusal.
        let target = || EntryTarget::Entry {
            index: 1,
            expected: mine(),
        };
        controller
            .edit(ConfigEdit::SetHotkey {
                target: target(),
                hotkey: None,
            })
            .unwrap();
        assert!(controller.refused.is_empty());
    }

    #[test]
    fn a_rejected_master_gain_is_retried_and_superseded() {
        let dir = TempDir::new("controller-gain-retry");
        let (mut controller, _) = started(&dir, EDITABLE);
        assert!(!controller.retry_gains());
        audio(&controller).accept_gain.set(false);

        controller.edit(ConfigEdit::SetMasterGain(0.75)).unwrap();
        assert_eq!(controller.gain.pending(), Some(0.75));
        assert!(controller.retry_gains());
        assert_eq!(*audio(&controller).gains.borrow(), [0.5, 0.75, 0.75]);

        // A newer revision replaces the pending value.
        controller.edit(ConfigEdit::SetMasterGain(0.25)).unwrap();
        assert_eq!(controller.gain.pending(), Some(0.25));
        // An edit that keeps the gain leaves the pending value alone.
        controller
            .edit(ConfigEdit::SetMinimizeToTray(false))
            .unwrap();
        assert_eq!(controller.gain.pending(), Some(0.25));

        audio(&controller).accept_gain.set(true);
        assert!(!controller.retry_gains());
        assert_eq!(controller.gain.pending(), None);
        assert_eq!(audio(&controller).gains.borrow().last(), Some(&0.25));
        // Nothing left to send.
        let sent = audio(&controller).gains.borrow().len();
        assert!(!controller.retry_gains());
        assert_eq!(audio(&controller).gains.borrow().len(), sent);
    }

    /// [`MIC_CONFIG`] with the mic on.
    fn mic_on_config() -> String {
        MIC_CONFIG.replace("enabled = false", "enabled = true")
    }

    #[test]
    fn a_mic_sound_gain_edit_changes_only_the_sound_gain_of_the_mic_settings() {
        let dir = TempDir::new("controller-mic-sound-gain");
        let (mut controller, _) = started(&dir, &mic_on_config());
        let before = audio(&controller).mics.last().cloned().flatten().unwrap();

        controller.edit(ConfigEdit::SetMicSoundGain(0.7)).unwrap();
        let mics = &audio(&controller).mics;
        assert_eq!(mics.len(), 2);
        let after = mics[1].clone().unwrap();
        assert_eq!(
            after,
            MicSettings {
                sound_gain: 0.7,
                ..before
            }
        );
        // The master gain was not sent again.
        assert_eq!(*audio(&controller).gains.borrow(), [0.5]);
    }

    #[test]
    fn a_mic_input_gain_edit_changes_only_the_mic_gain_of_the_mic_settings() {
        let dir = TempDir::new("controller-mic-input-gain");
        let (mut controller, _) = started(&dir, &mic_on_config());
        let before = audio(&controller).mics.last().cloned().flatten().unwrap();

        controller.edit(ConfigEdit::SetMicInputGain(1.3)).unwrap();
        let mics = &audio(&controller).mics;
        assert_eq!(mics.len(), 2);
        let after = mics[1].clone().unwrap();
        assert_eq!(
            after,
            MicSettings {
                mic_gain: 1.3,
                ..before
            }
        );
        assert_eq!(*audio(&controller).gains.borrow(), [0.5]);
    }

    #[test]
    fn a_refused_mic_gains_change_is_retried_until_accepted() {
        let dir = TempDir::new("controller-mic-gain-retry");
        let (mut controller, _) = started(&dir, &mic_on_config());
        assert!(!controller.retry_gains());
        assert_eq!(audio(&controller).mics.len(), 1);

        controller.audio_mut().unwrap().mic_gains_pending.set(true);
        controller.edit(ConfigEdit::SetMicSoundGain(0.7)).unwrap();
        assert_eq!(audio(&controller).mics.len(), 2);
        let wanted = audio(&controller).mics[1].clone();
        assert_eq!(wanted.as_ref().unwrap().sound_gain, 0.7);

        // Every retry sends the same settings again while they are refused.
        assert!(controller.retry_gains());
        assert!(controller.retry_gains());
        assert_eq!(audio(&controller).mics.len(), 4);
        assert!(audio(&controller).mics[2..].iter().all(|m| *m == wanted));

        // Accepted: nothing is pending, and nothing more is sent.
        controller.audio_mut().unwrap().mic_gains_pending.set(false);
        assert!(!controller.retry_gains());
        assert_eq!(audio(&controller).mics.len(), 5);
        assert_eq!(audio(&controller).mics[4], wanted);
        assert!(!controller.retry_gains());
        assert_eq!(audio(&controller).mics.len(), 5);
        // The master gain was never resent.
        assert_eq!(*audio(&controller).gains.borrow(), [0.5]);
    }

    #[test]
    fn settle_writes_drops_a_pending_mic_gains_retry() {
        let dir = TempDir::new("controller-mic-gain-settle");
        let (mut controller, _) = started(&dir, &mic_on_config());
        controller.audio_mut().unwrap().mic_gains_pending.set(true);
        controller.edit(ConfigEdit::SetMicInputGain(1.3)).unwrap();
        controller.begin_shutdown();
        controller.settle_writes();
        let sent = audio(&controller).mics.len();
        assert!(!controller.retry_gains());
        assert_eq!(audio(&controller).mics.len(), sent);
    }

    #[test]
    fn a_mic_gain_edit_while_the_mic_is_off_carries_over_to_the_next_mic_on() {
        let dir = TempDir::new("controller-mic-gain-off");
        let (mut controller, _) = started(&dir, MIC_CONFIG);
        assert_eq!(audio(&controller).mics, [None]);

        controller.edit(ConfigEdit::SetMicSoundGain(0.7)).unwrap();
        assert_eq!(audio(&controller).mics, [None, None]);
        controller.edit(ConfigEdit::SetMicInputGain(1.3)).unwrap();
        assert_eq!(audio(&controller).mics, [None, None, None]);

        controller.edit(ConfigEdit::SetMicEnabled(true)).unwrap();
        let on = audio(&controller).mics[3].clone().unwrap();
        assert_eq!(on.sound_gain, 0.7);
        assert_eq!(on.mic_gain, 1.3);
    }

    #[test]
    fn a_master_gain_edit_sends_only_the_master_gain() {
        let dir = TempDir::new("controller-master-only");
        let (mut controller, _) = started(&dir, &mic_on_config());
        controller.edit(ConfigEdit::SetMasterGain(0.8)).unwrap();
        assert_eq!(*audio(&controller).gains.borrow(), [0.5, 0.8]);
        assert_eq!(audio(&controller).mics.len(), 1);
        assert!(audio(&controller).plays.borrow().is_empty());
    }

    #[test]
    fn edits_and_reloads_are_refused_during_shutdown() {
        let dir = TempDir::new("controller-shutdown");
        let (mut controller, path) = started(&dir, EDITABLE);
        audio(&controller).accept_gain.set(false);
        controller.edit(ConfigEdit::SetMasterGain(0.75)).unwrap();
        let text = fs::read_to_string(&path).unwrap();

        controller.begin_shutdown();
        // Each step does only its own part.
        assert_eq!(controller.gain.pending(), Some(0.75));
        controller.settle_writes();
        assert_eq!(controller.gain.pending(), None);
        assert!(!live(&controller.hotkeys).is_empty());
        controller.unregister_hotkeys();
        assert!(live(&controller.hotkeys).is_empty());
        for err in [
            controller
                .edit(ConfigEdit::SetMasterGain(0.25))
                .unwrap_err(),
            controller.toggle_mic().unwrap_err(),
            controller.reload().map(|_| ()).unwrap_err(),
        ] {
            assert_eq!(refusal(&err), Some(Refusal::ShuttingDown));
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert!(!controller.retry_gains());

        let audio = controller.take_audio().unwrap();
        assert_eq!(*audio.gains.borrow(), [0.5, 0.75]);
        assert!(controller.take_audio().is_none());
        // Without the audio nothing plays.
        controller.play(SoundId(0));
    }

    // --- Suspension -------------------------------------------------------

    /// The three hotkeys of [`EDITABLE`]: Stop all, Rim and Mine.
    fn editable_hotkeys() -> HashSet<HotKey> {
        HashSet::from([
            ctrl_shift(Code::Digit0),
            ctrl_shift(Code::Digit1),
            ctrl_shift(Code::Digit2),
        ])
    }

    #[test]
    fn the_generation_filter_drops_presses_while_suspended_and_from_before() {
        assert!(hotkey_is_current(0, 0, false));
        assert!(hotkey_is_current(3, 3, false));
        assert!(
            !hotkey_is_current(2, 3, false),
            "stamped before the suspension"
        );
        assert!(!hotkey_is_current(3, 3, true), "suspended");
        assert!(!hotkey_is_current(2, 3, true));
    }

    #[test]
    fn suspending_unregisters_everything_and_drops_earlier_presses() {
        let dir = TempDir::new("controller-suspend");
        let (mut controller, _) = started(&dir, EDITABLE);
        let shared = controller.hotkey_generation();
        let before = shared.current();
        assert!(controller.accepts_hotkey(before));

        let generation = controller.suspend();
        assert_eq!(generation, before + 1);
        assert_eq!(shared.current(), generation, "the handler sees it");
        assert!(live(&controller.hotkeys).is_empty());
        assert!(!controller.accepts_hotkey(before));
        assert!(
            !controller.accepts_hotkey(generation),
            "nothing while suspended"
        );

        controller.resume();
        assert_eq!(live(&controller.hotkeys), editable_hotkeys());
        assert!(
            !controller.accepts_hotkey(before),
            "a press from before stays stale"
        );
        assert!(controller.accepts_hotkey(generation));
    }

    #[test]
    fn an_edit_while_suspended_registers_on_resume() {
        let dir = TempDir::new("controller-suspended-edit");
        let (mut controller, _) = started(&dir, EDITABLE);
        let _ = controller.suspend();
        controller
            .edit(ConfigEdit::SetHotkey {
                target: EntryTarget::Entry {
                    index: 1,
                    expected: mine(),
                },
                hotkey: Some("Ctrl+Shift+3".into()),
            })
            .unwrap();
        controller
            .edit(ConfigEdit::SetStopAllHotkey(Some("Ctrl+Shift+9".into())))
            .unwrap();
        assert!(live(&controller.hotkeys).is_empty(), "deferred");

        controller.resume();
        let (one, three, nine) = (
            ctrl_shift(Code::Digit1),
            ctrl_shift(Code::Digit3),
            ctrl_shift(Code::Digit9),
        );
        assert_eq!(live(&controller.hotkeys), HashSet::from([one, three, nine]));
        controller.resume();
        assert_eq!(
            registrations(&controller.hotkeys).len(),
            6,
            "a second resume registers nothing"
        );
    }

    #[test]
    fn a_reload_while_suspended_registers_on_resume() {
        let dir = TempDir::new("controller-suspended-reload");
        let (mut controller, path) = started(&dir, EDITABLE);
        let _ = controller.suspend();
        fs::write(&path, EDITABLE.replace("Ctrl+Shift+2", "Ctrl+Shift+5")).unwrap();
        let _ = controller.reload().unwrap();
        assert!(live(&controller.hotkeys).is_empty(), "deferred");
        controller.resume();
        assert_eq!(
            live(&controller.hotkeys),
            HashSet::from([
                ctrl_shift(Code::Digit0),
                ctrl_shift(Code::Digit1),
                ctrl_shift(Code::Digit5),
            ])
        );
    }

    #[test]
    fn refusals_are_published_and_survive_a_suspension() {
        let dir = TempDir::new("controller-refused-suspend");
        let path = write_config(&dir, EDITABLE);
        let mut controller = TestController::start(Some(path), FakeAudio::new(), granted).unwrap();
        let two = ctrl_shift(Code::Digit2);
        controller.install_hotkeys(with_backend(FakeBackend {
            taken: HashSet::from([two]),
            ..FakeBackend::default()
        }));
        assert_eq!(controller.refused(), &HashSet::from([two.id()]));
        let _ = controller.suspend();
        controller.resume();
        assert_eq!(controller.refused(), &HashSet::from([two.id()]));
        assert_eq!(
            live(&controller.hotkeys),
            HashSet::from([ctrl_shift(Code::Digit0), ctrl_shift(Code::Digit1)])
        );
    }

    #[test]
    fn resume_does_nothing_without_a_suspension_or_once_shutting_down() {
        let dir = TempDir::new("controller-resume-shutdown");
        let (mut controller, _) = started(&dir, EDITABLE);
        controller.resume();
        assert_eq!(registrations(&controller.hotkeys).len(), 3);

        let _ = controller.suspend();
        controller.begin_shutdown();
        controller.unregister_hotkeys();
        controller.resume();
        assert!(live(&controller.hotkeys).is_empty());
        assert_eq!(registrations(&controller.hotkeys).len(), 3);
    }

    // --- Reloads -----------------------------------------------------------

    #[test]
    fn a_failed_reload_keeps_the_board_and_breaks_the_state_until_a_good_one() {
        let dir = TempDir::new("controller-reload-broken");
        let (mut controller, path) = started(&dir, EDITABLE);
        let ids = ids_by_label(&controller);

        fs::write(&path, "master_gain = [\n").unwrap();
        let err = controller.reload().unwrap_err();
        assert!(format!("{err:#}").contains("config"), "{err:#}");
        assert_eq!(ids_by_label(&controller), ids);
        assert!(matches!(controller.config_state(), ConfigState::Broken(_)));
        assert_eq!(*audio(&controller).gains.borrow(), [DEFAULT_MASTER_GAIN]);
        assert_eq!(audio(&controller).mics, [None]);
        // Editing waits for the fix.
        let err = controller.toggle_mic().unwrap_err();
        assert_eq!(refusal(&err), Some(Refusal::Broken));

        // A missing file is a failed reload too.
        fs::remove_file(&path).unwrap();
        assert!(controller.reload().is_err());
        assert_eq!(ids_by_label(&controller), ids);

        // The fixed file restores editing, under fresh ids.
        fs::write(&path, EDITABLE.replace("Mine", "Fixed")).unwrap();
        let _ = controller.reload().unwrap();
        assert_eq!(revision_number(&controller), Some(1));
        let after = ids_by_label(&controller);
        assert!(after.contains_key("Fixed"));
        assert!(after.values().all(|id| !ids.values().any(|old| old == id)));
        assert!(controller.toggle_mic().unwrap());
        assert_eq!(revision_number(&controller), Some(2));
    }

    #[test]
    fn a_reload_after_a_broken_start_installs_the_fixed_file() {
        let dir = TempDir::new("controller-broken-fixed");
        let (mut controller, path) = started(&dir, "master_gain = [\n");
        fs::write(
            &path,
            "master_gain = 0.8\n[[sound]]\nname = \"fixed\"\npath = \"builtin:demo\"\n",
        )
        .unwrap();
        let _ = controller.reload().unwrap();
        let labels = labels(&controller);
        assert_eq!(labels.len(), 13);
        assert_eq!(labels.last().map(String::as_str), Some("fixed"));
        assert_eq!(
            *audio(&controller).gains.borrow(),
            [DEFAULT_MASTER_GAIN, 0.8]
        );
        assert!(matches!(controller.config_state(), ConfigState::Ok(_)));
        controller.edit(ConfigEdit::SetMasterGain(0.75)).unwrap();
    }

    #[test]
    fn a_reload_applies_the_mic_table_with_the_capture_permission() {
        let dir = TempDir::new("controller-reload-mic");
        let path = write_config(&dir, "master_gain = 1.0\n");
        let mut controller =
            TestController::start(Some(path.clone()), FakeAudio::new(), denied).unwrap();

        fs::write(
            &path,
            "[mic]\nenabled = true\nvirtual_device = \"Cable\"\nmic_gain = 0.25\n",
        )
        .unwrap();
        let _ = controller.reload().unwrap();
        assert!(controller.map().mic().enabled);
        let mics = &audio(&controller).mics;
        assert_eq!(mics.len(), 2);
        let sent = mics[1].as_ref().unwrap();
        assert_eq!(sent.device_match, "Cable");
        assert_eq!(sent.mic_gain, 0.25);
        assert!(!sent.capture);

        // Turning it off again in the file turns the mic path off.
        fs::write(&path, "[mic]\nenabled = false\n").unwrap();
        let _ = controller.reload().unwrap();
        assert_eq!(audio(&controller).mics.last(), Some(&None));
    }

    #[test]
    fn a_reload_with_a_changed_mic_table_keeps_hotkeys_and_sounds_under_fresh_ids() {
        let dir = TempDir::new("controller-reload-mic-only");
        let mic = |gain| format!("{EDITABLE}[mic]\nenabled = true\nmic_gain = {gain}\n");
        let (mut controller, path) = started(&dir, &mic("1.0"));
        let before = controller.map().clone();

        fs::write(&path, mic("0.5")).unwrap();
        let _ = controller.reload().unwrap();
        let after = controller.map();
        assert_eq!(after.hotkeys(), before.hotkeys());
        let same = |items: &[actions::SoundItem]| -> Vec<(String, Option<HotKey>)> {
            items
                .iter()
                .map(|item| (item.label.clone(), item.hotkey))
                .collect()
        };
        assert_eq!(same(after.sound_items()), same(before.sound_items()));
        let before_ids: Vec<SoundId> = before.sound_items().iter().map(|i| i.id).collect();
        assert!(
            after
                .sound_items()
                .iter()
                .all(|item| !before_ids.contains(&item.id))
        );
        let mics = &audio(&controller).mics;
        assert_eq!(mics.len(), 2);
        assert_eq!(mics[0].as_ref().unwrap().mic_gain, 1.0);
        assert_eq!(mics[1].as_ref().unwrap().mic_gain, 0.5);
        // The master gain is re-sent unchanged.
        assert_eq!(
            *audio(&controller).gains.borrow(),
            [DEFAULT_MASTER_GAIN, DEFAULT_MASTER_GAIN]
        );
        assert_eq!(live(&controller.hotkeys).len(), 3);
    }

    #[test]
    fn a_rechecked_permission_reapplies_the_mic_path() {
        let dir = TempDir::new("controller-recheck");
        let path = write_config(&dir, "[mic]\nenabled = true\nvirtual_device = \"Cable\"\n");
        let mut controller = TestController::start(Some(path), FakeAudio::new(), granted).unwrap();
        assert!(!controller.recheck_capture());
        assert!(!controller.capture_denied());
        controller.access = denied;
        assert!(controller.recheck_capture());
        assert!(!audio(&controller).mics[1].as_ref().unwrap().capture);
        assert!(controller.capture_denied());
    }

    #[test]
    fn a_rechecked_permission_updates_the_pending_mic_gains() {
        let dir = TempDir::new("controller-recheck-gains");
        let path = write_config(&dir, "[mic]\nenabled = true\nvirtual_device = \"Cable\"\n");
        let mut controller = TestController::start(Some(path), FakeAudio::new(), granted).unwrap();
        controller.audio_mut().unwrap().mic_gains_pending.set(true);
        controller.edit(ConfigEdit::SetMicSoundGain(0.7)).unwrap();
        assert!(controller.retry_gains());

        // The re-apply after a permission change was taken: nothing more
        // to retry.
        controller.audio_mut().unwrap().mic_gains_pending.set(false);
        controller.access = denied;
        assert!(controller.recheck_capture());
        let sent = audio(&controller).mics.len();
        assert!(!controller.retry_gains());
        assert_eq!(audio(&controller).mics.len(), sent);

        // A re-apply the engine refuses is retried.
        controller.audio_mut().unwrap().mic_gains_pending.set(true);
        controller.access = granted;
        assert!(controller.recheck_capture());
        let sent = audio(&controller).mics.len();
        assert!(controller.retry_gains());
        assert_eq!(audio(&controller).mics.len(), sent + 1);
        assert!(audio(&controller).mics[sent].as_ref().unwrap().capture);
    }

    #[test]
    fn a_denied_capture_counts_only_while_the_mic_is_on() {
        let dir = TempDir::new("controller-capture-denied");
        let path = write_config(&dir, MIC_CONFIG);
        let mut controller = TestController::start(Some(path), FakeAudio::new(), denied).unwrap();
        assert!(!controller.map().mic().enabled);
        assert!(!controller.capture_denied(), "the mic is off");
        controller.toggle_mic().unwrap();
        assert!(controller.capture_denied());
        controller.toggle_mic().unwrap();
        assert!(!controller.capture_denied());
    }

    #[test]
    fn play_reaches_the_audio() {
        let dir = TempDir::new("controller-play");
        let (controller, _) = started(&dir, EDITABLE);
        let id = ids_by_label(&controller)["Rimshot"];
        controller.play(id);
        assert_eq!(audio(&controller).plays.borrow().len(), 1);
    }

    // --- English messages ------------------------------------------------

    /// The logs' text of an edit or reload error: the whole chain.
    fn shown(err: &EditFailure) -> String {
        format!("{err:#}")
    }

    /// The broken state's error.
    fn broken_error(controller: &TestController) -> &ConfigLoadError {
        match controller.config_state() {
            ConfigState::Broken(error) => error,
            state => panic!("not broken: {state:?}"),
        }
    }

    #[test]
    fn the_banner_of_a_config_that_cannot_be_read() {
        let dir = TempDir::new("controller-english-read");
        // A directory where the file should be: reading it fails.
        let path = dir.path().join("config.toml");
        fs::create_dir(&path).unwrap();
        let io = fs::read_to_string(&path).unwrap_err();
        let mut controller = None;
        let logs = crate::test_support::capture_logs(|| {
            controller =
                Some(TestController::start(Some(path.clone()), FakeAudio::new(), granted).unwrap());
        });
        let controller = controller.unwrap();
        let expected = format!("failed to read config {}: {io}", path.display());
        let error = broken_error(&controller);
        assert_eq!(
            error,
            &ConfigLoadError {
                path: path.clone(),
                kind: config::ConfigLoadKind::Read(io.to_string()),
            }
        );
        assert_eq!(error.to_string(), expected);
        assert_eq!(error.text().render(Lang::En), expected);
        assert_eq!(
            error.text().render(Lang::Ru),
            format!("не удалось прочитать конфигурацию {}: {io}", path.display())
        );
        let errors: Vec<&String> = logs
            .iter()
            .filter(|line| line.starts_with("ERROR"))
            .collect();
        assert_eq!(
            errors,
            [&format!(
                "ERROR {expected}; using the built-in default config until the file is fixed \
                 and reloaded"
            )]
        );
    }

    #[test]
    fn the_banner_and_the_reload_error_of_a_config_that_does_not_parse() {
        let dir = TempDir::new("controller-english-parse");
        let text = "master_gain = [\n";
        let (mut controller, path) = started(&dir, text);
        let toml = toml::from_str::<RawConfig>(text).unwrap_err();
        let expected = format!(
            "failed to parse config {}: invalid config: {toml}",
            path.display()
        );
        let russian = format!(
            "не удалось разобрать конфигурацию {}: ошибка в конфигурации: {toml}",
            path.display()
        );
        let error = broken_error(&controller).clone();
        assert_eq!(error.path, path);
        assert_eq!(error.kind, config::ConfigLoadKind::Parse(toml.to_string()));
        assert_eq!(error.to_string(), expected);
        assert_eq!(error.text().render(Lang::Ru), russian);
        // A failed reload shows the same chain, and the banner keeps it.
        let err = controller.reload().unwrap_err();
        assert_eq!(err, EditFailure::Load(error.clone()));
        assert_eq!(shown(&err), expected);
        assert_eq!(err.text().render(Lang::En), expected);
        assert_eq!(err.text().render(Lang::Ru), russian);
        assert_eq!(broken_error(&controller), &error);
    }

    #[test]
    fn every_refusal_reads_as_today() {
        assert_eq!(
            Refusal::Broken.to_string(),
            "the config file has an error; fix it and reload the config before editing"
        );
        assert_eq!(
            Refusal::NoConfigFile.to_string(),
            "the config file location is unknown"
        );
        assert_eq!(Refusal::ShuttingDown.to_string(), "the app is quitting");

        // The window shows them as the whole chain, which is the refusal.
        let mut without = TestController::start(None, FakeAudio::new(), granted).unwrap();
        let err = without.edit(ConfigEdit::SetMasterGain(0.25)).unwrap_err();
        assert_eq!(shown(&err), "the config file location is unknown");
        let dir = TempDir::new("controller-english-refusals");
        let (mut broken, _) = started(&dir, "master_gain = [\n");
        let err = broken.edit(ConfigEdit::SetMasterGain(0.25)).unwrap_err();
        assert_eq!(
            shown(&err),
            "the config file has an error; fix it and reload the config before editing"
        );
        let (mut quitting, _) = started(&dir, EDITABLE);
        quitting.begin_shutdown();
        let err = quitting.edit(ConfigEdit::SetMasterGain(0.25)).unwrap_err();
        assert_eq!(shown(&err), "the app is quitting");
        let err = quitting.reload().unwrap_err();
        assert_eq!(shown(&err), "the app is quitting");
        assert_eq!(err, EditFailure::Refused(Refusal::ShuttingDown));
    }

    #[test]
    fn every_refusal_renders_in_both_languages() {
        let cases = [
            (
                Refusal::Broken,
                "the config file has an error; fix it and reload the config before editing",
                "в файле конфигурации ошибка; исправьте её и перезагрузите конфигурацию, \
                 прежде чем что-то менять",
            ),
            (
                Refusal::NoConfigFile,
                "the config file location is unknown",
                "расположение файла конфигурации неизвестно",
            ),
            (
                Refusal::ShuttingDown,
                "the app is quitting",
                "приложение завершает работу",
            ),
        ];
        for (refusal, en, ru) in cases {
            let failure = EditFailure::Refused(refusal);
            assert_eq!(failure.text().render(Lang::En), en);
            assert_eq!(failure.to_string(), en);
            assert_eq!(failure.text().render(Lang::Ru), ru);
        }
    }

    #[test]
    fn every_edit_error_reads_as_today() {
        let dir = TempDir::new("controller-english-edit-errors");
        let (mut controller, path) = started(&dir, EDITABLE);
        let canonical = fs::canonicalize(&path).unwrap();
        let failed =
            |reason: &str| format!("failed to update config {}: {reason}", canonical.display());

        let stale = RawSound {
            name: "Theirs".into(),
            ..mine()
        };
        let err = controller
            .edit(ConfigEdit::SetName {
                target: EntryTarget::Entry {
                    index: 1,
                    expected: stale,
                },
                name: "Ours".into(),
            })
            .unwrap_err();
        assert_eq!(
            shown(&err),
            failed(
                "the sound changed in the config file meanwhile; reload the config and try again"
            )
        );

        let rim = RawSound {
            name: "Rim".into(),
            path: "builtin:rimshot".into(),
            hotkey: Some("Ctrl+Shift+1".into()),
            gain: 1.0,
        };
        let err = controller
            .edit(ConfigEdit::RemoveSound {
                target: EntryTarget::Canonical {
                    builtin: builtin("rimshot").unwrap(),
                    expected: Some((0, rim)),
                },
            })
            .unwrap_err();
        assert_eq!(
            shown(&err),
            failed("a built-in sound's row cannot be renamed or removed")
        );

        let err = controller
            .edit(ConfigEdit::SetMasterGain(f32::NAN))
            .unwrap_err();
        assert_eq!(shown(&err), failed("the gain NaN is not a number"));
        let err = controller
            .edit(ConfigEdit::SetMicSoundGain(f32::INFINITY))
            .unwrap_err();
        assert_eq!(shown(&err), failed("the gain inf is not a number"));
        assert_eq!(
            err.text().render(Lang::Ru),
            format!(
                "не удалось изменить конфигурацию {}: громкость inf не является числом",
                canonical.display()
            )
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), EDITABLE);
    }
}
