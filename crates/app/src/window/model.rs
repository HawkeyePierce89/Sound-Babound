//! The main window's model: the rows and settings it shows, built from the
//! controller's committed state, and the drafts the user is typing.
//!
//! The model is pure. It is built from a [`Snapshot`] of the controller
//! (the [`ConfigState`], the sound list, the board's [`ActionMap`] and the
//! hotkeys the OS refused) and only reads it: opening the window never
//! writes the config file. Every change the user makes comes out as a
//! [`ConfigEdit`] aimed at its [`EntryTarget`], for `Controller::edit`;
//! after the edit (successful or not) the owner refreshes the model from
//! the controller again.
//!
//! Drafts stay local to their row until they are valid:
//!
//! - A name draft is committed on Enter or focus loss
//!   ([`WindowModel::commit_name`]). A blank one stays, marked
//!   [`Problem::BlankName`].
//! - A captured hotkey that does not parse or clashes with Stop all or
//!   another committed binding stays as a hotkey draft, marked with its
//!   [`HotkeyProblem`], and is not saved. A refresh drops a hotkey draft
//!   whose problem went away (the field shows the committed binding again).
//! - Hiding the window and reloading the config drop every draft.
//!
//! While the config is broken, the rows of the board in use are shown, a
//! [`Banner`] names the error and the file, and no edit is produced.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use global_hotkey::hotkey::HotKey;

use crate::actions::{Action, ActionMap, AudioControl};
use crate::config::{
    ConfigLoadError, DEFAULT_MASTER_GAIN, HotkeyOutcome, HotkeyOwner, RawConfig, ResolveError,
    SoundSource,
};
use crate::config_edit::{ConfigEdit, EntryTarget};
use crate::controller::{ConfigState, Controller, HotkeyBackend};
use crate::hotkey_capture::{
    CaptureTarget, HotkeyProblem, draft_problem, hotkey_label, hotkey_label_of, stop_all_problem,
};
use crate::hotkeys::{MAX_GAIN, MIN_GAIN, hotkey_spec, parse_hotkey};
use crate::lang::Lang;
use crate::platform::HotkeyStyle;
use crate::presence::{MicToggle, Presence, mic_toggle};
use crate::sound_list::{SoundId, SoundList, Unplayable};
use crate::text::Text;

/// The file extensions the file picker offers: the formats the engine
/// decodes.
pub const AUDIO_EXTENSIONS: &[&str] = &["wav", "flac", "ogg", "mp3"];

/// The text beside a hotkey that is saved but that the OS refused to
/// register.
pub const REFUSED_TEXT: &str = "Saved, but not available: another app may already use this hotkey.";

/// The right end of a volume slider, as a gain (200%). A committed gain
/// above it (the file may set up to [`MAX_GAIN`]) shows at the right end
/// with its own percentage.
pub const SLIDER_MAX: f32 = 2.0;

/// One of the window's three volume controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VolumeControl {
    /// "Sounds": the top-level `master_gain`, every path's sounds.
    Sounds,
    /// "Sounds in call": `[mic] sound_gain`.
    CallSounds,
    /// "My mic in call": `[mic] mic_gain`.
    CallMic,
}

/// A volume control as the view shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct VolumeView {
    /// The committed gain.
    pub gain: f32,
    /// The slider's position: the gain clamped to 0..=[`SLIDER_MAX`] and
    /// rounded to a whole percent ([`slider_position`]).
    pub position: f32,
    /// The gain as a whole percentage ("350%").
    pub text: String,
    /// The gain lies beyond the slider's right end.
    pub above_range: bool,
}

/// `gain` as a whole percentage, the gain clamped to
/// [`MIN_GAIN`, `MAX_GAIN`] first (NaN gives 0).
pub fn percent(gain: f32) -> u32 {
    if gain.is_nan() {
        return 0;
    }
    // In 0..=400 after the clamp, so the cast is exact.
    (gain.clamp(MIN_GAIN, MAX_GAIN) * 100.0).round() as u32
}

/// `gain` as the readout shows it: "350%".
pub fn percent_text(gain: f32) -> String {
    format!("{}%", percent(gain))
}

/// The slider position of `gain`: clamped to 0..=[`SLIDER_MAX`] and
/// rounded to the whole percent the readout shows (NaN gives 0). On the
/// slider's 0.01 grid, so egui never snaps it by itself, and a press at the
/// handle of a hand-written gain such as 0.105 or 1.335 lands on the
/// handle's own percent rather than on either side of a half percent.
pub fn slider_position(gain: f32) -> f32 {
    if gain.is_nan() {
        0.0
    } else {
        // At most 200, so the f32 is exact before the division.
        percent(gain.clamp(0.0, SLIDER_MAX)) as f32 / 100.0
    }
}

/// What the model is built from: the controller's committed state.
#[derive(Debug, Clone, Copy)]
pub struct Snapshot<'a> {
    pub state: &'a ConfigState,
    pub list: &'a SoundList,
    pub map: &'a ActionMap,
    /// Ids of the committed hotkeys the OS refused.
    pub refused: &'a HashSet<u32>,
}

impl<'a> Snapshot<'a> {
    /// The controller's committed state.
    pub fn of<A: AudioControl, H: HotkeyBackend>(controller: &'a Controller<A, H>) -> Snapshot<'a> {
        Snapshot {
            state: controller.config_state(),
            list: controller.sound_list(),
            map: controller.map(),
            refused: controller.refused(),
        }
    }
}

/// A picked file whose path is not UTF-8, which the config file cannot
/// hold. Its `Display` is the English text; the window renders
/// [`NotUtf8Path::text`] in its language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotUtf8Path(pub std::path::PathBuf);

impl NotUtf8Path {
    /// The error as a UI text.
    pub fn text(&self) -> Text {
        Text::NotUtf8Path {
            path: self.0.display().to_string(),
        }
    }
}

impl std::fmt::Display for NotUtf8Path {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text().render(Lang::En))
    }
}

/// Something wrong with a row or the Stop all field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// The name draft is empty or only whitespace.
    BlankName,
    /// The hotkey (committed or drafted) does not parse or clashes.
    Hotkey(HotkeyProblem),
}

/// The banner of a config file that did not load: its error (rendered in
/// the view's language) and the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Banner<'a> {
    pub error: &'a ConfigLoadError,
    pub path: &'a Path,
}

/// One row as the view shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct RowView {
    pub id: SoundId,
    /// The name draft, if there is one, else the committed name.
    pub name: String,
    /// Whether the name can be edited: not for a built-in's canonical row,
    /// and not while the config is broken.
    pub name_editable: bool,
    /// The hotkey draft's label, if there is one, else the committed
    /// binding's; empty for none.
    pub hotkey_label: String,
    /// Whether [`hotkey_label`](Self::hotkey_label) shows an unsaved draft.
    pub hotkey_draft: bool,
    /// `Err(reason)` when the sound cannot play (the Play button is
    /// disabled with the reason as its tooltip).
    pub playable: Result<(), Unplayable>,
    /// Whether the row has a remove button (not a built-in's canonical row,
    /// and not while the config is broken).
    pub removable: bool,
    /// The committed hotkey is saved, but the OS refused to register it.
    pub refused: bool,
    /// The name draft's problem first, then the hotkey's.
    pub problems: Vec<Problem>,
}

/// The Stop all hotkey field as the view shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopAllView {
    pub hotkey_label: String,
    pub hotkey_draft: bool,
    pub refused: bool,
    pub problem: Option<HotkeyProblem>,
}

/// One row of the committed state.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    id: SoundId,
    name: String,
    canonical: bool,
    source: Result<SoundSource, ResolveError>,
    /// The committed hotkey spec, trimmed; `None` for none, and while the
    /// config is broken.
    hotkey: Option<String>,
    /// The committed binding's label.
    label: String,
    unplayable: Option<Unplayable>,
    refused: bool,
    /// The committed hotkey's problem.
    problem: Option<HotkeyProblem>,
    /// The row's own gain.
    gain: f32,
    /// `None` while the config is broken: nothing can be edited.
    target: Option<EntryTarget>,
}

/// The committed Stop all binding.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct StopAll {
    hotkey: Option<String>,
    label: String,
    refused: bool,
    problem: Option<HotkeyProblem>,
}

