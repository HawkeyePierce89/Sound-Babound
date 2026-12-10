//! The one typed edit path for the config file.
//!
//! Every change the app makes to the file is a [`ConfigEdit`]. The pure
//! [`apply_edit`] applies one to the file's [`DocumentMut`], changing only
//! the intended key of the intended table, so `gain`, unknown keys,
//! comments and layout stay as they are. [`edit_config`] runs it under the
//! config's edit lock ([`config::update_config`]): it refuses a file that
//! does not parse as a [`RawConfig`], writes atomically and returns the
//! [`Committed`] text and config.

use std::fmt;
use std::path::{Path, PathBuf};

use toml_edit::{
    ArrayOfTables, DocumentMut, InlineTable, Item, RawString, Table, TableLike, Value,
};

use crate::config::{
    self, BuiltinSound, ConfigLoadError, RawConfig, RawSound, SoundSource, UpdateStep,
};
use crate::controller::Refusal;
use crate::hotkeys::{MAX_GAIN, MIN_GAIN};
use crate::lang::Lang;
use crate::presence::MicRefusal;
use crate::text::Text;

/// The config key of the sounds' array of tables.
const SOUND_KEY: &str = "sound";

/// One change to the config file.
#[derive(Debug, Clone, PartialEq)]
pub enum ConfigEdit {
    /// Renames a sound entry. A built-in's canonical row shows the
    /// built-in's label, so it has no name to edit.
    SetName {
        target: EntryTarget,
        name: String,
    },
    /// Sets a sound's hotkey; `None` removes the `hotkey` key.
    SetHotkey {
        target: EntryTarget,
        hotkey: Option<String>,
    },
    /// Sets `stop_all_hotkey`; `None` removes the key.
    SetStopAllHotkey(Option<String>),
    /// Sets `master_gain`, clamped to [`MIN_GAIN`, `MAX_GAIN`]; a
    /// non-finite gain is refused.
    SetMasterGain(f32),
    SetMinimizeToTray(bool),
    /// Sets `[mic] enabled`, creating the table if it is missing.
    SetMicEnabled(bool),
    /// Sets `[mic] sound_gain` (the sounds in the call), clamped like
    /// [`ConfigEdit::SetMasterGain`], creating the table if it is missing.
    SetMicSoundGain(f32),
    /// Sets `[mic] mic_gain` (the microphone in the call), clamped like
    /// [`ConfigEdit::SetMasterGain`], creating the table if it is missing.
    SetMicInputGain(f32),
    /// Appends a `[[sound]]` entry.
    AddSound {
        name: String,
        path: String,
    },
    /// Removes a sound entry. A built-in's canonical row cannot be removed.
    RemoveSound {
        target: EntryTarget,
    },
}

/// The sound entry an edit applies to, as the editor saw it. An edit whose
/// target no longer matches the file is refused with
/// [`EditError::TargetChanged`].
#[derive(Debug, Clone, PartialEq)]
pub enum EntryTarget {
    /// A built-in's canonical row: the first entry whose path resolves to
    /// `builtin`, expected at this index with this content, or no entry at
    /// all. The first edit of a built-in with no entry appends one, named
    /// after the built-in's label.
    Canonical {
        builtin: &'static BuiltinSound,
        expected: Option<(usize, RawSound)>,
    },
    /// The entry at `index`, expected to hold `expected`.
    Entry { index: usize, expected: RawSound },
}

/// Why an edit was refused.
#[derive(Debug, Clone, PartialEq)]
pub enum EditError {
    /// The target entry changed since the editor read the file (edited,
    /// moved or removed), or a built-in's first entry moved.
    TargetChanged,
    /// The edit does not apply to a built-in's canonical row (a rename or a
    /// removal).
    BuiltinRow,
    /// The edit carries a gain that is not a number (NaN or infinite).
    GainNotANumber(f32),
    /// The document's `mic` is not a table.
    MicNotATable,
    /// The sound entry at this index is not a table.
    SoundNotATable(usize),
    /// The document's `sound` is not an array of tables.
    SoundsNotAnArray,
    /// The sound entry at this index is not in the file.
    SoundNotInFile(usize),
}

impl EditError {
    /// The error as a UI text.
    pub fn text(&self) -> Text {
        match self {
            EditError::TargetChanged => Text::EditTargetChanged,
            EditError::BuiltinRow => Text::EditBuiltinRow,
            EditError::GainNotANumber(gain) => Text::EditGainNotANumber {
                gain: gain.to_string(),
            },
            EditError::MicNotATable => Text::EditMicNotATable,
            EditError::SoundNotATable(index) => Text::EditSoundNotATable { index: *index },
            EditError::SoundsNotAnArray => Text::EditSoundsNotAnArray,
            EditError::SoundNotInFile(index) => Text::EditSoundNotInFile { index: *index },
        }
    }
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text().render(Lang::En))
    }
}

impl std::error::Error for EditError {}

/// Everything an edit or a reload can fail with. Its `Display` is the
/// English text the logs show (today's `{err:#}` chain); the window renders
/// [`EditFailure::text`] in its language, the io, TOML and path details as
/// they are.
#[derive(Debug, Clone, PartialEq)]
pub enum EditFailure {
    /// The controller refused it without trying.
    Refused(Refusal),
    /// Turning the mic on is refused while the virtual device is absent.
    Mic(MicRefusal),
    /// A step of the update of the config at `path` failed.
    Update { path: PathBuf, step: UpdateStep },
    /// The edit does not apply to the config at `path`.
    Edit { path: PathBuf, error: EditError },
    /// The config file did not load (a reload).
    Load(ConfigLoadError),
}

impl EditFailure {
    /// The failure as a UI text.
    pub fn text(&self) -> Text {
        match self {
            EditFailure::Refused(refusal) => refusal.text(),
            EditFailure::Mic(refusal) => refusal.text(),
            EditFailure::Update { path, step } => step.text(path),
            EditFailure::Edit { path, error } => Text::ConfigUpdateFailed {
                path: path.display().to_string(),
                reason: Box::new(error.text()),
            },
            EditFailure::Load(error) => error.text(),
        }
    }
}

impl fmt::Display for EditFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text().render(Lang::En))
    }
}

impl std::error::Error for EditFailure {}

impl From<Refusal> for EditFailure {
    fn from(refusal: Refusal) -> EditFailure {
        EditFailure::Refused(refusal)
    }
}

impl From<MicRefusal> for EditFailure {
    fn from(refusal: MicRefusal) -> EditFailure {
        EditFailure::Mic(refusal)
    }
}

impl From<ConfigLoadError> for EditFailure {
    fn from(error: ConfigLoadError) -> EditFailure {
        EditFailure::Load(error)
    }
}