/// The window's model; see the module docs. Pure.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowModel {
    style: HotkeyStyle,
    rows: Vec<Row>,
    stop_all: StopAll,
    /// The banner's error and path while the config is broken.
    broken: Option<ConfigLoadError>,
    master_gain: f32,
    /// The resolved `[mic] sound_gain`.
    call_sound_gain: f32,
    /// The resolved `[mic] mic_gain`.
    call_mic_gain: f32,
    minimize_to_tray: bool,
    mic_enabled: bool,
    name_drafts: HashMap<SoundId, String>,
    hotkey_drafts: HashMap<CaptureTarget, String>,
}

impl WindowModel {
    /// The model of `snapshot`, with no drafts. Only reads.
    pub fn new(snapshot: Snapshot<'_>, style: HotkeyStyle) -> WindowModel {
        let mut model = WindowModel {
            style,
            rows: Vec::new(),
            stop_all: StopAll::default(),
            broken: None,
            master_gain: DEFAULT_MASTER_GAIN,
            call_sound_gain: 1.0,
            call_mic_gain: 1.0,
            minimize_to_tray: true,
            mic_enabled: false,
            name_drafts: HashMap::new(),
            hotkey_drafts: HashMap::new(),
        };
        model.read(snapshot);
        model
    }

    /// Reads `snapshot` again after an edit (successful or not) or a status
    /// change, keeping the drafts of rows that are still there. Returns the
    /// ids of the rows that are gone, so the owner can stop an audition and
    /// end a capture aimed at them. A hotkey draft whose problem went away
    /// is dropped.
    pub fn refresh(&mut self, snapshot: Snapshot<'_>) -> Vec<SoundId> {
        let before: Vec<SoundId> = self.rows.iter().map(|row| row.id).collect();
        self.read(snapshot);
        let present: HashSet<SoundId> = self.rows.iter().map(|row| row.id).collect();
        self.name_drafts.retain(|id, _| present.contains(id));
        let drafts = std::mem::take(&mut self.hotkey_drafts);
        self.hotkey_drafts = drafts
            .into_iter()
            .filter(|(target, draft)| self.draft_problem(*target, draft).is_some())
            .collect();
        if !self.editable() {
            self.drop_drafts();
        }
        before
            .into_iter()
            .filter(|id| !present.contains(id))
            .collect()
    }

    /// Reads `snapshot` after a reload (also a failed one): every draft is
    /// dropped, since a successful reload gives every row a fresh id.
    pub fn reload(&mut self, snapshot: Snapshot<'_>) {
        self.drop_drafts();
        self.read(snapshot);
    }

    /// Drops every draft (the window is hidden).
    pub fn drop_drafts(&mut self) {
        self.name_drafts.clear();
        self.hotkey_drafts.clear();
    }

    /// Whether edits are possible: the config file loaded.
    pub fn editable(&self) -> bool {
        self.broken.is_none()
    }