/// The config file as one successful edit left it.
#[derive(Debug, Clone, PartialEq)]
pub struct Committed {
    /// The file's new text.
    pub text: String,
    /// The new text, parsed.
    pub raw: RawConfig,
    /// The file the edit was made on, parsed.
    pub before: RawConfig,
}

/// Applies `edit` to the config file at `path` under the config's edit
/// lock: refuses a file that does not parse as a [`RawConfig`] (bytes
/// unchanged), applies the edit with [`apply_edit`] and writes the result
/// atomically. An edit that does not apply is [`EditFailure::Edit`].
pub fn edit_config(path: &Path, edit: ConfigEdit) -> Result<Committed, EditFailure> {
    config::update_config(path, |doc, raw| apply_edit(doc, raw, &edit))
}

/// Applies `edit` to `doc`, whose typed form is `raw`. Changes only the
/// intended key of the intended table: `gain`, unknown keys, comments and
/// decor stay, an unchanged value keeps its exact text, and stored names and
/// path spellings are never rewritten.
pub fn apply_edit(
    doc: &mut DocumentMut,
    raw: &RawConfig,
    edit: &ConfigEdit,
) -> Result<(), EditError> {
    match edit {
        ConfigEdit::SetName { target, name } => {
            if !matches!(target, EntryTarget::Entry { .. }) {
                return Err(EditError::BuiltinRow);
            }
            let index = locate(raw, target)?.ok_or(EditError::TargetChanged)?;
            set_value(entry_mut(doc, index)?, "name", Value::from(name.as_str()));
        }
        ConfigEdit::SetHotkey { target, hotkey } => {
            let index = match (locate(raw, target)?, target, hotkey) {
                (Some(index), _, _) => index,
                // Clearing the hotkey of a built-in with no entry changes nothing.
                (None, _, None) => return Ok(()),
                (None, EntryTarget::Canonical { builtin, .. }, Some(_)) => {
                    append_entry(doc, builtin.label, builtin.path)?
                }
                (None, EntryTarget::Entry { .. }, Some(_)) => return Err(EditError::TargetChanged),
            };
            let entry = entry_mut(doc, index)?;
            match hotkey {
                Some(hotkey) => set_value(entry, "hotkey", Value::from(hotkey.as_str())),
                None => {
                    entry.remove("hotkey");
                }
            }
        }
        ConfigEdit::SetStopAllHotkey(hotkey) => match hotkey {
            Some(hotkey) => set_value(
                doc.as_table_mut(),
                "stop_all_hotkey",
                Value::from(hotkey.as_str()),
            ),
            None => {
                doc.remove("stop_all_hotkey");
            }
        },
        ConfigEdit::SetMasterGain(gain) => {
            set_value(doc.as_table_mut(), "master_gain", gain_value(*gain)?);
        }
        ConfigEdit::SetMinimizeToTray(minimize) => {
            set_value(
                doc.as_table_mut(),
                "minimize_to_tray",
                Value::from(*minimize),
            );
        }
        ConfigEdit::SetMicEnabled(enabled) => set_mic_key(doc, "enabled", Value::from(*enabled))?,
        ConfigEdit::SetMicSoundGain(gain) => set_mic_key(doc, "sound_gain", gain_value(*gain)?)?,
        ConfigEdit::SetMicInputGain(gain) => set_mic_key(doc, "mic_gain", gain_value(*gain)?)?,
        ConfigEdit::AddSound { name, path } => {
            append_entry(doc, name, path)?;
        }
        ConfigEdit::RemoveSound { target } => {
            if !matches!(target, EntryTarget::Entry { .. }) {
                return Err(EditError::BuiltinRow);
            }
            let index = locate(raw, target)?.ok_or(EditError::TargetChanged)?;
            remove_entry(doc, index)?;
        }
    }
    Ok(())
}

/// The index of the entry `target` names in `raw`, checked against what the
/// editor saw; `None` for a built-in that has no entry, as expected.
fn locate(raw: &RawConfig, target: &EntryTarget) -> Result<Option<usize>, EditError> {
    match target {
        EntryTarget::Entry { index, expected } => match raw.sounds.get(*index) {
            Some(current) if same_sound(current, expected) => Ok(Some(*index)),
            _ => Err(EditError::TargetChanged),
        },
        EntryTarget::Canonical { builtin, expected } => {
            let current = first_entry_of(raw, builtin);
            match (current, expected) {
                (None, None) => Ok(None),
                (Some(index), Some((expected_index, expected)))
                    if index == *expected_index && same_sound(&raw.sounds[index], expected) =>
                {
                    Ok(Some(index))
                }
                _ => Err(EditError::TargetChanged),
            }
        }
    }
}

/// The index of the first entry whose path resolves to `builtin`: the one
/// that supplies the built-in's canonical row.
fn first_entry_of(raw: &RawConfig, builtin: &BuiltinSound) -> Option<usize> {
    raw.sounds.iter().position(|sound| {
        matches!(
            SoundSource::resolve(&sound.path, Path::new("")),
            Ok(SoundSource::Builtin(found)) if found == builtin
        )
    })
}

/// Whether two entries are the same, comparing the gain bit for bit so a
/// NaN gain still equals itself.
fn same_sound(a: &RawSound, b: &RawSound) -> bool {
    a.name == b.name
        && a.path == b.path
        && a.hotkey == b.hotkey
        && a.gain.to_bits() == b.gain.to_bits()
}

/// The TOML float for `gain`, clamped to [`MIN_GAIN`, `MAX_GAIN`] and
/// written with the shortest text that reads back as the same `f32` (so 0.8
/// stays `0.8`). Refuses NaN and infinity.
fn gain_value(gain: f32) -> Result<Value, EditError> {
    if !gain.is_finite() {
        return Err(EditError::GainNotANumber(gain));
    }
    let gain = gain.clamp(MIN_GAIN, MAX_GAIN);
    let wide = gain.to_string().parse::<f64>().unwrap_or(f64::from(gain));
    Ok(Value::from(wide))
}

/// Sets `key` to `new` in `table`. A value that already equals `new` keeps
/// its exact text; a changed one keeps its spacing and trailing comment; a
/// missing one is added.
fn set_value(table: &mut dyn TableLike, key: &str, new: Value) {
    match table.get_mut(key).and_then(Item::as_value_mut) {
        Some(value) if same_value(value, &new) => {}
        Some(value) => config::replace_value(value, new),
        None => {
            table.insert(key, Item::Value(new));
        }
    }
}

/// Whether `a` and `b` hold the same string, boolean or number. An integer
/// and a float holding the same number are the same value (`1` and `1.0`).
fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::String(a), Value::String(b)) => a.value() == b.value(),
        (Value::Boolean(a), Value::Boolean(b)) => a.value() == b.value(),
        (Value::Float(a), Value::Float(b)) => a.value().to_bits() == b.value().to_bits(),
        (Value::Integer(a), Value::Float(b)) | (Value::Float(b), Value::Integer(a)) => {
            same_number(*a.value(), *b.value())
        }
        (Value::Integer(a), Value::Integer(b)) => a.value() == b.value(),
        _ => false,
    }
}

/// Whether the integer `int` and the float `float` are the same number.
fn same_number(int: i64, float: f64) -> bool {
    // Both directions: `as` rounds a large integer to the nearest float, and
    // i128 holds every whole float in (and just past) i64's range exactly.
    int as f64 == float && float as i128 == i128::from(int)
}

/// Sets `key` of the `[mic]` table to `value`, creating the table if it is
/// missing and making a table only implied by `[mic.x]` headers explicit.
/// An inline `mic = { … }` is edited in place.
fn set_mic_key(doc: &mut DocumentMut, key: &str, value: Value) -> Result<(), EditError> {
    let mic = doc.entry("mic").or_insert_with(toml_edit::table);
    if let Some(table) = mic.as_table_mut() {
        // A table only implied by `[mic.x]` headers would not print its keys.
        table.set_implicit(false);
    }
    let Some(mic) = mic.as_table_like_mut() else {
        return Err(EditError::MicNotATable);
    };
    set_value(mic, key, value);
    Ok(())
}

/// The sound entry at `index`, a `[[sound]]` table or an inline table.
fn entry_mut(doc: &mut DocumentMut, index: usize) -> Result<&mut dyn TableLike, EditError> {
    let entry: Option<&mut dyn TableLike> = match doc.get_mut(SOUND_KEY) {
        Some(Item::ArrayOfTables(tables)) => tables
            .get_mut(index)
            .map(|table| table as &mut dyn TableLike),
        Some(Item::Value(Value::Array(array))) => array
            .get_mut(index)
            .and_then(Value::as_inline_table_mut)
            .map(|table| table as &mut dyn TableLike),
        _ => None,
    };
    entry.ok_or(EditError::SoundNotATable(index))
}

/// Appends a sound entry with `name` and `path`, after the last one (a new
/// `[[sound]]` array if there is none). Returns its index.
fn append_entry(doc: &mut DocumentMut, name: &str, path: &str) -> Result<usize, EditError> {
    let item = doc
        .entry(SOUND_KEY)
        .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()));
    match item {
        Item::ArrayOfTables(tables) => {
            let mut table = Table::new();
            table.insert("name", toml_edit::value(name));
            table.insert("path", toml_edit::value(path));
            tables.push(table);
            Ok(tables.len() - 1)
        }
        Item::Value(Value::Array(array)) => {
            let mut table = InlineTable::new();
            table.insert("name", Value::from(name));
            table.insert("path", Value::from(path));
            array.push(table);
            Ok(array.len() - 1)
        }
        _ => Err(EditError::SoundsNotAnArray),
    }
}

/// Removes the sound entry at `index` with its own comments. The comment
/// above the first `[[sound]]` table describes the whole list, so removing
/// that table moves it to the next entry, or, if none is left, to the next
/// table in the file (or the end of the file).
fn remove_entry(doc: &mut DocumentMut, index: usize) -> Result<(), EditError> {
    let missing = || EditError::SoundNotInFile(index);
    match doc.get_mut(SOUND_KEY) {
        Some(Item::ArrayOfTables(tables)) => {
            if index >= tables.len() {
                return Err(missing());
            }
            let removed = tables.remove(index);
            if index > 0 {
                return Ok(());
            }
            let section = prefix_of(&removed).to_owned();
            if let Some(first) = tables.get_mut(0) {
                let own = without_leading_blank_lines(prefix_of(first)).to_owned();
                first.decor_mut().set_prefix(section + &own);
            } else {
                doc.remove(SOUND_KEY);
                if !section.trim().is_empty() {
                    keep_list_comment(doc, removed.position().unwrap_or(0), &section);
                }
            }
            Ok(())
        }
        Some(Item::Value(Value::Array(array))) if index < array.len() => {
            array.remove(index);
            Ok(())
        }
        _ => Err(missing()),
    }
}

/// Keeps the list's comment `section` once every entry is gone: in front
/// of the first table printed after `position`, or at the end of the file
/// if none is.
fn keep_list_comment(doc: &mut DocumentMut, position: isize, section: &str) {
    let next = doc
        .as_table_mut()
        .iter_mut()
        .filter_map(|(_, item)| match item {
            Item::Table(table) => Some(table),
            Item::ArrayOfTables(tables) => tables.iter_mut().next(),
            _ => None,
        })
        .filter(|table| table.position().is_some_and(|p| p > position))
        .min_by_key(|table| table.position());
    match next {
        Some(table) => {
            let own = without_leading_blank_lines(prefix_of(table)).to_owned();
            table.decor_mut().set_prefix(section.to_owned() + &own);
        }
        None => {
            let trailing = doc.trailing().as_str().unwrap_or("").to_owned();
            doc.set_trailing(section.to_owned() + &trailing);
        }
    }
}

/// The text before `table`'s header (its comments and blank lines).
fn prefix_of(table: &Table) -> &str {
    table
        .decor()
        .prefix()
        .and_then(RawString::as_str)
        .unwrap_or("")
}