    /// The banner of a config file that did not load.
    pub fn banner(&self) -> Option<Banner<'_>> {
        self.broken.as_ref().map(|error| Banner {
            error,
            path: error.path.as_path(),
        })
    }

    /// The committed gain behind `control`.
    fn committed_gain(&self, control: VolumeControl) -> f32 {
        match control {
            VolumeControl::Sounds => self.master_gain,
            VolumeControl::CallSounds => self.call_sound_gain,
            VolumeControl::CallMic => self.call_mic_gain,
        }
    }

    /// The volume control `control` as the view shows it, from the
    /// committed `master_gain` and the resolved `[mic]` gains.
    pub fn volume(&self, control: VolumeControl) -> VolumeView {
        let gain = self.committed_gain(control);
        VolumeView {
            gain,
            position: slider_position(gain),
            text: percent_text(gain),
            above_range: gain > SLIDER_MAX,
        }
    }

    /// The row's own gain (the entry's `gain`, 1.0 for a built-in without
    /// one), for the audition.
    pub fn sound_gain(&self, id: SoundId) -> Option<f32> {
        self.find(id).map(|row| row.gain)
    }

    pub fn minimize_to_tray(&self) -> bool {
        self.minimize_to_tray
    }

    pub fn mic_enabled(&self) -> bool {
        self.mic_enabled
    }

    /// The rows in display order.
    pub fn rows(&self) -> Vec<RowView> {
        self.rows.iter().map(|row| self.row_view(row)).collect()
    }

    /// Row `id`, if it is listed.
    pub fn row(&self, id: SoundId) -> Option<RowView> {
        self.find(id).map(|row| self.row_view(row))
    }

    /// The resolved source of row `id`, for its audition (`Err(reason)`
    /// when its path does not resolve).
    pub fn source(&self, id: SoundId) -> Option<&Result<SoundSource, ResolveError>> {
        self.find(id).map(|row| &row.source)
    }

    /// The Stop all field.
    pub fn stop_all(&self) -> StopAllView {
        let draft = self.hotkey_drafts.get(&CaptureTarget::StopAll);
        match draft {
            Some(draft) => StopAllView {
                hotkey_label: hotkey_label(draft, self.style),
                hotkey_draft: true,
                refused: false,
                problem: self.draft_problem(CaptureTarget::StopAll, draft),
            },
            None => StopAllView {
                hotkey_label: self.stop_all.label.clone(),
                hotkey_draft: false,
                refused: self.stop_all.refused,
                problem: self.stop_all.problem.clone(),
            },
        }
    }

    /// The name field of row `id` changed to `text` (every keystroke).
    /// Ignored for a row whose name cannot be edited.
    pub fn set_name(&mut self, id: SoundId, text: &str) {
        if self.find(id).is_some_and(|row| self.name_editable(row)) {
            self.name_drafts.insert(id, text.to_owned());
        }
    }

    /// Enter or focus loss on row `id`'s name field: the rename to save,
    /// trimmed. A blank draft stays (marked); an unchanged one is dropped
    /// without an edit, and so is a saved one (a failed save shows the
    /// committed name again, with the error).
    pub fn commit_name(&mut self, id: SoundId) -> Option<ConfigEdit> {
        let draft = self.name_drafts.get(&id)?;
        let name = draft.trim().to_owned();
        if name.is_empty() {
            return None;
        }
        self.name_drafts.remove(&id);
        let row = self.find(id)?;
        if row.name == name {
            return None;
        }
        Some(ConfigEdit::SetName {
            target: row.target.clone()?,
            name,
        })
    }

    /// A capture of `target`'s field ended with `hotkey` (`None` clears
    /// it). Returns the edit to save; nothing for an unchanged binding, for
    /// a gone row, while broken, and for a hotkey that does not parse or
    /// clashes, which stays as the field's marked draft instead.
    pub fn captured(
        &mut self,
        target: CaptureTarget,
        hotkey: Option<String>,
    ) -> Option<ConfigEdit> {
        if !self.editable() {
            return None;
        }
        let committed = match target {
            CaptureTarget::StopAll => self.stop_all.hotkey.clone(),
            CaptureTarget::Sound(id) => self.find(id)?.hotkey.clone(),
        };
        let hotkey = hotkey_spec(hotkey.as_deref()).map(str::to_owned);
        if let Some(spec) = &hotkey
            && self.draft_problem(target, spec).is_some()
        {
            self.hotkey_drafts.insert(target, spec.clone());
            return None;
        }
        self.hotkey_drafts.remove(&target);
        if hotkey == committed {
            return None;
        }
        match target {
            CaptureTarget::StopAll => Some(ConfigEdit::SetStopAllHotkey(hotkey)),
            CaptureTarget::Sound(id) => Some(ConfigEdit::SetHotkey {
                target: self.find(id)?.target.clone()?,
                hotkey,
            }),
        }
    }

    /// The remove button of row `id`.
    pub fn remove(&self, id: SoundId) -> Option<ConfigEdit> {
        let row = self.find(id)?;
        if row.canonical {
            return None;
        }
        Some(ConfigEdit::RemoveSound {
            target: row.target.clone()?,
        })
    }

    /// "Add sound…" picked the file at `path`: an entry stored as given,
    /// named after the file stem, with no hotkey. A path that is not UTF-8
    /// (which the config file cannot hold) is an error to show; nothing
    /// while broken.
    pub fn add_file(&self, path: &Path) -> Result<Option<ConfigEdit>, NotUtf8Path> {
        if !self.editable() {
            return Ok(None);
        }
        let text = path
            .to_str()
            .ok_or_else(|| NotUtf8Path(path.to_path_buf()))?;
        let name = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(Some(ConfigEdit::AddSound {
            name,
            path: text.to_owned(),
        }))
    }

    /// The slider of `control` was released (or changed by the keyboard)
    /// at `position`, clamped to 0..=[`SLIDER_MAX`] and rounded to a whole
    /// percent. Nothing while the config is broken, for a NaN position, or
    /// when it rounds to the same whole percent as the displayed position
    /// (`min(committed, SLIDER_MAX)`): so a gain above the slider's range,
    /// a hand-written value such as 0.333 and a missing key's default all
    /// survive a press and release without movement. Otherwise the
    /// control's edit with the rounded gain.
    pub fn set_volume(&self, control: VolumeControl, position: f32) -> Option<ConfigEdit> {
        if !self.editable() || position.is_nan() {
            return None;
        }
        let wanted = percent(slider_position(position));
        let shown = percent(slider_position(self.committed_gain(control)));
        if wanted == shown {
            return None;
        }
        // At most 200, so the f32 is exact before the division.
        let gain = wanted as f32 / 100.0;
        Some(match control {
            VolumeControl::Sounds => ConfigEdit::SetMasterGain(gain),
            VolumeControl::CallSounds => ConfigEdit::SetMicSoundGain(gain),
            VolumeControl::CallMic => ConfigEdit::SetMicInputGain(gain),
        })
    }

    /// The "Minimize to tray" checkbox; nothing if unchanged.
    pub fn set_minimize_to_tray(&self, on: bool) -> Option<ConfigEdit> {
        (self.editable() && on != self.minimize_to_tray)
            .then_some(ConfigEdit::SetMinimizeToTray(on))
    }

    /// The "Mic to call" rule for the committed `[mic] enabled` and the
    /// virtual device's `presence`: a ticked box can always be unticked, an
    /// unticked one is refused while the device is absent.
    pub fn mic_toggle(&self, presence: Presence) -> MicToggle {
        mic_toggle(self.mic_enabled, presence)
    }

    /// The "Mic to call" toggle; nothing if unchanged.
    pub fn set_mic_enabled(&self, on: bool) -> Option<ConfigEdit> {
        (self.editable() && on != self.mic_enabled).then_some(ConfigEdit::SetMicEnabled(on))
    }

    /// A one-line description of `problem` in `lang`, naming the other
    /// owner of a duplicate hotkey. The parser's detail of an invalid
    /// hotkey and a row's name are shown as they are.
    pub fn describe(&self, problem: &Problem, lang: Lang) -> String {
        let text = match problem {
            Problem::BlankName => Text::ProblemBlankName,
            Problem::Hotkey(HotkeyProblem::Invalid(err)) => Text::ProblemHotkeyInvalid {
                error: Box::new(err.text()),
            },
            Problem::Hotkey(HotkeyProblem::Duplicate(owner)) => Text::ProblemHotkeyDuplicate {
                owner: Box::new(self.owner_name(*owner)),
            },
        };
        text.render(lang)
    }

    fn owner_name(&self, owner: CaptureTarget) -> Text {
        match owner {
            CaptureTarget::StopAll => Text::OwnerStopAll,
            CaptureTarget::Sound(id) => match self.find(id) {
                Some(row) => Text::OwnerSound {
                    name: row.name.clone(),
                },
                None => Text::OwnerOtherSound,
            },
        }
    }

    fn find(&self, id: SoundId) -> Option<&Row> {
        self.rows.iter().find(|row| row.id == id)
    }

    fn name_editable(&self, row: &Row) -> bool {
        !row.canonical && row.target.is_some()
    }

    fn row_view(&self, row: &Row) -> RowView {
        let name_draft = self.name_drafts.get(&row.id);
        let hotkey_draft = self.hotkey_drafts.get(&CaptureTarget::Sound(row.id));
        let mut problems = Vec::new();
        if name_draft.is_some_and(|draft| draft.trim().is_empty()) {
            problems.push(Problem::BlankName);
        }
        let hotkey_problem = match hotkey_draft {
            Some(draft) => self.draft_problem(CaptureTarget::Sound(row.id), draft),
            None => row.problem.clone(),
        };
        problems.extend(hotkey_problem.map(Problem::Hotkey));
        RowView {
            id: row.id,
            name: name_draft.unwrap_or(&row.name).clone(),
            name_editable: self.name_editable(row),
            hotkey_label: match hotkey_draft {
                Some(draft) => hotkey_label(draft, self.style),
                None => row.label.clone(),
            },
            hotkey_draft: hotkey_draft.is_some(),
            playable: match &row.unplayable {
                Some(reason) => Err(reason.clone()),
                None => Ok(()),
            },
            removable: !row.canonical && row.target.is_some(),
            refused: row.refused && hotkey_draft.is_none(),
            problems,
        }
    }

    /// The problem of the hotkey draft `spec` for `target`, checked against
    /// the committed Stop all and every committed row binding.
    fn draft_problem(&self, target: CaptureTarget, spec: &str) -> Option<HotkeyProblem> {
        let stop_all = self
            .stop_all
            .hotkey
            .as_deref()
            .map(|spec| (CaptureTarget::StopAll, spec));
        let rows = self.rows.iter().filter_map(|row| {
            row.hotkey
                .as_deref()
                .map(|spec| (CaptureTarget::Sound(row.id), spec))
        });
        draft_problem(target, spec, stop_all.into_iter().chain(rows))
    }

    /// Replaces the committed state with `snapshot`'s.
    fn read(&mut self, snapshot: Snapshot<'_>) {
        let raw = match snapshot.state {
            ConfigState::Ok(revision) => {
                self.broken = None;
                Some(&revision.raw)
            }
            ConfigState::Broken(error) => {
                self.broken = Some(error.clone());
                None
            }
        };
        let map = snapshot.map;
        let unplayable: HashMap<SoundId, Option<Unplayable>> = map
            .sound_items()
            .iter()
            .map(|item| (item.id, item.unplayable.clone()))
            .collect();
        let by_entry: HashMap<usize, SoundId> = snapshot
            .list
            .rows()
            .iter()
            .filter_map(|row| Some((row.entry?, row.id)))
            .collect();
        self.rows = snapshot
            .list
            .rows()
            .iter()
            .map(|row| {
                let entry = row
                    .entry
                    .and_then(|index| Some((index, raw?.sounds.get(index)?)));
                let hotkey = entry
                    .and_then(|(_, sound)| hotkey_spec(sound.hotkey.as_deref()))
                    .map(str::to_owned);
                let claimed = row.hotkey.claimed();
                let label = match (&hotkey, claimed) {
                    (Some(spec), _) => hotkey_label(spec, self.style),
                    (None, Some(claimed)) => hotkey_label_of(claimed, self.style),
                    (None, None) => String::new(),
                };
                let problem = match row.hotkey {
                    HotkeyOutcome::Invalid => hotkey
                        .as_deref()
                        .and_then(|spec| parse_hotkey(spec).err())
                        .map(HotkeyProblem::Invalid),
                    HotkeyOutcome::Duplicate { owner } => match owner {
                        HotkeyOwner::StopAll => Some(CaptureTarget::StopAll),
                        HotkeyOwner::Sound(index) => {
                            by_entry.get(&index).copied().map(CaptureTarget::Sound)
                        }
                    }
                    .map(HotkeyProblem::Duplicate),
                    HotkeyOutcome::None | HotkeyOutcome::Claimed(_) => None,
                };
                let target = raw.and_then(|_| match row.canonical {
                    Some(builtin) => Some(EntryTarget::Canonical {
                        builtin,
                        expected: entry.map(|(index, sound)| (index, sound.clone())),
                    }),
                    None => entry.map(|(index, sound)| EntryTarget::Entry {
                        index,
                        expected: sound.clone(),
                    }),
                });
                Row {
                    id: row.id,
                    name: row.name.clone(),
                    canonical: row.canonical.is_some(),
                    source: row.source.clone(),
                    hotkey,
                    label,
                    unplayable: unplayable.get(&row.id).cloned().flatten(),
                    refused: claimed.is_some_and(|hotkey| snapshot.refused.contains(&hotkey.id())),
                    problem,
                    gain: row.gain,
                    target,
                }
            })
            .collect();
        self.stop_all = stop_all_of(raw, map, snapshot.refused, self.style);
        self.master_gain = map.master_gain();
        self.call_sound_gain = map.mic().sound_gain;
        self.call_mic_gain = map.mic().mic_gain;
        self.minimize_to_tray = map.minimize_to_tray();
        self.mic_enabled = map.mic().enabled;
    }
}

/// The committed Stop all binding: from the file's text when it loaded,
/// otherwise from the board's registered hotkeys (label only).
fn stop_all_of(
    raw: Option<&RawConfig>,
    map: &ActionMap,
    refused: &HashSet<u32>,
    style: HotkeyStyle,
) -> StopAll {
    let registered: Option<HotKey> = map
        .hotkeys()
        .iter()
        .copied()
        .find(|hotkey| map.for_hotkey(hotkey.id()) == Some(Action::StopAll));
    let refused = registered.is_some_and(|hotkey| refused.contains(&hotkey.id()));
    match raw {
        Some(raw) => {
            let hotkey = hotkey_spec(raw.stop_all_hotkey.as_deref()).map(str::to_owned);
            StopAll {
                label: hotkey
                    .as_deref()
                    .map(|spec| hotkey_label(spec, style))
                    .unwrap_or_default(),
                problem: stop_all_problem(hotkey.as_deref()),
                hotkey,
                refused,
            }
        }
        None => StopAll {
            hotkey: None,
            label: registered
                .map(|hotkey| hotkey_label_of(hotkey, style))
                .unwrap_or_default(),
            refused,
            problem: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use anyhow::Result;
    use babound_engine::{MicSettings, Sound};

    use super::*;
    use crate::actions::{self, Soundboard};
    use crate::config::{self, ConfigLoadKind, RawSound};
    use crate::controller::Revision;
    use crate::hotkey_capture::{CaptureEffect, CaptureEnd, HotkeyCapture};
    use crate::platform::MicrophoneAccess;
    use crate::test_support::TempDir;
    use crate::window::audition::{AuditionSpawner, AuditionVolume, Auditions, RunningAudition};
    use crate::window::keys::{KeyCapture, Mods, hotkey_text};
    use std::ffi::OsStr;

    const TEXT: HotkeyStyle = HotkeyStyle::Text { meta: "Super" };

    const TWO_SOUNDS: &str = r#"
stop_all_hotkey = "CmdOrCtrl+Shift+0"

[[sound]]
name = "Chime"
path = "builtin:demo"
hotkey = "CmdOrCtrl+Shift+1"
gain = 0.5

[[sound]]
name = "Airhorn"
path = "builtin:airhorn"

[[sound]]
name = "Mine"
path = "sounds/mine.wav"
"#;

    /// The committed state of a config text, as the controller holds it.
    struct State {
        state: ConfigState,
        board: Soundboard,
        refused: HashSet<u32>,
    }

    impl State {
        fn of(text: &str) -> State {
            let raw = config::parse(text).unwrap();
            State::with_raw(raw)
        }

        fn with_raw(raw: RawConfig) -> State {
            let board = Soundboard::load(&raw, Path::new("/cfg"));
            State {
                state: ConfigState::Ok(Revision { number: 1, raw }),
                board,
                refused: HashSet::new(),
            }
        }

        /// The state after an edit that changed the entries by `change`.
        fn edited(&mut self, text: &str, change: crate::sound_list::ListChange) {
            let raw = config::parse(text).unwrap();
            self.board.rebuild(&raw, Path::new("/cfg"), change);
            self.state = ConfigState::Ok(Revision { number: 2, raw });
        }

        fn snapshot(&self) -> Snapshot<'_> {
            Snapshot {
                state: &self.state,
                list: self.board.list(),
                map: self.board.map(),
                refused: &self.refused,
            }
        }

        fn model(&self) -> WindowModel {
            WindowModel::new(self.snapshot(), TEXT)
        }
    }

    fn id_of(model: &WindowModel, name: &str) -> SoundId {
        model
            .rows()
            .iter()
            .find(|row| row.name == name)
            .unwrap_or_else(|| panic!("no row {name:?}"))
            .id
    }

    fn raw_sound(name: &str, path: &str, hotkey: Option<&str>, gain: f32) -> RawSound {
        RawSound {
            name: name.to_owned(),
            path: path.to_owned(),
            hotkey: hotkey.map(str::to_owned),
            gain,
        }
    }

    fn duplicate(target: CaptureTarget) -> Problem {
        Problem::Hotkey(HotkeyProblem::Duplicate(target))
    }

    #[test]
    fn rows_follow_the_sound_list_with_labels_and_flags() {
        let state = State::of(TWO_SOUNDS);
        let model = state.model();
        let rows = model.rows();
        let listed = config::listed_builtins();
        // The canonical rows, then the demo entry and the user file.
        assert_eq!(rows.len(), listed.len() + 2);
        assert_eq!(rows[0].name, "Rimshot");
        assert!(!rows[0].removable && !rows[0].name_editable);
        assert_eq!(rows[0].hotkey_label, "");

        let airhorn = model.row(id_of(&model, "Air horn")).unwrap();
        assert!(!airhorn.removable && !airhorn.name_editable);
        assert_eq!(airhorn.playable, Ok(()));

        let chime = model.row(id_of(&model, "Chime")).unwrap();
        assert!(chime.removable && chime.name_editable);
        // CmdOrCtrl is Cmd (the meta key) on macOS and Ctrl elsewhere.
        let expected = if cfg!(target_os = "macos") {
            "Shift+Super+1"
        } else {
            "Ctrl+Shift+1"
        };
        assert_eq!(chime.hotkey_label, expected);
        assert!(chime.problems.is_empty() && !chime.refused && !chime.hotkey_draft);

        let mine = model.row(id_of(&model, "Mine")).unwrap();
        assert!(mine.removable);
        assert!(mine.playable.is_err(), "a missing file cannot play");

        assert_eq!(model.stop_all().problem, None);
        assert!(!model.stop_all().hotkey_label.is_empty());
        assert!(model.editable());
        assert_eq!(model.banner(), None);
        assert!(model.minimize_to_tray());
        assert!(!model.mic_enabled());
        assert_eq!(
            model.volume(VolumeControl::Sounds).gain,
            DEFAULT_MASTER_GAIN
        );
    }

    #[test]
    fn edits_name_their_entry_targets() {
        let state = State::of(TWO_SOUNDS);
        let mut model = state.model();
        let airhorn = id_of(&model, "Air horn");
        let rimshot = id_of(&model, "Rimshot");
        let mine = id_of(&model, "Mine");

        let edit = model.captured(CaptureTarget::Sound(airhorn), Some("F5".to_owned()));
        assert_eq!(
            edit,
            Some(ConfigEdit::SetHotkey {
                target: EntryTarget::Canonical {
                    builtin: config::builtin("airhorn").unwrap(),
                    expected: Some((1, raw_sound("Airhorn", "builtin:airhorn", None, 1.0))),
                },
                hotkey: Some("F5".to_owned()),
            })
        );
        // A built-in with no entry: the first edit appends one.
        let edit = model.captured(CaptureTarget::Sound(rimshot), Some("F6".to_owned()));
        assert_eq!(
            edit,
            Some(ConfigEdit::SetHotkey {
                target: EntryTarget::Canonical {
                    builtin: config::builtin("rimshot").unwrap(),
                    expected: None,
                },
                hotkey: Some("F6".to_owned()),
            })
        );
        let mine_target = EntryTarget::Entry {
            index: 2,
            expected: raw_sound("Mine", "sounds/mine.wav", None, 1.0),
        };
        assert_eq!(
            model.remove(mine),
            Some(ConfigEdit::RemoveSound {
                target: mine_target.clone()
            })
        );
        // Canonical rows are never removed.
        assert_eq!(model.remove(airhorn), None);
        model.set_name(mine, "  Yours ");
        assert_eq!(
            model.commit_name(mine),
            Some(ConfigEdit::SetName {
                target: mine_target,
                name: "Yours".to_owned()
            })
        );
        assert_eq!(model.row(mine).unwrap().name, "Mine", "the draft is gone");
        // Stop all, the gain, the close setting and the mic toggle.
        assert_eq!(
            model.captured(CaptureTarget::StopAll, None),
            Some(ConfigEdit::SetStopAllHotkey(None))
        );
        assert_eq!(
            model.set_volume(VolumeControl::Sounds, 9.0),
            Some(ConfigEdit::SetMasterGain(SLIDER_MAX))
        );
        assert_eq!(
            model.set_volume(VolumeControl::Sounds, DEFAULT_MASTER_GAIN),
            None
        );
        assert_eq!(
            model.set_minimize_to_tray(false),
            Some(ConfigEdit::SetMinimizeToTray(false))
        );
        assert_eq!(model.set_minimize_to_tray(true), None);
        assert_eq!(
            model.set_mic_enabled(true),
            Some(ConfigEdit::SetMicEnabled(true))
        );
        assert_eq!(model.set_mic_enabled(false), None);
    }

    #[test]
    fn an_unchanged_binding_saves_nothing() {
        let state = State::of(TWO_SOUNDS);
        let mut model = state.model();
        let chime = id_of(&model, "Chime");
        let airhorn = id_of(&model, "Air horn");
        assert_eq!(
            model.captured(
                CaptureTarget::Sound(chime),
                Some("CmdOrCtrl+Shift+1".to_owned())
            ),
            None
        );
        // Clearing a row with no hotkey changes nothing either.
        assert_eq!(model.captured(CaptureTarget::Sound(airhorn), None), None);
    }

    #[test]
    fn a_name_draft_is_committed_only_when_valid_and_changed() {
        let state = State::of(TWO_SOUNDS);
        let mut model = state.model();
        let mine = id_of(&model, "Mine");
        // No draft: nothing to commit.
        assert_eq!(model.commit_name(mine), None);
        // A draft shows while typing.
        model.set_name(mine, "");
        assert_eq!(model.row(mine).unwrap().name, "");
        assert_eq!(model.row(mine).unwrap().problems, [Problem::BlankName]);
        // A blank draft stays local and marked.
        assert_eq!(model.commit_name(mine), None);
        assert_eq!(model.row(mine).unwrap().problems, [Problem::BlankName]);
        // Typing the same name back: committed without an edit.
        model.set_name(mine, "Mine ");
        assert_eq!(model.commit_name(mine), None);
        assert!(model.row(mine).unwrap().problems.is_empty());
        assert_eq!(model.commit_name(mine), None);
        // A canonical row has no name draft.
        let airhorn = id_of(&model, "Air horn");
        model.set_name(airhorn, "Horn");
        assert_eq!(model.row(airhorn).unwrap().name, "Air horn");
        assert_eq!(model.commit_name(airhorn), None);
        assert_eq!(
            model.describe(&Problem::BlankName, Lang::En),
            "The name is empty."
        );
        assert_eq!(model.describe(&Problem::BlankName, Lang::Ru), "Имя пустое.");
    }

    #[test]
    fn a_duplicate_hotkey_draft_stays_local_and_marked() {
        let state = State::of(TWO_SOUNDS);
        let mut model = state.model();
        let chime = id_of(&model, "Chime");
        let mine = id_of(&model, "Mine");
        let mods = Mods {
            cmd_or_ctrl: true,
            shift: true,
            ..Mods::default()
        };
        let KeyCapture::Set(spec) = hotkey_text(mods, "1") else {
            panic!("CmdOrCtrl+Shift+1 is a hotkey");
        };
        assert_eq!(model.captured(CaptureTarget::Sound(mine), Some(spec)), None);
        let row = model.row(mine).unwrap();
        assert!(row.hotkey_draft);
        assert_eq!(row.problems, [duplicate(CaptureTarget::Sound(chime))]);
        assert_eq!(
            model.describe(&row.problems[0], Lang::En),
            "The hotkey is also used by \"Chime\"."
        );
        assert_eq!(
            model.describe(&row.problems[0], Lang::Ru),
            "Эта горячая клавиша уже занята: «Chime»."
        );
        // The committed row is untouched.
        assert!(model.row(chime).unwrap().problems.is_empty());
        // Clearing the draft's field saves nothing (it had no hotkey) and
        // drops the draft.
        assert_eq!(model.captured(CaptureTarget::Sound(mine), None), None);
        assert!(!model.row(mine).unwrap().hotkey_draft);
        assert!(model.row(mine).unwrap().problems.is_empty());
    }

    #[test]
    fn two_spellings_of_one_combination_are_duplicates() {
        let state = State::of(TWO_SOUNDS);
        let mut model = state.model();
        let mine = id_of(&model, "Mine");
        let chime = id_of(&model, "Chime");
        let edit = model.captured(
            CaptureTarget::Sound(mine),
            Some("cmdorctrl + shift + Digit1".to_owned()),
        );
        assert_eq!(edit, None);
        assert_eq!(
            model.row(mine).unwrap().problems,
            [duplicate(CaptureTarget::Sound(chime))]
        );
    }

    #[test]
    fn a_duplicate_of_stop_all_is_marked_and_named_first() {
        let state = State::of(
            "stop_all_hotkey = \"F5\"\n\
             [[sound]]\nname = \"a\"\npath = \"a.wav\"\nhotkey = \"F6\"\n\
             [[sound]]\nname = \"b\"\npath = \"b.wav\"\n",
        );
        let mut model = state.model();
        let b = id_of(&model, "b");
        assert_eq!(
            model.captured(CaptureTarget::Sound(b), Some("F5".to_owned())),
            None
        );
        let problems = model.row(b).unwrap().problems;
        assert_eq!(problems, [duplicate(CaptureTarget::StopAll)]);
        assert_eq!(
            model.describe(&problems[0], Lang::En),
            "The hotkey is also used by \"Stop all\"."
        );
        assert_eq!(
            model.describe(&problems[0], Lang::Ru),
            "Эта горячая клавиша уже занята: «Остановить все»."
        );
        // Stop all's own draft against a row.
        let a = id_of(&model, "a");
        assert_eq!(
            model.captured(CaptureTarget::StopAll, Some("F6".to_owned())),
            None
        );
        let stop_all = model.stop_all();
        assert!(stop_all.hotkey_draft);
        assert_eq!(
            stop_all.problem,
            Some(HotkeyProblem::Duplicate(CaptureTarget::Sound(a)))
        );
        assert_eq!(stop_all.hotkey_label, "F6");
    }

    #[test]
    fn a_draft_whose_clash_went_away_is_dropped_on_refresh() {
        let text = "[[sound]]\nname = \"a\"\npath = \"a.wav\"\nhotkey = \"F5\"\n\
                    [[sound]]\nname = \"b\"\npath = \"b.wav\"\n";
        let mut state = State::of(text);
        let mut model = state.model();
        let a = id_of(&model, "a");
        let b = id_of(&model, "b");
        assert_eq!(
            model.captured(CaptureTarget::Sound(b), Some("F5".to_owned())),
            None
        );
        // A refresh while the clash stands keeps the draft.
        assert_eq!(model.refresh(state.snapshot()), []);
        assert!(model.row(b).unwrap().hotkey_draft);
        // Clearing the other row's hotkey resolves it: the draft is dropped,
        // and the field shows the committed binding again.
        let edit = model.captured(CaptureTarget::Sound(a), None).unwrap();
        assert!(matches!(edit, ConfigEdit::SetHotkey { hotkey: None, .. }));
        state.edited(
            "[[sound]]\nname = \"a\"\npath = \"a.wav\"\n\
             [[sound]]\nname = \"b\"\npath = \"b.wav\"\n",
            crate::sound_list::ListChange::Metadata,
        );
        assert_eq!(model.refresh(state.snapshot()), []);
        let row = model.row(b).unwrap();
        assert!(!row.hotkey_draft && row.problems.is_empty());
        assert_eq!(row.hotkey_label, "");
        // Now the capture saves.
        assert!(
            model
                .captured(CaptureTarget::Sound(b), Some("F5".to_owned()))
                .is_some()
        );
    }

    #[test]
    fn a_hotkey_from_the_file_that_does_not_parse_is_marked() {
        let state = State::of(
            "stop_all_hotkey = \"Nope+Q\"\n\
             [[sound]]\nname = \"Chime\"\npath = \"builtin:demo\"\nhotkey = \"Ctrl+Bogus\"\n",
        );
        let model = state.model();
        let row = model.row(id_of(&model, "Chime")).unwrap();
        assert!(
            matches!(&row.problems[..], [Problem::Hotkey(HotkeyProblem::Invalid(err))] if err.spec == "Ctrl+Bogus"),
            "{:?}",
            row.problems
        );
        assert_eq!(row.hotkey_label, "Ctrl+Bogus", "shown as written");
        assert_eq!(
            model.describe(&row.problems[0], Lang::En),
            "The hotkey is not valid: invalid hotkey \"Ctrl+Bogus\": Couldn't recognize \
             \"Bogus\" as a valid key for hotkey, if you feel like it should be, please report \
             this to https://github.com/tauri-apps/muda."
        );
        // The layer is translated, the parser's detail kept as it is.
        assert_eq!(
            model.describe(&row.problems[0], Lang::Ru),
            "Горячая клавиша недопустима: недопустимая горячая клавиша \"Ctrl+Bogus\": \
             Couldn't recognize \"Bogus\" as a valid key for hotkey, if you feel like it \
             should be, please report this to https://github.com/tauri-apps/muda."
        );
        // An invalid Stop all is a problem on its own field only.
        assert!(matches!(
            model.stop_all().problem,
            Some(HotkeyProblem::Invalid(_))
        ));
        assert!(
            model
                .rows()
                .iter()
                .filter(|r| r.id != row.id)
                .all(|r| r.problems.is_empty())
        );
    }

    #[test]
    fn an_invalid_captured_hotkey_stays_as_a_marked_draft() {
        let state = State::of(TWO_SOUNDS);
        let mut model = state.model();
        let mine = id_of(&model, "Mine");
        assert_eq!(
            model.captured(CaptureTarget::Sound(mine), Some("Ctrl+Bogus".to_owned())),
            None
        );
        assert!(matches!(
            &model.row(mine).unwrap().problems[..],
            [Problem::Hotkey(HotkeyProblem::Invalid(_))]
        ));
    }

    #[test]
    fn a_committed_duplicate_names_its_owner() {
        let state = State::of(
            "stop_all_hotkey = \"F5\"\n\
             [[sound]]\nname = \"a\"\npath = \"a.wav\"\nhotkey = \"F6\"\n\
             [[sound]]\nname = \"b\"\npath = \"b.wav\"\nhotkey = \"f6\"\n\
             [[sound]]\nname = \"c\"\npath = \"c.wav\"\nhotkey = \"F5\"\n",
        );
        let model = state.model();
        let a = id_of(&model, "a");
        assert!(model.row(a).unwrap().problems.is_empty());
        let b = model.row(id_of(&model, "b")).unwrap();
        assert_eq!(b.problems, [duplicate(CaptureTarget::Sound(a))]);
        assert_eq!(
            model.describe(&b.problems[0], Lang::En),
            "The hotkey is also used by \"a\"."
        );
        assert_eq!(
            model.describe(&b.problems[0], Lang::Ru),
            "Эта горячая клавиша уже занята: «a»."
        );
        // A row the window no longer lists is "another sound".
        let gone = Problem::Hotkey(HotkeyProblem::Duplicate(CaptureTarget::Sound(SoundId(
            u64::MAX,
        ))));
        assert_eq!(
            model.describe(&gone, Lang::En),
            "The hotkey is also used by another sound."
        );
        assert_eq!(
            model.describe(&gone, Lang::Ru),
            "Эта горячая клавиша уже занята: другой звук."
        );
        let c = model.row(id_of(&model, "c")).unwrap();
        assert_eq!(c.problems, [duplicate(CaptureTarget::StopAll)]);
    }

    #[test]
    fn a_blank_hotkey_from_the_file_means_none() {
        let state = State::of(
            "stop_all_hotkey = \"\"\n\
             [[sound]]\nname = \"a\"\npath = \"a.wav\"\nhotkey = \"\"\n\
             [[sound]]\nname = \"b\"\npath = \"b.wav\"\nhotkey = \"  \"\n\
             [[sound]]\nname = \"c\"\npath = \"c.wav\"\nhotkey = \" F5 \"\n",
        );
        let mut model = state.model();
        assert!(model.rows().iter().all(|row| row.problems.is_empty()));
        assert_eq!(model.stop_all().hotkey_label, "");
        assert_eq!(model.row(id_of(&model, "c")).unwrap().hotkey_label, "F5");
        // A blank capture of a blank hotkey changes nothing.
        let a = id_of(&model, "a");
        assert_eq!(model.captured(CaptureTarget::Sound(a), None), None);
        assert_eq!(model.captured(CaptureTarget::StopAll, None), None);
    }

    #[test]
    fn a_refused_hotkey_is_saved_but_marked_unavailable() {
        let mut state = State::of(TWO_SOUNDS);
        let chime_hotkey = parse_hotkey("CmdOrCtrl+Shift+1").unwrap();
        let stop_all = parse_hotkey("CmdOrCtrl+Shift+0").unwrap();
        state.refused = [chime_hotkey.id(), stop_all.id()].into();
        let mut model = state.model();
        let chime = id_of(&model, "Chime");
        assert!(model.row(chime).unwrap().refused);
        assert!(model.stop_all().refused);
        assert!(!model.row(id_of(&model, "Mine")).unwrap().refused);
        // A draft on the field hides the refusal of the committed binding.
        model.captured(
            CaptureTarget::Sound(chime),
            Some("CmdOrCtrl+Shift+0".to_owned()),
        );
        assert!(!model.row(chime).unwrap().refused);
    }

    #[test]
    fn adding_a_file_prefills_its_stem() {
        let state = State::of(TWO_SOUNDS);
        let model = state.model();
        let path = PathBuf::from("/home/me/sounds/rim shot.final.ogg");
        assert_eq!(
            model.add_file(&path),
            Ok(Some(ConfigEdit::AddSound {
                name: "rim shot.final".to_owned(),
                path: "/home/me/sounds/rim shot.final.ogg".to_owned(),
            }))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_utf8_is_refused() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let state = State::of(TWO_SOUNDS);
        let model = state.model();
        let path = Path::new(OsStr::from_bytes(b"/tmp/\xff.wav"));
        let err = model.add_file(path).unwrap_err();
        assert_eq!(err, NotUtf8Path(path.to_path_buf()));
        assert_eq!(err.to_string(), "/tmp/\u{fffd}.wav is not a UTF-8 path");
        assert_eq!(err.text().render(Lang::En), err.to_string());
        assert_eq!(
            err.text().render(Lang::Ru),
            "путь /tmp/\u{fffd}.wav не в кодировке UTF-8"
        );
    }

    #[test]
    fn the_default_template_has_no_problems() {
        let state = State::of(config::DEFAULT_CONFIG);
        let model = state.model();
        let rows = model.rows();
        assert_eq!(rows.len(), config::listed_builtins().len());
        assert!(rows.iter().all(|row| row.problems.is_empty()));
        assert!(
            rows.iter()
                .all(|row| !row.removable && row.playable.is_ok())
        );
        assert!(!rows[0].hotkey_label.is_empty());
        assert!(rows[1..].iter().all(|row| row.hotkey_label.is_empty()));
        assert_eq!(model.stop_all().problem, None);
    }

    #[test]
    fn a_broken_config_shows_the_banner_and_edits_nothing() {
        let mut state = State::with_raw(actions::fallback_config().unwrap());
        let path = PathBuf::from("/cfg/config.toml");
        let error = ConfigLoadError {
            path: path.clone(),
            kind: ConfigLoadKind::Parse("line 2".to_owned()),
        };
        state.state = ConfigState::Broken(error.clone());
        let mut model = state.model();
        assert!(!model.editable());
        assert_eq!(
            model.banner(),
            Some(Banner {
                error: &error,
                path: &path
            })
        );
        // The board in use is still listed, with its labels.
        let rows = model.rows();
        assert_eq!(rows.len(), config::listed_builtins().len());
        assert!(!rows[0].hotkey_label.is_empty());
        assert!(!model.stop_all().hotkey_label.is_empty());
        assert!(rows.iter().all(|row| !row.removable && !row.name_editable));
        // No edit comes out.
        let first = rows[0].id;
        model.set_name(first, "x");
        assert_eq!(model.commit_name(first), None);
        assert_eq!(
            model.captured(CaptureTarget::Sound(first), Some("F5".to_owned())),
            None
        );
        assert_eq!(model.captured(CaptureTarget::StopAll, None), None);
        assert_eq!(model.remove(first), None);
        assert_eq!(model.add_file(Path::new("/s/a.wav")), Ok(None));
        for control in ALL_CONTROLS {
            assert_eq!(model.set_volume(control, 1.5), None, "{control:?}");
        }
        assert_eq!(model.set_minimize_to_tray(false), None);
        assert_eq!(model.set_mic_enabled(true), None);
    }

    const ALL_CONTROLS: [VolumeControl; 3] = [
        VolumeControl::Sounds,
        VolumeControl::CallSounds,
        VolumeControl::CallMic,
    ];

    #[test]
    fn gains_map_to_whole_percentages() {
        assert_eq!(percent(0.0), 0);
        assert_eq!(percent(1.0), 100);
        assert_eq!(percent(3.5), 350);
        assert_eq!(percent(MAX_GAIN), 400);
        assert_eq!(percent(0.333), 33);
        assert_eq!(percent(0.795), 80);
        // Out of range and NaN.
        assert_eq!(percent(9.0), 400);
        assert_eq!(percent(-1.0), 0);
        assert_eq!(percent(f32::NAN), 0);
        assert_eq!(percent_text(0.0), "0%");
        assert_eq!(percent_text(1.0), "100%");
        assert_eq!(percent_text(3.5), "350%");
        assert_eq!(percent_text(MAX_GAIN), "400%");
    }

    #[test]
    fn slider_positions_are_clamped_to_the_slider() {
        assert_eq!(slider_position(0.0), 0.0);
        assert_eq!(slider_position(0.5), 0.5);
        assert_eq!(slider_position(SLIDER_MAX), SLIDER_MAX);
        assert_eq!(slider_position(3.5), SLIDER_MAX);
        assert_eq!(slider_position(MAX_GAIN), SLIDER_MAX);
        assert_eq!(slider_position(-1.0), 0.0);
        assert_eq!(slider_position(f32::NAN), 0.0);
        // Rounded to the readout's whole percent.
        assert_eq!(slider_position(0.333), 0.33);
        assert_eq!(slider_position(1.337), 1.34);
        assert_eq!(slider_position(1.996), SLIDER_MAX);
    }

    #[test]
    fn a_gain_above_the_slider_shows_at_its_end_and_survives_a_release_there() {
        let state = State::of("master_gain = 3.5\n[mic]\nsound_gain = 3.5\nmic_gain = 4.0\n");
        let model = state.model();
        assert_eq!(
            model.volume(VolumeControl::Sounds),
            VolumeView {
                gain: 3.5,
                position: SLIDER_MAX,
                text: "350%".to_owned(),
                above_range: true,
            }
        );
        assert_eq!(model.volume(VolumeControl::CallSounds).text, "350%");
        assert_eq!(model.volume(VolumeControl::CallMic).text, "400%");
        for control in ALL_CONTROLS {
            assert!(model.volume(control).above_range, "{control:?}");
            assert_eq!(model.volume(control).position, SLIDER_MAX);
            // A release at the end, or anywhere that rounds to it.
            assert_eq!(model.set_volume(control, SLIDER_MAX), None, "{control:?}");
            assert_eq!(model.set_volume(control, 1.996), None, "{control:?}");
            assert_eq!(model.set_volume(control, 9.0), None, "{control:?}");
        }
        // Moving off the end saves the new position.
        assert_eq!(
            model.set_volume(VolumeControl::Sounds, 1.9),
            Some(ConfigEdit::SetMasterGain(1.9))
        );
    }

    #[test]
    fn a_gain_inside_the_slider_is_not_above_its_range() {
        let state = State::of("master_gain = 2.0\n");
        let view = state.model().volume(VolumeControl::Sounds);
        assert_eq!(view.position, SLIDER_MAX);
        assert_eq!(view.text, "200%");
        assert!(!view.above_range);
    }

    #[test]
    fn a_hand_written_gain_survives_a_release_at_its_own_position() {
        let state = State::of("master_gain = 0.333\n[mic]\nsound_gain = 0.333\nmic_gain = 1.337\n");
        let model = state.model();
        assert_eq!(model.volume(VolumeControl::Sounds).text, "33%");
        assert_eq!(model.volume(VolumeControl::CallMic).text, "134%");
        // The handle sits at the readout's percent.
        assert_eq!(model.volume(VolumeControl::Sounds).position, 0.33);
        assert_eq!(model.volume(VolumeControl::CallMic).position, 1.34);
        for control in ALL_CONTROLS {
            let view = model.volume(control);
            assert_eq!(model.set_volume(control, view.gain), None, "{control:?}");
            assert_eq!(
                model.set_volume(control, view.position),
                None,
                "{control:?}"
            );
        }
        // A release a fraction of a percent off saves nothing either.
        assert_eq!(model.set_volume(VolumeControl::Sounds, 0.334), None);
    }

    #[test]
    fn a_missing_key_shows_its_default_and_saves_nothing_at_it() {
        let state = State::of("");
        let model = state.model();
        assert_eq!(
            model.volume(VolumeControl::Sounds).gain,
            DEFAULT_MASTER_GAIN
        );
        assert_eq!(model.volume(VolumeControl::Sounds).text, "50%");
        assert_eq!(model.volume(VolumeControl::CallSounds).text, "100%");
        assert_eq!(model.volume(VolumeControl::CallMic).text, "100%");
        for control in ALL_CONTROLS {
            let view = model.volume(control);
            assert!(!view.above_range);
            assert_eq!(
                model.set_volume(control, view.position),
                None,
                "{control:?}"
            );
        }
    }

    #[test]
    fn each_control_saves_its_own_key_at_a_new_position() {
        let state = State::of("master_gain = 0.8\n[mic]\nsound_gain = 0.7\nmic_gain = 1.3\n");
        let model = state.model();
        assert_eq!(
            model.set_volume(VolumeControl::Sounds, 0.79),
            Some(ConfigEdit::SetMasterGain(0.79))
        );
        // Rounded to a whole percent.
        assert_eq!(
            model.set_volume(VolumeControl::CallSounds, 1.234),
            Some(ConfigEdit::SetMicSoundGain(1.23))
        );
        assert_eq!(
            model.set_volume(VolumeControl::CallMic, 0.0),
            Some(ConfigEdit::SetMicInputGain(0.0))
        );
        // Clamped to the slider.
        assert_eq!(
            model.set_volume(VolumeControl::CallMic, 3.0),
            Some(ConfigEdit::SetMicInputGain(SLIDER_MAX))
        );
        assert_eq!(
            model.set_volume(VolumeControl::CallSounds, -1.0),
            Some(ConfigEdit::SetMicSoundGain(0.0))
        );
        // NaN, and each control at its own committed position.
        for control in ALL_CONTROLS {
            assert_eq!(model.set_volume(control, f32::NAN), None, "{control:?}");
            let position = model.volume(control).position;
            assert_eq!(model.set_volume(control, position), None, "{control:?}");
        }
        // The other controls' values are not what a control compares with.
        assert_eq!(
            model.set_volume(VolumeControl::Sounds, 0.7),
            Some(ConfigEdit::SetMasterGain(0.7))
        );
    }

    #[test]
    fn a_rows_own_gain_is_there_for_the_audition() {
        let state = State::of(
            "[[sound]]\nname = \"Mine\"\npath = \"builtin:demo\"\ngain = 0.7\n\n\
             [[sound]]\nname = \"Horn\"\npath = \"builtin:airhorn\"\n",
        );
        let model = state.model();
        assert_eq!(model.sound_gain(id_of(&model, "Mine")), Some(0.7));
        // A built-in's canonical row whose entry sets no gain.
        let airhorn = config::builtin("airhorn").unwrap().label;
        assert_eq!(model.sound_gain(id_of(&model, airhorn)), Some(1.0));
        // The first listed built-in (Rimshot) has no entry at all.
        let first = model.rows()[0].id;
        assert_eq!(model.rows()[0].name, config::listed_builtins()[0].label);
        assert_eq!(model.sound_gain(first), Some(1.0));
        let unknown = SoundId(u64::MAX);
        assert_eq!(model.sound_gain(unknown), None);
    }

    #[test]
    fn drafts_are_dropped_on_hide_and_on_reload() {
        let state = State::of(TWO_SOUNDS);
        let mut model = state.model();
        let mine = id_of(&model, "Mine");
        let fill = |model: &mut WindowModel| {
            model.set_name(mine, "");
            model.captured(
                CaptureTarget::Sound(mine),
                Some("CmdOrCtrl+Shift+0".to_owned()),
            );
            model.captured(CaptureTarget::StopAll, Some("CmdOrCtrl+Shift+1".to_owned()));
            assert!(model.row(mine).unwrap().hotkey_draft);
            assert!(model.stop_all().hotkey_draft);
        };
        fill(&mut model);
        model.drop_drafts();
        let row = model.row(mine).unwrap();
        assert_eq!(row.name, "Mine");
        assert!(!row.hotkey_draft && row.problems.is_empty());
        assert!(!model.stop_all().hotkey_draft);

        fill(&mut model);
        let reloaded = State::of(TWO_SOUNDS);
        model.reload(reloaded.snapshot());
        assert!(
            model
                .rows()
                .iter()
                .all(|row| !row.hotkey_draft && row.problems.is_empty())
        );
        assert!(!model.stop_all().hotkey_draft);
    }

    #[test]
    fn a_refresh_reports_removed_rows_and_drops_their_drafts() {
        let mut state = State::of(TWO_SOUNDS);
        let mut model = state.model();
        let chime = id_of(&model, "Chime");
        let mine = id_of(&model, "Mine");
        model.set_name(mine, "Draft");
        model.set_name(chime, "Kept");
        let edit = model.remove(mine).unwrap();
        assert!(matches!(edit, ConfigEdit::RemoveSound { .. }));
        let text = TWO_SOUNDS.replace(
            "[[sound]]\nname = \"Mine\"\npath = \"sounds/mine.wav\"\n",
            "",
        );
        state.edited(&text, crate::sound_list::ListChange::Removed(2));
        assert_eq!(model.refresh(state.snapshot()), [mine]);
        assert_eq!(model.row(mine), None);
        assert_eq!(model.row(chime).unwrap().name, "Kept");
    }

    /// The volume the auditions of these tests play at.
    const VOLUME: AuditionVolume = AuditionVolume {
        master: 1.0,
        gain: 1.0,
    };

    /// A spawner whose children only count their kills.
    #[derive(Default, Clone)]
    struct CountingSpawner {
        kills: std::rc::Rc<std::cell::Cell<usize>>,
    }

    struct CountingChild(std::rc::Rc<std::cell::Cell<usize>>);

    impl RunningAudition for CountingChild {
        fn kill(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    impl AuditionSpawner for CountingSpawner {
        fn spawn(
            &mut self,
            _id: u64,
            _target: &OsStr,
            _volume: AuditionVolume,
        ) -> Result<Box<dyn RunningAudition>, crate::window::audition::SpawnError> {
            Ok(Box::new(CountingChild(std::rc::Rc::clone(&self.kills))))
        }
    }

    /// Requests a capture of `target` and acks it.
    fn armed(capture: &mut HotkeyCapture, target: CaptureTarget) {
        let effects = capture.request(target);
        let [CaptureEffect::Suspend(id)] = effects[..] else {
            panic!("{effects:?}");
        };
        assert!(capture.ack(id));
    }

    #[test]
    fn audition_and_capture_targets_go_stale_on_a_removal_and_a_reload() {
        let mut state = State::of(TWO_SOUNDS);
        let mut model = state.model();
        let spawner = CountingSpawner::default();
        let mut auditions = Auditions::new(spawner.clone());
        let mut capture = HotkeyCapture::new();
        let chime = id_of(&model, "Chime");
        let mine = id_of(&model, "Mine");

        // The removed row's audition stops and its capture ends (once).
        let source = model.source(mine).unwrap().clone();
        let source = source.or_else(|_| SoundSource::resolve("builtin:ding", Path::new("/")));
        auditions.toggle(mine, "Mine", &source, VOLUME).unwrap();
        armed(&mut capture, CaptureTarget::Sound(mine));
        let text = TWO_SOUNDS.replace(
            "[[sound]]\nname = \"Mine\"\npath = \"sounds/mine.wav\"\n",
            "",
        );
        state.edited(&text, crate::sound_list::ListChange::Removed(2));
        let removed = model.refresh(state.snapshot());
        assert_eq!(removed, [mine]);
        let mut resumes = 0;
        for id in removed {
            auditions.sound_removed(id);
            resumes += usize::from(capture.target_removed(CaptureTarget::Sound(id)).is_some());
        }
        assert_eq!(resumes, 1);
        assert_eq!(auditions.playing(), None);
        assert_eq!(spawner.kills.get(), 1);
        assert_eq!(capture.target(), None);
        // A later edit of a row that stays leaves another audition alone.
        let chime_source = model.source(chime).unwrap().clone();
        auditions
            .toggle(chime, "Chime", &chime_source, VOLUME)
            .unwrap();
        armed(&mut capture, CaptureTarget::Sound(chime));
        assert_eq!(model.refresh(state.snapshot()), []);
        assert_eq!(auditions.playing(), Some(chime));
        assert_eq!(capture.target(), Some(CaptureTarget::Sound(chime)));

        // A reload gives fresh ids: the audition and the capture are stale.
        let reloaded = State::of(&text);
        model.reload(reloaded.snapshot());
        auditions.invalidate();
        assert!(capture.end(CaptureEnd::Reload).is_some());
        assert_eq!(auditions.playing(), None);
        assert_eq!(spawner.kills.get(), 2);
        assert_eq!(capture.target(), None);
    }

    /// Records nothing and accepts everything.
    struct NullAudio;

    impl AudioControl for NullAudio {
        fn play(&self, _sound: &Sound, _gain: f32) -> bool {
            true
        }

        fn set_master_gain(&self, _gain: f32) -> bool {
            true
        }

        fn set_mic(&mut self, _settings: Option<MicSettings>) -> Result<()> {
            Ok(())
        }
    }

    fn granted() -> MicrophoneAccess {
        MicrophoneAccess::Granted
    }

    #[test]
    fn opening_the_window_leaves_the_file_unchanged() {
        let dir = TempDir::new("window-model");
        let path = dir.path().join("config.toml");
        let text = format!("# my comment\n{TWO_SOUNDS}\n[mic]\nenabled = false\nweird = 1\n");
        fs::write(&path, &text).unwrap();
        let controller: Controller<NullAudio> =
            Controller::start(Some(path.clone()), NullAudio, granted).unwrap();
        let mut model = WindowModel::new(Snapshot::of(&controller), TEXT);
        assert!(model.editable());
        assert!(model.rows().len() > 3);
        model.refresh(Snapshot::of(&controller));
        model.drop_drafts();
        model.reload(Snapshot::of(&controller));
        assert_eq!(fs::read(&path).unwrap(), text.as_bytes());
    }

    #[test]
    fn every_offered_extension_decodes() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let testdata = manifest.join("../engine/testdata");
        let fixtures = [
            manifest.join("assets/demo.wav"),
            testdata.join("tone-22050-mono.flac"),
            testdata.join("tone-22050-stereo.ogg"),
            testdata.join("tone-22050-mono.mp3"),
        ];
        for extension in AUDIO_EXTENSIONS {
            let fixture = fixtures
                .iter()
                .find(|path| path.extension().is_some_and(|e| e == *extension))
                .unwrap_or_else(|| panic!("no fixture for {extension}"));
            Sound::load_file(fixture)
                .unwrap_or_else(|err| panic!("{extension} does not decode: {err}"));
        }
    }

    #[test]
    fn the_reasons_a_file_cannot_play_read_as_today() {
        let dir = crate::test_support::TempDir::new("model-english-unplayable");
        let junk = dir.path().join("junk.wav");
        std::fs::write(&junk, b"not audio").unwrap();
        let missing = dir.path().join("missing.wav");
        let state = State::of(&format!(
            "[[sound]]\nname = \"Junk\"\npath = '{}'\n\
             [[sound]]\nname = \"Missing\"\npath = '{}'\n\
             [[sound]]\nname = \"Gone\"\npath = \"builtin:nope\"\n",
            junk.display(),
            missing.display()
        ));
        let model = state.model();
        let reason = |name, lang| {
            let playable = model.row(id_of(&model, name)).unwrap().playable.clone();
            playable.map_err(|reason| {
                // The window's English is the log's text.
                assert_eq!(reason.text().render(Lang::En), reason.to_string());
                reason.text().render(lang)
            })
        };
        assert_eq!(
            reason("Junk", Lang::En),
            Err(format!(
                "{}: unsupported format: \
                 unsupported feature: core (probe): no suitable format reader found",
                junk.display()
            ))
        );
        assert_eq!(
            reason("Junk", Lang::Ru),
            Err(format!(
                "{}: неподдерживаемый формат: \
                 unsupported feature: core (probe): no suitable format reader found",
                junk.display()
            ))
        );
        let io = std::fs::File::open(&missing).unwrap_err();
        assert_eq!(
            reason("Missing", Lang::En),
            Err(format!("{}: cannot read: {io}", missing.display()))
        );
        assert_eq!(
            reason("Missing", Lang::Ru),
            Err(format!("{}: не удалось прочитать: {io}", missing.display()))
        );
        assert_eq!(
            reason("Gone", Lang::En),
            Err(
                "unknown built-in sound \"builtin:nope\"; available: builtin:demo, \
                 builtin:rimshot, builtin:airhorn, builtin:drumroll, builtin:crickets, \
                 builtin:applause, builtin:sad-trombone, builtin:bell, builtin:buzzer, \
                 builtin:ding, builtin:boing, builtin:laugh, builtin:slide-whistle"
                    .to_string()
            )
        );
        assert!(
            reason("Gone", Lang::Ru)
                .unwrap_err()
                .starts_with("неизвестный встроенный звук \"builtin:nope\"; доступны: ")
        );
    }
}