/// `text` from its first line with anything but whitespace on it; empty if
/// it has none.
fn without_leading_blank_lines(text: &str) -> &str {
    let mut rest = text;
    while let Some(end) = rest.find('\n') {
        if !rest[..end].trim().is_empty() {
            return rest;
        }
        rest = &rest[end + 1..];
    }
    if rest.trim().is_empty() { "" } else { rest }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;
    use crate::config::{DEFAULT_CONFIG, parse};
    use crate::test_support::TempDir;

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

    fn set_mic_enabled(path: &Path, enabled: bool) -> Result<Committed, EditFailure> {
        edit_config(path, ConfigEdit::SetMicEnabled(enabled))
    }

    fn builtin(name: &str) -> &'static BuiltinSound {
        config::builtin(name).unwrap()
    }

    /// The entry at `index` as the editor saw it in `raw`.
    fn entry(raw: &RawConfig, index: usize) -> EntryTarget {
        EntryTarget::Entry {
            index,
            expected: raw.sounds[index].clone(),
        }
    }

    /// `builtin`'s canonical row as the editor saw it in `raw`.
    fn canonical(raw: &RawConfig, builtin: &'static BuiltinSound) -> EntryTarget {
        EntryTarget::Canonical {
            builtin,
            expected: first_entry_of(raw, builtin).map(|index| (index, raw.sounds[index].clone())),
        }
    }

    fn hotkey(target: EntryTarget, hotkey: Option<&str>) -> ConfigEdit {
        ConfigEdit::SetHotkey {
            target,
            hotkey: hotkey.map(str::to_owned),
        }
    }

    /// The [`EditError`] behind `err`.
    fn edit_error(err: &EditFailure) -> Option<&EditError> {
        match err {
            EditFailure::Edit { error, .. } => Some(error),
            _ => None,
        }
    }

    const HORN: &str = "master_gain = 0.5\n\n\
                        # Mine.\n[[sound]]\nname = \"Horn\"\npath = \"horn.wav\"\n\n\
                        [mic]\nenabled = false\n";

    #[test]
    fn the_first_edit_of_a_builtin_without_an_entry_appends_one() {
        let dir = TempDir::new("edit-first-builtin");
        let path = write_config(&dir, HORN);
        let raw = parse(HORN).unwrap();
        let bell = builtin("bell");

        let committed =
            edit_config(&path, hotkey(canonical(&raw, bell), Some("Shift+F1"))).unwrap();
        assert_eq!(
            committed.text,
            "master_gain = 0.5\n\n\
             # Mine.\n[[sound]]\nname = \"Horn\"\npath = \"horn.wav\"\n\n\
             [[sound]]\nname = \"Bell\"\npath = \"builtin:bell\"\nhotkey = \"Shift+F1\"\n\n\
             [mic]\nenabled = false\n"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), committed.text);
        assert_eq!(
            committed.raw.sounds[1],
            RawSound {
                name: bell.label.to_string(),
                path: bell.path.to_string(),
                hotkey: Some("Shift+F1".to_string()),
                gain: 1.0,
            }
        );

        // The next edit finds the new entry and changes it in place.
        let committed = edit_config(
            &path,
            hotkey(canonical(&committed.raw, bell), Some("Shift+F2")),
        )
        .unwrap();
        assert_eq!(committed.raw.sounds.len(), 2);
        assert_eq!(committed.raw.sounds[1].hotkey.as_deref(), Some("Shift+F2"));

        // Without any sound entry, the array is created.
        let path = write_config(&dir, "master_gain = 0.5\n");
        let raw = config::load(&path).unwrap();
        let committed =
            edit_config(&path, hotkey(canonical(&raw, bell), Some("Shift+F1"))).unwrap();
        assert_eq!(
            committed.text,
            "master_gain = 0.5\n\n\
             [[sound]]\nname = \"Bell\"\npath = \"builtin:bell\"\nhotkey = \"Shift+F1\"\n"
        );
    }

    #[test]
    fn clearing_a_builtin_hotkey_without_an_entry_changes_nothing() {
        let dir = TempDir::new("edit-clear-nothing");
        let path = write_config(&dir, HORN);
        let raw = parse(HORN).unwrap();
        let committed = edit_config(&path, hotkey(canonical(&raw, builtin("bell")), None)).unwrap();
        assert_eq!(committed.text, HORN);
        assert_eq!(fs::read_to_string(&path).unwrap(), HORN);
    }

    #[test]
    fn clearing_a_hotkey_removes_only_the_hotkey_key() {
        let dir = TempDir::new("edit-clear-hotkey");
        let path = write_config(&dir, DEFAULT_CONFIG);
        let raw = parse(DEFAULT_CONFIG).unwrap();
        let rimshot = canonical(&raw, config::DEFAULT_SOUND);
        assert!(matches!(
            rimshot,
            EntryTarget::Canonical {
                expected: Some((0, _)),
                ..
            }
        ));
        let committed = edit_config(&path, hotkey(rimshot, None)).unwrap();
        assert_eq!(
            committed.text,
            DEFAULT_CONFIG.replace("hotkey = \"CmdOrCtrl+Shift+1\"\n", "")
        );
        assert_eq!(committed.raw.sounds[0].hotkey, None);

        // An entry's gain, unknown keys and comments stay.
        let text = "[[sound]]\nname = \"Horn\" # mine\npath = \"horn.wav\"\n\
                    hotkey = \"Shift+1\" # loud\ngain = 0.5 # quiet\ncolor = \"red\"\n";
        let path = write_config(&dir, text);
        let raw = parse(text).unwrap();
        let committed = edit_config(&path, hotkey(entry(&raw, 0), None)).unwrap();
        assert_eq!(
            committed.text,
            "[[sound]]\nname = \"Horn\" # mine\npath = \"horn.wav\"\n\
             gain = 0.5 # quiet\ncolor = \"red\"\n"
        );
    }

    #[test]
    fn edits_keep_comments_gain_unknown_keys_and_path_spelling() {
        let dir = TempDir::new("edit-keep");
        let text = "# Top.\nextra = 1 # mine\nmaster_gain = 1.0\n\n\
                    # The horn.\n[[sound]]\nname = \"Horn\" # the horn\n\
                    path = \"./sounds/../horn.wav\"\ngain = 0.5 # quiet\ncolor = \"red\"\n\n\
                    [[sound]]\nname = \"My bell\"\npath = \"BUILTIN:Bell\"\n";
        let path = write_config(&dir, text);
        let raw = parse(text).unwrap();

        let rename = ConfigEdit::SetName {
            target: entry(&raw, 0),
            name: "Big horn".to_string(),
        };
        let committed = edit_config(&path, rename).unwrap();
        assert_eq!(committed.text, text.replace("\"Horn\"", "\"Big horn\""));

        let committed =
            edit_config(&path, hotkey(entry(&committed.raw, 0), Some("Alt+H"))).unwrap();
        assert_eq!(
            committed.text,
            text.replace("\"Horn\"", "\"Big horn\"")
                .replace("color = \"red\"\n", "color = \"red\"\nhotkey = \"Alt+H\"\n")
        );
        assert_eq!(committed.raw.sounds[0].gain, 0.5);

        // A built-in's entry keeps its stored name and path spelling.
        let bell = canonical(&committed.raw, builtin("bell"));
        let before = committed.text.clone();
        let committed = edit_config(&path, hotkey(bell, Some("Alt+B"))).unwrap();
        assert_eq!(committed.text, before + "hotkey = \"Alt+B\"\n");
        assert_eq!(committed.raw.sounds[1].name, "My bell");
        assert_eq!(committed.raw.sounds[1].path, "BUILTIN:Bell");
    }

    #[test]
    fn a_document_whose_layout_refuses_the_edit_gives_a_typed_error() {
        let raw = parse(HORN).unwrap();
        let mut mic: DocumentMut = "mic = 1\n".parse().unwrap();
        assert_eq!(
            apply_edit(&mut mic, &raw, &ConfigEdit::SetMicEnabled(true)),
            Err(EditError::MicNotATable)
        );
        let mut sounds: DocumentMut = "sound = 1\n".parse().unwrap();
        assert_eq!(
            apply_edit(
                &mut sounds,
                &raw,
                &ConfigEdit::AddSound {
                    name: "Horn".into(),
                    path: "horn.wav".into()
                }
            ),
            Err(EditError::SoundsNotAnArray)
        );
        // NaN is not equal to itself, so match it.
        assert!(matches!(
            apply_edit(&mut sounds, &raw, &ConfigEdit::SetMasterGain(f32::NAN)),
            Err(EditError::GainNotANumber(gain)) if gain.is_nan()
        ));
        assert_eq!(
            remove_entry(&mut sounds, 0),
            Err(EditError::SoundNotInFile(0))
        );
        let mut horn: DocumentMut = HORN.parse().unwrap();
        assert_eq!(
            remove_entry(&mut horn, 5),
            Err(EditError::SoundNotInFile(5))
        );
        assert!(matches!(
            entry_mut(&mut horn, 5),
            Err(EditError::SoundNotATable(5))
        ));
    }

    #[test]
    fn every_edit_error_renders_in_both_languages() {
        let cases = [
            (
                EditError::TargetChanged,
                "the sound changed in the config file meanwhile; reload the config and try again",
                "звук тем временем изменился в файле конфигурации; перезагрузите конфигурацию и \
                 попробуйте снова",
            ),
            (
                EditError::BuiltinRow,
                "a built-in sound's row cannot be renamed or removed",
                "строку встроенного звука нельзя переименовать или удалить",
            ),
            (
                EditError::GainNotANumber(f32::NAN),
                "the gain NaN is not a number",
                "громкость NaN не является числом",
            ),
            (
                EditError::GainNotANumber(f32::NEG_INFINITY),
                "the gain -inf is not a number",
                "громкость -inf не является числом",
            ),
            (
                EditError::MicNotATable,
                "`mic` is not a table",
                "`mic` не является таблицей",
            ),
            (
                EditError::SoundNotATable(3),
                "sound entry 3 is not a table",
                "запись звука 3 не является таблицей",
            ),
            (
                EditError::SoundsNotAnArray,
                "`sound` is not an array of tables",
                "`sound` не является массивом таблиц",
            ),
            (
                EditError::SoundNotInFile(4),
                "sound entry 4 is not in the file",
                "записи звука 4 нет в файле",
            ),
        ];
        for (error, en, ru) in cases {
            assert_eq!(error.to_string(), en);
            assert_eq!(error.text().render(Lang::Ru), ru);
            let failure = EditFailure::Edit {
                path: PathBuf::from("/cfg/config.toml"),
                error,
            };
            assert_eq!(
                failure.to_string(),
                format!("failed to update config /cfg/config.toml: {en}")
            );
            assert_eq!(
                failure.text().render(Lang::Ru),
                format!("не удалось изменить конфигурацию /cfg/config.toml: {ru}")
            );
        }
    }

    #[test]
    fn apply_edit_changes_the_document_in_memory_or_refuses_without_touching_it() {
        let raw = parse(HORN).unwrap();
        let mut doc: DocumentMut = HORN.parse().unwrap();

        // A stale target and a canonical rename are refused; the document
        // stays as it was.
        let mut stale = raw.clone();
        stale.sounds[0].name = "Old".to_string();
        let rename = |target| ConfigEdit::SetName {
            target,
            name: "Bell".to_string(),
        };
        assert_eq!(
            apply_edit(&mut doc, &raw, &rename(entry(&stale, 0))),
            Err(EditError::TargetChanged)
        );
        assert_eq!(
            apply_edit(&mut doc, &raw, &rename(canonical(&raw, builtin("rimshot")))),
            Err(EditError::BuiltinRow)
        );
        assert_eq!(doc.to_string(), HORN);

        // A current target changes only its key.
        apply_edit(&mut doc, &raw, &rename(entry(&raw, 0))).unwrap();
        assert_eq!(doc.to_string(), HORN.replace("\"Horn\"", "\"Bell\""));
    }

    #[test]
    fn top_level_edits_change_only_their_key() {
        let dir = TempDir::new("edit-top-level");
        let text = "master_gain = 1.0 # loud\nstop_all_hotkey = \"Shift+0\" # stop\n\n\
                    [mic]\nenabled = true\n";
        let path = write_config(&dir, text);

        let committed = edit_config(&path, ConfigEdit::SetMasterGain(0.8)).unwrap();
        assert_eq!(committed.text, text.replace("1.0 # loud", "0.8 # loud"));
        assert_eq!(committed.raw.master_gain, 0.8);
        // The same value keeps its exact text.
        let committed = edit_config(&path, ConfigEdit::SetMasterGain(0.8)).unwrap();
        assert_eq!(committed.text, text.replace("1.0 # loud", "0.8 # loud"));
        assert!(edit_config(&path, ConfigEdit::SetMasterGain(f32::NAN)).is_err());

        let committed = edit_config(
            &path,
            ConfigEdit::SetStopAllHotkey(Some("Alt+0".to_string())),
        )
        .unwrap();
        assert!(
            committed
                .text
                .contains("stop_all_hotkey = \"Alt+0\" # stop\n")
        );
        let committed = edit_config(&path, ConfigEdit::SetStopAllHotkey(None)).unwrap();
        assert_eq!(committed.raw.stop_all_hotkey, None);
        assert!(!committed.text.contains("stop_all_hotkey"));

        let committed = edit_config(&path, ConfigEdit::SetMinimizeToTray(false)).unwrap();
        assert!(!committed.raw.minimize_to_tray);
        assert_eq!(
            committed.text,
            "master_gain = 0.8 # loud\nminimize_to_tray = false\n\n[mic]\nenabled = true\n"
        );
        let committed = edit_config(&path, ConfigEdit::SetMinimizeToTray(true)).unwrap();
        assert!(committed.raw.minimize_to_tray);
        assert!(committed.raw.mic.enabled);
    }

    #[test]
    fn sounds_are_added_and_removed_with_their_comments() {
        let dir = TempDir::new("edit-add-remove");
        let text = "master_gain = 1.0\n\n\
                    # The list.\n[[sound]]\nname = \"Horn\"\npath = \"horn.wav\"\n\n\
                    # The second.\n[[sound]]\nname = \"Drum\"\npath = \"drum.wav\"\n\n\
                    [mic]\nenabled = false\n";
        let path = write_config(&dir, text);

        let add = ConfigEdit::AddSound {
            name: "Gong".to_string(),
            path: "/tmp/gong.wav".to_string(),
        };
        let committed = edit_config(&path, add).unwrap();
        assert_eq!(
            committed.text,
            text.replace(
                "drum.wav\"\n\n",
                "drum.wav\"\n\n[[sound]]\nname = \"Gong\"\npath = \"/tmp/gong.wav\"\n\n"
            )
        );

        // Removing the first keeps the list's comment on the new first entry.
        let remove = ConfigEdit::RemoveSound {
            target: entry(&committed.raw, 0),
        };
        let committed = edit_config(&path, remove).unwrap();
        assert_eq!(
            committed.text,
            "master_gain = 1.0\n\n\
             # The list.\n# The second.\n[[sound]]\nname = \"Drum\"\npath = \"drum.wav\"\n\n\
             [[sound]]\nname = \"Gong\"\npath = \"/tmp/gong.wav\"\n\n\
             [mic]\nenabled = false\n"
        );

        // Removing a later one takes only that entry.
        let remove = ConfigEdit::RemoveSound {
            target: entry(&committed.raw, 1),
        };
        let committed = edit_config(&path, remove).unwrap();
        let names: Vec<&str> = committed
            .raw
            .sounds
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(names, ["Drum"]);

        // Removing the last one keeps the list's comment before `[mic]`.
        let remove = ConfigEdit::RemoveSound {
            target: entry(&committed.raw, 0),
        };
        let committed = edit_config(&path, remove).unwrap();
        assert!(committed.raw.sounds.is_empty());
        assert_eq!(
            committed.text,
            "master_gain = 1.0\n\n# The list.\n# The second.\n[mic]\nenabled = false\n"
        );
    }

    #[test]
    fn inline_sound_arrays_are_edited_in_place() {
        let dir = TempDir::new("edit-inline");
        let text = "sound = [{ name = \"Horn\", path = \"horn.wav\", gain = 0.5 }]\n";
        let path = write_config(&dir, text);
        let raw = parse(text).unwrap();
        let committed = edit_config(&path, hotkey(entry(&raw, 0), Some("Alt+H"))).unwrap();
        assert_eq!(committed.raw.sounds[0].hotkey.as_deref(), Some("Alt+H"));
        assert_eq!(committed.raw.sounds[0].gain, 0.5);
        let add = ConfigEdit::AddSound {
            name: "Drum".to_string(),
            path: "drum.wav".to_string(),
        };
        let committed = edit_config(&path, add).unwrap();
        assert_eq!(committed.raw.sounds.len(), 2);
        let remove = ConfigEdit::RemoveSound {
            target: entry(&committed.raw, 0),
        };
        let committed = edit_config(&path, remove).unwrap();
        assert_eq!(committed.raw.sounds[0].name, "Drum");
    }

    #[test]
    fn an_edit_after_a_concurrent_mic_toggle_keeps_the_toggle() {
        let dir = TempDir::new("edit-after-toggle");
        let path = write_config(&dir, HORN);
        // The editor read the file before the tray toggled the mic.
        let seen = parse(HORN).unwrap();
        set_mic_enabled(&path, true).unwrap();
        let committed = edit_config(&path, hotkey(entry(&seen, 0), Some("Alt+H"))).unwrap();
        assert!(committed.raw.mic.enabled);
        assert_eq!(committed.raw.sounds[0].hotkey.as_deref(), Some("Alt+H"));
        assert_eq!(
            committed.text,
            HORN.replace("horn.wav\"\n", "horn.wav\"\nhotkey = \"Alt+H\"\n")
                .replace("enabled = false", "enabled = true")
        );
    }

    #[test]
    fn a_changed_target_is_refused_and_the_file_stays_untouched() {
        let dir = TempDir::new("edit-target-changed");
        let text = "[[sound]]\nname = \"Horn\"\npath = \"horn.wav\"\n\n\
                    [[sound]]\nname = \"Bell\"\npath = \"builtin:bell\"\n";
        let seen = parse(text).unwrap();
        let bell = builtin("bell");
        let refused = |current: &str, edit: ConfigEdit, expected: EditError| {
            let path = write_config(&dir, current);
            let err = edit_config(&path, edit).unwrap_err();
            assert_eq!(edit_error(&err), Some(&expected), "{err:#}");
            assert_eq!(fs::read_to_string(&path).unwrap(), current);
        };

        // The entry was renamed by hand meanwhile.
        refused(
            &text.replace("\"Horn\"", "\"Horns\""),
            hotkey(entry(&seen, 0), Some("Alt+H")),
            EditError::TargetChanged,
        );
        // The entry is gone.
        refused(
            "[[sound]]\nname = \"Bell\"\npath = \"builtin:bell\"\n",
            hotkey(entry(&seen, 1), Some("Alt+H")),
            EditError::TargetChanged,
        );
        // The built-in's first entry moved (the horn above it was removed).
        refused(
            "[[sound]]\nname = \"Bell\"\npath = \"builtin:bell\"\n",
            hotkey(canonical(&seen, bell), Some("Alt+B")),
            EditError::TargetChanged,
        );
        // The built-in had no entry, and one appeared.
        let no_bell = parse("[[sound]]\nname = \"Horn\"\npath = \"horn.wav\"\n").unwrap();
        refused(
            text,
            hotkey(canonical(&no_bell, bell), Some("Alt+B")),
            EditError::TargetChanged,
        );
        // A built-in's canonical row is never renamed or removed.
        refused(
            text,
            ConfigEdit::SetName {
                target: canonical(&seen, bell),
                name: "Ring".to_string(),
            },
            EditError::BuiltinRow,
        );
        refused(
            text,
            ConfigEdit::RemoveSound {
                target: canonical(&seen, bell),
            },
            EditError::BuiltinRow,
        );
    }

    #[test]
    fn a_file_with_a_wrong_field_type_is_refused() {
        let dir = TempDir::new("edit-wrong-type");
        let text = "master_gain = \"loud\"\n\n[[sound]]\nname = \"Horn\"\npath = \"horn.wav\"\n";
        let path = write_config(&dir, text);
        let target = EntryTarget::Entry {
            index: 0,
            expected: RawSound {
                name: "Horn".to_string(),
                path: "horn.wav".to_string(),
                hotkey: None,
                gain: 1.0,
            },
        };
        for edit in [
            ConfigEdit::SetMicEnabled(true),
            hotkey(target, Some("Alt+H")),
        ] {
            let err = edit_config(&path, edit).unwrap_err();
            let msg = format!("{err:#}");
            assert!(
                msg.contains("config.toml") && msg.contains("master_gain"),
                "{msg}"
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_write_leaves_the_file_unchanged() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new("edit-write-fails");
        let path = write_config(&dir, HORN);
        // The lock file exists; the temp file cannot be created.
        set_mic_enabled(&path, false).unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
        let result = set_mic_enabled(&path, true);
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        let err = result.unwrap_err();
        assert!(
            format!("{err:#}").contains("failed to write config"),
            "{err:#}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), HORN);
        assert_eq!(files_in(&dir), [".config.toml.lock", "config.toml"]);
    }

    #[test]
    fn mic_enabled_flips_only_the_enabled_value_of_the_template() {
        let dir = TempDir::new("config-mic-template");
        let path = write_config(&dir, DEFAULT_CONFIG);
        assert_eq!(DEFAULT_CONFIG.matches("enabled = false").count(), 1);

        set_mic_enabled(&path, true).unwrap();
        let on = fs::read_to_string(&path).unwrap();
        assert_eq!(
            on,
            DEFAULT_CONFIG.replace("enabled = false", "enabled = true")
        );
        assert!(parse(&on).unwrap().mic.enabled);

        set_mic_enabled(&path, false).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), DEFAULT_CONFIG);
        // No temp file is left behind, only the edit lock.
        assert_eq!(files_in(&dir), [".config.toml.lock", "config.toml"]);
    }

    #[test]
    fn mic_enabled_keeps_a_trailing_comment_and_other_mic_keys() {
        let dir = TempDir::new("config-mic-comment");
        let path = write_config(
            &dir,
            "[mic]\nenabled = false # off for now\nmic_gain = 0.5 # quiet\n",
        );
        set_mic_enabled(&path, true).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "[mic]\nenabled = true # off for now\nmic_gain = 0.5 # quiet\n"
        );
    }

    #[test]
    fn mic_enabled_adds_the_table_and_keeps_everything_else() {
        let dir = TempDir::new("config-mic-add");
        let text = "# My sounds.\nmaster_gain = 0.5 # a bit quieter\n\n\
                    # The horn.\n[[sound]]\nname = \"horn\"\npath = \"horn.wav\"\n";
        let path = write_config(&dir, text);
        set_mic_enabled(&path, true).unwrap();
        let updated = fs::read_to_string(&path).unwrap();
        assert!(updated.starts_with(text), "{updated}");
        let raw = parse(&updated).unwrap();
        assert!(raw.mic.enabled);
        assert_eq!(raw.master_gain, 0.5);
        assert_eq!(raw.sounds.len(), 1);
        assert_eq!(raw.sounds[0].name, "horn");

        // A [mic] table without `enabled` gets the key.
        let path = write_config(&dir, "[mic]\nmic_gain = 0.5\n");
        set_mic_enabled(&path, true).unwrap();
        let raw = parse(&fs::read_to_string(&path).unwrap()).unwrap();
        assert!(raw.mic.enabled);
        assert_eq!(raw.mic.mic_gain, 0.5);
    }

    #[test]
    fn mic_enabled_handles_inline_and_implicit_tables() {
        let dir = TempDir::new("config-mic-inline");
        let path = write_config(&dir, "mic = { enabled = false, mic_gain = 0.5 }\n");
        set_mic_enabled(&path, true).unwrap();
        let raw = parse(&fs::read_to_string(&path).unwrap()).unwrap();
        assert!(raw.mic.enabled);
        assert_eq!(raw.mic.mic_gain, 0.5);

        let path = write_config(&dir, "[mic.extra]\nx = 1\n");
        set_mic_enabled(&path, true).unwrap();
        let raw = parse(&fs::read_to_string(&path).unwrap()).unwrap();
        assert!(raw.mic.enabled);
    }

    #[test]
    fn the_master_edit_clamps_and_refuses_non_finite_gains() {
        let dir = TempDir::new("edit-master-clamp");
        let path = write_config(&dir, "master_gain = 1.0 # loud\n");
        let committed = edit_config(&path, ConfigEdit::SetMasterGain(9.0)).unwrap();
        assert_eq!(committed.text, "master_gain = 4.0 # loud\n");
        assert_eq!(committed.raw.master_gain, 4.0);
        let committed = edit_config(&path, ConfigEdit::SetMasterGain(-1.0)).unwrap();
        assert_eq!(committed.text, "master_gain = 0.0 # loud\n");
        assert_eq!(committed.raw.master_gain, 0.0);
        for gain in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let err = edit_config(&path, ConfigEdit::SetMasterGain(gain)).unwrap_err();
            assert!(
                matches!(edit_error(&err), Some(EditError::GainNotANumber(_))),
                "{gain}: {err}"
            );
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                "master_gain = 0.0 # loud\n"
            );
        }
    }

    /// The two `[mic]` gain edits: the key each writes, a constructor and
    /// how to read it back.
    type MicGainEdit = (&'static str, fn(f32) -> ConfigEdit, fn(&RawConfig) -> f32);

    const MIC_GAIN_EDITS: [MicGainEdit; 2] = [
        ("sound_gain", ConfigEdit::SetMicSoundGain, |raw| {
            raw.mic.sound_gain
        }),
        ("mic_gain", ConfigEdit::SetMicInputGain, |raw| {
            raw.mic.mic_gain
        }),
    ];

    #[test]
    fn mic_gain_edits_change_their_key_in_place() {
        let dir = TempDir::new("edit-mic-gain-in-place");
        for (key, edit, read) in MIC_GAIN_EDITS {
            let text = "master_gain = 0.5\n\n# The call.\n[mic]\nenabled = true # on\n\
                        virtual_device = \"BlackHole\"\nsound_gain = 1.0 # sounds\n\
                        mic_gain = 1.0 # voice\nunknown = 3\n";
            let path = write_config(&dir, text);
            let committed = edit_config(&path, edit(0.7)).unwrap();
            let old = format!("{key} = 1.0");
            assert_eq!(
                committed.text,
                text.replace(&old, &format!("{key} = 0.7")),
                "{key}"
            );
            assert_eq!(read(&committed.raw), 0.7, "{key}");
            assert!(committed.raw.mic.enabled, "{key}");
            assert_eq!(
                committed.raw.mic.virtual_device.as_deref(),
                Some("BlackHole")
            );
        }
    }

    #[test]
    fn mic_gain_edits_add_a_missing_key_or_table() {
        let dir = TempDir::new("edit-mic-gain-add");
        for (key, edit, read) in MIC_GAIN_EDITS {
            // A [mic] table without the key gets it; enabled and the device stay.
            let text = "[mic]\nenabled = true\nvirtual_device = \"BlackHole\"\n";
            let path = write_config(&dir, text);
            let committed = edit_config(&path, edit(0.25)).unwrap();
            assert!(
                committed.text.starts_with(text),
                "{key}: {}",
                committed.text
            );
            assert_eq!(read(&committed.raw), 0.25, "{key}");
            assert!(committed.raw.mic.enabled, "{key}");
            assert_eq!(
                committed.raw.mic.virtual_device.as_deref(),
                Some("BlackHole")
            );

            // A file without a [mic] table gets one.
            let text = "# Mine.\nmaster_gain = 0.5 # quiet\n";
            let path = write_config(&dir, text);
            let committed = edit_config(&path, edit(1.5)).unwrap();
            assert!(
                committed.text.starts_with(text),
                "{key}: {}",
                committed.text
            );
            assert_eq!(read(&committed.raw), 1.5, "{key}");
            assert!(!committed.raw.mic.enabled, "{key}");
            assert_eq!(committed.raw.master_gain, 0.5);
        }
    }

    #[test]
    fn mic_gain_edits_clamp_and_refuse_non_finite_gains() {
        let dir = TempDir::new("edit-mic-gain-clamp");
        for (key, edit, read) in MIC_GAIN_EDITS {
            let path = write_config(&dir, "[mic]\nenabled = false\n");
            let committed = edit_config(&path, edit(9.0)).unwrap();
            assert_eq!(read(&committed.raw), 4.0, "{key}");
            assert!(committed.text.contains(&format!("{key} = 4.0\n")), "{key}");
            let committed = edit_config(&path, edit(-1.0)).unwrap();
            assert_eq!(read(&committed.raw), 0.0, "{key}");
            let before = fs::read_to_string(&path).unwrap();
            for gain in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                let err = edit_config(&path, edit(gain)).unwrap_err();
                assert!(
                    matches!(edit_error(&err), Some(EditError::GainNotANumber(_))),
                    "{key} {gain}: {err}"
                );
                assert_eq!(fs::read_to_string(&path).unwrap(), before, "{key} {gain}");
            }
        }
    }

    #[test]
    fn an_integer_gain_equal_to_the_edit_keeps_its_exact_text() {
        let dir = TempDir::new("edit-mic-gain-integer");
        for (key, edit, read) in MIC_GAIN_EDITS {
            let text = format!("[mic]\n{key} = 1 # quiet\n");
            let path = write_config(&dir, &text);
            let committed = edit_config(&path, edit(1.0)).unwrap();
            assert_eq!(committed.text, text, "{key}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text, "{key}");

            let committed = edit_config(&path, edit(0.5)).unwrap();
            assert_eq!(committed.text, format!("[mic]\n{key} = 0.5 # quiet\n"));
            assert_eq!(read(&committed.raw), 0.5, "{key}");
        }
        let path = write_config(&dir, "master_gain = 2 # loud\n");
        let committed = edit_config(&path, ConfigEdit::SetMasterGain(2.0)).unwrap();
        assert_eq!(committed.text, "master_gain = 2 # loud\n");
    }

    #[test]
    fn integers_and_floats_compare_as_numbers() {
        let int = |n: i64| Value::from(n);
        let float = |f: f64| Value::from(f);
        assert!(same_value(&int(1), &float(1.0)));
        assert!(same_value(&float(1.0), &int(1)));
        assert!(same_value(&int(0), &float(0.0)));
        assert!(same_value(&int(2), &int(2)));
        assert!(!same_value(&int(1), &float(1.5)));
        assert!(!same_value(&int(1), &int(2)));
        assert!(!same_value(&int(i64::MAX), &float(i64::MAX as f64)));
        assert!(!same_value(&int(1), &Value::from("1")));
    }

    #[test]
    fn mic_gain_edits_handle_inline_and_implicit_tables() {
        let dir = TempDir::new("edit-mic-gain-tables");
        for (key, edit, read) in MIC_GAIN_EDITS {
            let path = write_config(&dir, "mic = { enabled = true }\n");
            let committed = edit_config(&path, edit(0.7)).unwrap();
            // Still one inline table, with the new key in it.
            assert_eq!(committed.text.lines().count(), 1, "{}", committed.text);
            assert!(committed.text.starts_with("mic = { enabled = true"));
            assert!(committed.text.contains(&format!("{key} = 0.7 }}")));
            assert_eq!(read(&committed.raw), 0.7, "{key}");
            assert!(committed.raw.mic.enabled, "{key}");

            for text in [
                "[mic.extra]\nx = 1\n",
                "[mic]\nenabled = true\n\n[mic.extra]\nx = 1\n",
            ] {
                let path = write_config(&dir, text);
                let committed = edit_config(&path, edit(1.3)).unwrap();
                let raw = parse(&fs::read_to_string(&path).unwrap()).unwrap();
                assert_eq!(read(&raw), 1.3, "{key} in {text:?}");
                assert_eq!(raw, committed.raw);
                let doc: DocumentMut = committed.text.parse().unwrap();
                assert_eq!(
                    doc["mic"]["extra"]["x"].as_integer(),
                    Some(1),
                    "{key} in {text:?}: {}",
                    committed.text
                );
            }
        }
    }

    #[test]
    fn mic_enabled_fails_cleanly_on_a_malformed_file() {
        let dir = TempDir::new("config-mic-malformed");
        for text in ["master_gain = [\n", "mic = 5\n"] {
            let path = write_config(&dir, text);
            let err = set_mic_enabled(&path, true).unwrap_err();
            let msg = format!("{err:#}");
            assert!(msg.contains("config.toml"), "{msg}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
            assert_eq!(files_in(&dir), [".config.toml.lock", "config.toml"]);
        }
    }

    #[cfg(unix)]
    #[test]
    fn mic_enabled_writes_through_a_symlink_and_keeps_the_mode() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = TempDir::new("config-mic-symlink");
        let target = dir.path().join("real.toml");
        fs::write(&target, "master_gain = 0.5\n").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.path().join("config.toml");
        symlink(&target, &link).unwrap();

        set_mic_enabled(&link, true).unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let raw = parse(&fs::read_to_string(&target).unwrap()).unwrap();
        assert!(raw.mic.enabled);
        assert_eq!(raw.master_gain, 0.5);
        let mode = fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn mic_enabled_on_a_missing_file_names_the_path() {
        let dir = TempDir::new("config-mic-missing");
        let path = dir.path().join("missing.toml");
        let err = set_mic_enabled(&path, true).unwrap_err();
        assert!(format!("{err:#}").contains("missing.toml"), "{err:#}");
        assert!(!path.exists());
    }
}
