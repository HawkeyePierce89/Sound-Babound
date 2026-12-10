//! The list of sounds the tray and the main window show, in display order,
//! with the identities ([`SoundId`]) that menu items, hotkeys and rows refer
//! to, and the [`DecodeCache`] that decodes each source once.
//!
//! The list is pure: [`SoundList::compose`] turns a [`ResolvedConfig`] into
//! rows. One canonical row per listed built-in comes first, in registry
//! order, then every other `[[sound]]` entry in file order.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use babound_engine::{LoadError, Sound};

use crate::config::{self, BuiltinSound, HotkeyOutcome, ResolveError, ResolvedConfig, SoundSource};
use crate::text::Text;

/// The identity of one row of the sound list. Ids are never reused: a
/// removed row's id is retired, and a reload allocates fresh ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SoundId(pub u64);

impl fmt::Display for SoundId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Hands out [`SoundId`]s, each once. The board owns one for its lifetime,
/// across rebuilds and reloads.
#[derive(Debug, Default)]
pub struct IdCounter {
    next: u64,
}

impl IdCounter {
    /// A fresh id.
    pub fn next_id(&mut self) -> SoundId {
        let id = SoundId(self.next);
        self.next += 1;
        id
    }

    /// The counter of a reloaded board: it continues this one, so the ids
    /// of the reloaded list never repeat an id handed out before.
    pub fn continued(&self) -> IdCounter {
        IdCounter { next: self.next }
    }
}

/// How the `[[sound]]` entries changed between the list a rebuild starts
/// from and the config it rebuilds for. It decides which rows keep their
/// ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListChange {
    /// No entry was added or removed (a name, hotkey, gain or mic edit, or
    /// the first edit of a built-in, which appends its entry): every row
    /// keeps its id.
    Metadata,
    /// One entry was appended; it gets a new id, unless it backs a
    /// canonical row that had no entry.
    Added,
    /// The entry at this file index was removed: its row's id is retired,
    /// and every other row keeps its id.
    Removed(usize),
}

impl ListChange {
    /// Where an entry of the old file is in the new one, `None` if it was
    /// removed.
    fn new_index(self, old: usize) -> Option<usize> {
        match self {
            ListChange::Metadata | ListChange::Added => Some(old),
            ListChange::Removed(removed) if old == removed => None,
            ListChange::Removed(removed) if old > removed => Some(old - 1),
            ListChange::Removed(_) => Some(old),
        }
    }
}

/// What makes a row the same row across a rebuild.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum RowKey {
    /// A canonical row, by built-in name.
    Canonical(&'static str),
    /// Any other row, by its entry's file index.
    Entry(usize),
}

/// One row of the sound list.
#[derive(Debug, Clone, PartialEq)]
pub struct SoundRow {
    pub id: SoundId,
    /// The built-in's label for a canonical row, the stored name otherwise.
    pub name: String,
    /// The built-in a canonical row stands for; `None` for every other row.
    pub canonical: Option<&'static BuiltinSound>,
    /// The index of the `[[sound]]` entry behind the row; `None` for a
    /// canonical row whose built-in has no entry.
    pub entry: Option<usize>,
    /// `Err(reason)` when the entry's path does not resolve.
    pub source: Result<SoundSource, ResolveError>,
    pub hotkey: HotkeyOutcome,
    pub gain: f32,
}

impl SoundRow {
    /// Whether the window offers to remove the row: canonical rows always
    /// stay.
    #[cfg(test)]
    pub fn removable(&self) -> bool {
        self.canonical.is_none()
    }

    /// `None` only for a row that is neither canonical nor has an entry,
    /// which [`SoundList::compose`] never makes.
    fn key(&self) -> Option<RowKey> {
        match self.canonical {
            Some(builtin) => Some(RowKey::Canonical(builtin.name)),
            None => self.entry.map(RowKey::Entry),
        }
    }
}

/// The sounds in display order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SoundList {
    rows: Vec<SoundRow>,
}

impl SoundList {
    /// Composes the list of `resolved` with fresh ids from `ids`.
    ///
    /// - One canonical row per listed built-in ([`config::listed_builtins`]),
    ///   in registry order, showing the built-in's label. The first entry
    ///   that resolves to the built-in supplies the hotkey, the gain and the
    ///   file index; a built-in with no entry has no hotkey and gain 1.0.
    /// - Then every other entry in file order, under its stored name:
    ///   `builtin:demo` entries, later entries for a built-in that already
    ///   has its canonical row, user files and entries that do not resolve.
    pub fn compose(resolved: &ResolvedConfig, ids: &mut IdCounter) -> SoundList {
        SoundList::compose_with(resolved, |_| ids.next_id())
    }

    /// Composes the list of `resolved`, which differs from the config of
    /// `self` by `change`, keeping the id of every row that is still there
    /// and giving a new row a fresh id from `ids`.
    pub fn recompose(
        &self,
        resolved: &ResolvedConfig,
        change: ListChange,
        ids: &mut IdCounter,
    ) -> SoundList {
        let kept: HashMap<RowKey, SoundId> = self
            .rows
            .iter()
            .filter_map(|row| {
                let key = match row.key()? {
                    RowKey::Entry(index) => RowKey::Entry(change.new_index(index)?),
                    canonical => canonical,
                };
                Some((key, row.id))
            })
            .collect();
        SoundList::compose_with(resolved, |key| {
            kept.get(&key).copied().unwrap_or_else(|| ids.next_id())
        })
    }

    fn compose_with(
        resolved: &ResolvedConfig,
        mut id_for: impl FnMut(RowKey) -> SoundId,
    ) -> SoundList {
        let mut backing = HashSet::new();
        let mut rows = Vec::with_capacity(config::listed_builtins().len() + resolved.sounds.len());
        for builtin in config::listed_builtins() {
            let entry = resolved
                .sounds
                .iter()
                .find(|sound| sound.source == Ok(SoundSource::Builtin(builtin)));
            if let Some(entry) = entry {
                backing.insert(entry.index);
            }
            rows.push(SoundRow {
                id: id_for(RowKey::Canonical(builtin.name)),
                name: builtin.label.to_owned(),
                canonical: Some(builtin),
                entry: entry.map(|entry| entry.index),
                source: Ok(SoundSource::Builtin(builtin)),
                hotkey: entry.map_or(HotkeyOutcome::None, |entry| entry.hotkey),
                gain: entry.map_or(1.0, |entry| entry.gain),
            });
        }
        for sound in &resolved.sounds {
            if backing.contains(&sound.index) {
                continue;
            }
            rows.push(SoundRow {
                id: id_for(RowKey::Entry(sound.index)),
                name: sound.name.clone(),
                canonical: None,
                entry: Some(sound.index),
                source: sound.source.clone(),
                hotkey: sound.hotkey,
                gain: sound.gain,
            });
        }
        SoundList { rows }
    }

    /// The rows in display order.
    pub fn rows(&self) -> &[SoundRow] {
        &self.rows
    }
}

/// Why a sound cannot play: its path does not resolve, or its source does
/// not decode. Its `Display` is the English text the logs show; the window
/// renders [`Unplayable::text`] in its language.
#[derive(Debug, Clone)]
pub enum Unplayable {
    Resolve(ResolveError),
    /// Shared with the decode cache, which keeps every failure.
    Load(Arc<LoadError>),
}

impl Unplayable {
    /// The reason as a UI text: the engine's layer is translated, the
    /// label and the io or decoder detail are shown as they are.
    pub fn text(&self) -> Text {
        match self {
            Unplayable::Resolve(err) => err.text(),
            Unplayable::Load(err) => load_error_text(err),
        }
    }
}

/// A decode failure as a UI text.
fn load_error_text(err: &LoadError) -> Text {
    let label = err.label().to_owned();
    match err {
        LoadError::Io { source, .. } => Text::SoundCannotRead {
            label,
            detail: source.to_string(),
        },
        LoadError::Unsupported { reason, .. } => Text::SoundUnsupported {
            label,
            reason: reason.clone(),
        },
        LoadError::NoAudioTrack { .. } => Text::SoundNoAudioTrack { label },
        LoadError::Decode { reason, .. } => Text::SoundDecodeError {
            label,
            reason: reason.clone(),
        },
        LoadError::Empty { .. } => Text::SoundNoFrames { label },
    }
}

impl fmt::Display for Unplayable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unplayable::Resolve(err) => err.fmt(f),
            Unplayable::Load(err) => err.fmt(f),
        }
    }
}

/// Two reasons are the same when they read the same: a decode failure is
/// not comparable otherwise (it holds an io error).
impl PartialEq for Unplayable {
    fn eq(&self, other: &Unplayable) -> bool {
        match (self, other) {
            (Unplayable::Resolve(a), Unplayable::Resolve(b)) => a == b,
            (Unplayable::Load(a), Unplayable::Load(b)) => {
                Arc::ptr_eq(a, b) || a.to_string() == b.to_string()
            }
            _ => false,
        }
    }
}

impl Eq for Unplayable {}

/// Decoded sounds keyed by their resolved source, failures included, so a
/// rebuild decodes only sources it has not seen. A reload starts with an
/// empty cache, so changed files are read again.
#[derive(Debug, Default)]
pub struct DecodeCache {
    sounds: HashMap<SoundSource, Result<Sound, Arc<LoadError>>>,
    /// How many decodes ran, for the tests.
    #[cfg(test)]
    decodes: usize,
}

impl DecodeCache {
    /// The decoded sound of `source`, decoding it on the first request, or
    /// why it cannot be decoded. `name` is only for the log.
    pub fn get(&mut self, source: &SoundSource, name: &str) -> Result<Sound, Arc<LoadError>> {
        if let Some(cached) = self.sounds.get(source) {
            return cached.clone();
        }
        #[cfg(test)]
        {
            self.decodes += 1;
        }
        let decoded = match source.load() {
            Ok(sound) => {
                tracing::debug!(name, frames = sound.frames(), "sound decoded");
                Ok(sound)
            }
            Err(err) => {
                tracing::warn!(name, "{err}; the sound cannot play");
                Err(Arc::new(err))
            }
        };
        self.sounds.insert(source.clone(), decoded.clone());
        decoded
    }

    /// Drops every cached source no row of `list` uses any more.
    pub fn retain_used(&mut self, list: &SoundList) {
        let used: HashSet<&SoundSource> = list
            .rows()
            .iter()
            .filter_map(|row| row.source.as_ref().ok())
            .collect();
        self.sounds.retain(|source, _| used.contains(source));
    }

    #[cfg(test)]
    pub fn decodes(&self) -> usize {
        self.decodes
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::config::{BUILTIN_SOUNDS, DEFAULT_CONFIG, DEMO, HotkeyOwner, RawConfig, builtin};
    use crate::hotkeys::{self, parse_hotkey};
    use crate::lang::Lang;

    fn list_of(text: &str) -> SoundList {
        let raw = config::parse(text).unwrap();
        let (resolved, _) = hotkeys::resolve(&raw, Path::new("/cfg"));
        SoundList::compose(&resolved, &mut IdCounter::default())
    }

    fn resolved_of(text: &str) -> ResolvedConfig {
        hotkeys::resolve(&config::parse(text).unwrap(), Path::new("/cfg")).0
    }

    fn names(list: &SoundList) -> Vec<&str> {
        list.rows().iter().map(|row| row.name.as_str()).collect()
    }

    fn labels() -> Vec<&'static str> {
        config::listed_builtins()
            .iter()
            .map(|builtin| builtin.label)
            .collect()
    }

    fn ids(list: &SoundList) -> Vec<SoundId> {
        list.rows().iter().map(|row| row.id).collect()
    }

    #[test]
    fn the_listed_builtins_are_the_registry_without_the_demo() {
        assert_eq!(config::listed_builtins(), &BUILTIN_SOUNDS[1..]);
        assert!(!config::listed_builtins().contains(DEMO));
        assert_eq!(config::listed_builtins()[0].label, "Rimshot");
    }

    #[test]
    fn no_file_lists_every_builtin_without_an_entry() {
        let list = SoundList::compose(
            &hotkeys::resolve(&RawConfig::default(), Path::new("/cfg")).0,
            &mut IdCounter::default(),
        );
        assert_eq!(names(&list), labels());
        for row in list.rows() {
            assert!(row.canonical.is_some());
            assert!(!row.removable());
            assert_eq!(row.entry, None);
            assert_eq!(row.hotkey, HotkeyOutcome::None);
            assert_eq!(row.gain, 1.0);
            assert!(row.source.is_ok());
        }
        assert_eq!(ids(&list), (0..12).map(SoundId).collect::<Vec<_>>());
    }

    #[test]
    fn the_new_template_backs_every_canonical_row_in_order() {
        let list = list_of(DEFAULT_CONFIG);
        assert_eq!(names(&list), labels());
        for (index, row) in list.rows().iter().enumerate() {
            assert_eq!(row.entry, Some(index));
            assert!(row.canonical.is_some());
        }
        assert_eq!(
            list.rows()[0].hotkey,
            HotkeyOutcome::Claimed(parse_hotkey("CmdOrCtrl+Shift+1").unwrap())
        );
        assert!(
            list.rows()[1..]
                .iter()
                .all(|row| row.hotkey == HotkeyOutcome::None)
        );
    }

    #[test]
    fn an_old_demo_only_file_lists_the_builtins_then_the_demo() {
        let list = list_of(
            "[[sound]]\nname = \"Demo\"\npath = \"builtin:demo\"\nhotkey = \"Ctrl+Shift+1\"\n",
        );
        assert_eq!(list.rows().len(), 13);
        assert_eq!(names(&list)[..12], labels()[..]);
        let demo = &list.rows()[12];
        assert_eq!(demo.name, "Demo");
        assert_eq!(demo.canonical, None);
        assert!(demo.removable());
        assert_eq!(demo.entry, Some(0));
        assert_eq!(demo.source, Ok(SoundSource::Builtin(DEMO)));
        assert_eq!(
            demo.hotkey,
            HotkeyOutcome::Claimed(parse_hotkey("Ctrl+Shift+1").unwrap())
        );
    }

    #[test]
    fn a_renamed_demo_entry_keeps_its_stored_name() {
        let list = list_of("[[sound]]\nname = \"My chime\"\npath = \"BUILTIN:Demo\"\n");
        assert_eq!(list.rows()[12].name, "My chime");
        assert_eq!(list.rows()[12].source, Ok(SoundSource::Builtin(DEMO)));
    }

    #[test]
    fn the_first_entry_of_a_builtin_backs_its_row_and_later_ones_follow() {
        let list = list_of(
            "[[sound]]\nname = \"Mine\"\npath = \"mine.wav\"\n\
             [[sound]]\nname = \"Horn A\"\npath = \"builtin:AirHorn\"\nhotkey = \"Ctrl+1\"\ngain = 0.5\n\
             [[sound]]\nname = \"Horn B\"\npath = \"BUILTIN:airhorn\"\nhotkey = \"Ctrl+2\"\ngain = 2.0\n",
        );
        let airhorn = builtin("airhorn").unwrap();
        let canonical = list
            .rows()
            .iter()
            .find(|row| row.canonical == Some(airhorn))
            .unwrap();
        assert_eq!(canonical.name, "Air horn");
        assert_eq!(canonical.entry, Some(1));
        assert_eq!(canonical.gain, 0.5);
        assert_eq!(
            canonical.hotkey,
            HotkeyOutcome::Claimed(parse_hotkey("Ctrl+1").unwrap())
        );

        assert_eq!(list.rows().len(), 14);
        let rest: Vec<_> = list.rows()[12..]
            .iter()
            .map(|row| (row.name.as_str(), row.entry, row.gain))
            .collect();
        assert_eq!(rest, [("Mine", Some(0), 1.0), ("Horn B", Some(2), 2.0)]);
        assert_eq!(list.rows()[13].source, Ok(SoundSource::Builtin(airhorn)));
        assert_eq!(
            list.rows()[13].hotkey,
            HotkeyOutcome::Claimed(parse_hotkey("Ctrl+2").unwrap())
        );
    }

    #[test]
    fn an_unknown_builtin_is_listed_with_its_reason() {
        let list = list_of(
            "[[sound]]\nname = \"Gone\"\npath = \"builtin:nope\"\nhotkey = \"Ctrl+1\"\n\
             [[sound]]\nname = \"Later\"\npath = \"builtin:demo\"\nhotkey = \"Ctrl+1\"\n",
        );
        let gone = &list.rows()[12];
        assert_eq!(gone.name, "Gone");
        assert!(gone.removable());
        assert!(
            gone.source
                .as_ref()
                .unwrap_err()
                .to_string()
                .contains("builtin:nope")
        );
        assert_eq!(gone.hotkey, HotkeyOutcome::None);
        assert_eq!(
            list.rows()[13].hotkey,
            HotkeyOutcome::Claimed(parse_hotkey("Ctrl+1").unwrap())
        );
    }

    #[test]
    fn a_missing_file_is_listed_under_its_name() {
        let list = list_of(
            "[[sound]]\nname = \"Missing\"\npath = \"missing.wav\"\nhotkey = \"Ctrl+1\"\n\
             [[sound]]\nname = \"Later\"\npath = \"builtin:demo\"\nhotkey = \"Ctrl+1\"\n",
        );
        let missing = &list.rows()[12];
        assert_eq!(missing.name, "Missing");
        assert_eq!(
            missing.source,
            Ok(SoundSource::File(Path::new("/cfg").join("missing.wav")))
        );
        // Resolution does not decode, so the missing file keeps its claim.
        assert_eq!(
            missing.hotkey,
            HotkeyOutcome::Claimed(parse_hotkey("Ctrl+1").unwrap())
        );
        assert_eq!(
            list.rows()[13].hotkey,
            HotkeyOutcome::Duplicate {
                owner: HotkeyOwner::Sound(0)
            }
        );
    }

    const THREE_FILES: &str = "[[sound]]\nname = \"a\"\npath = \"a.wav\"\n\
         [[sound]]\nname = \"Rim\"\npath = \"builtin:rimshot\"\n\
         [[sound]]\nname = \"b\"\npath = \"b.wav\"\n\
         [[sound]]\nname = \"c\"\npath = \"c.wav\"\n";

    #[test]
    fn a_metadata_edit_keeps_every_id() {
        let mut counter = IdCounter::default();
        let before = SoundList::compose(&resolved_of(THREE_FILES), &mut counter);
        let edited = THREE_FILES
            .replace("name = \"b\"", "name = \"bee\"")
            .replace("name = \"Rim\"", "name = \"Rim\"\nhotkey = \"Ctrl+9\"");
        let after = before.recompose(&resolved_of(&edited), ListChange::Metadata, &mut counter);
        assert_eq!(ids(&after), ids(&before));
        assert!(names(&after).contains(&"bee"));
        assert_eq!(counter.next_id(), SoundId(15));
    }

    #[test]
    fn the_first_edit_of_a_builtin_keeps_its_canonical_id() {
        let mut counter = IdCounter::default();
        let before = SoundList::compose(&resolved_of(""), &mut counter);
        let after = before.recompose(
            &resolved_of("[[sound]]\nname = \"Bell\"\npath = \"builtin:bell\"\nhotkey = \"F5\"\n"),
            ListChange::Metadata,
            &mut counter,
        );
        assert_eq!(ids(&after), ids(&before));
        let bell = after.rows().iter().find(|row| row.name == "Bell").unwrap();
        assert_eq!(bell.entry, Some(0));
    }

    #[test]
    fn a_removal_retires_one_id_and_keeps_the_others() {
        let mut counter = IdCounter::default();
        let before = SoundList::compose(&resolved_of(THREE_FILES), &mut counter);
        let by_name = |list: &SoundList, name: &str| {
            list.rows()
                .iter()
                .find(|row| row.name == name)
                .map(|row| row.id)
        };
        // Remove "b" (entry 2).
        let removed = THREE_FILES.replace("[[sound]]\nname = \"b\"\npath = \"b.wav\"\n", "");
        let after = before.recompose(&resolved_of(&removed), ListChange::Removed(2), &mut counter);
        assert_eq!(after.rows().len(), before.rows().len() - 1);
        assert_eq!(by_name(&after, "b"), None);
        for name in ["a", "c", "Rimshot", "Bell"] {
            assert_eq!(by_name(&after, name), by_name(&before, name), "{name}");
        }
        let retired = by_name(&before, "b").unwrap();
        assert!(!ids(&after).contains(&retired));
    }

    #[test]
    fn an_added_entry_gets_a_new_id() {
        let mut counter = IdCounter::default();
        let before = SoundList::compose(&resolved_of(THREE_FILES), &mut counter);
        let added = format!("{THREE_FILES}[[sound]]\nname = \"d\"\npath = \"d.wav\"\n");
        let after = before.recompose(&resolved_of(&added), ListChange::Added, &mut counter);
        assert_eq!(ids(&after)[..before.rows().len()], ids(&before)[..]);
        let new = after.rows().last().unwrap();
        assert_eq!(new.name, "d");
        assert!(!ids(&before).contains(&new.id));
    }

    #[test]
    fn a_continued_counter_never_repeats_an_id() {
        let mut counter = IdCounter::default();
        let before = SoundList::compose(&resolved_of(THREE_FILES), &mut counter);
        let mut reloaded = counter.continued();
        let after = SoundList::compose(&resolved_of(THREE_FILES), &mut reloaded);
        assert_eq!(names(&after), names(&before));
        assert!(ids(&after).iter().all(|id| !ids(&before).contains(id)));
    }

    #[test]
    fn the_decode_cache_decodes_each_source_once() {
        let mut cache = DecodeCache::default();
        let rimshot = SoundSource::Builtin(config::DEFAULT_SOUND);
        let first = cache.get(&rimshot, "Rimshot").unwrap();
        let second = cache.get(&rimshot, "Rimshot").unwrap();
        assert_eq!(first.label(), second.label());
        let missing = SoundSource::File(Path::new("/nonexistent/sb/missing.wav").into());
        assert!(cache.get(&missing, "Missing").is_err());
        assert!(cache.get(&missing, "Missing").is_err());
        assert_eq!(cache.decodes(), 2);

        // Only the sources a list still uses stay cached.
        let list = list_of("");
        cache.retain_used(&list);
        assert!(cache.get(&rimshot, "Rimshot").is_ok());
        assert!(cache.get(&missing, "Missing").is_err());
        assert_eq!(cache.decodes(), 3);
    }

    #[test]
    fn every_decode_failure_reads_as_today_and_translates_only_its_layer() {
        let io = || std::io::Error::new(std::io::ErrorKind::NotFound, "gone");
        let label = || "a.wav".to_owned();
        let cases = [
            (
                LoadError::Io {
                    label: label(),
                    source: io(),
                },
                "a.wav: cannot read: gone",
                "a.wav: не удалось прочитать: gone",
            ),
            (
                LoadError::Unsupported {
                    label: label(),
                    reason: "odd".to_owned(),
                },
                "a.wav: unsupported format: odd",
                "a.wav: неподдерживаемый формат: odd",
            ),
            (
                LoadError::NoAudioTrack { label: label() },
                "a.wav: no audio track",
                "a.wav: нет звуковой дорожки",
            ),
            (
                LoadError::Decode {
                    label: label(),
                    reason: "bad frame".to_owned(),
                },
                "a.wav: decode error: bad frame",
                "a.wav: ошибка декодирования: bad frame",
            ),
            (
                LoadError::Empty { label: label() },
                "a.wav: no audio frames",
                "a.wav: нет звуковых кадров",
            ),
        ];
        for (err, en, ru) in cases {
            // The engine's own text is unchanged, and the log's is it.
            assert_eq!(err.to_string(), en);
            let reason = Unplayable::Load(Arc::new(err));
            assert_eq!(reason.to_string(), en);
            assert_eq!(reason.text().render(Lang::En), en);
            assert_eq!(reason.text().render(Lang::Ru), ru);
        }
        let empty = Unplayable::Resolve(ResolveError::EmptyPath);
        assert_eq!(empty.to_string(), "path is empty");
        assert_eq!(empty.text().render(Lang::Ru), "путь пуст");
    }

    #[test]
    fn two_reasons_are_equal_when_they_read_the_same() {
        let empty = || LoadError::Empty {
            label: "a.wav".to_owned(),
        };
        let shared = Arc::new(empty());
        assert_eq!(
            Unplayable::Load(Arc::clone(&shared)),
            Unplayable::Load(shared)
        );
        assert_eq!(
            Unplayable::Load(Arc::new(empty())),
            Unplayable::Load(Arc::new(empty()))
        );
        assert_ne!(
            Unplayable::Load(Arc::new(empty())),
            Unplayable::Load(Arc::new(LoadError::NoAudioTrack {
                label: "a.wav".to_owned()
            }))
        );
        assert_ne!(
            Unplayable::Load(Arc::new(empty())),
            Unplayable::Resolve(ResolveError::EmptyPath)
        );
    }

    #[test]
    fn the_decode_warning_reads_as_today() {
        let missing = Path::new("/nonexistent/sb/missing.wav");
        let io = std::fs::File::open(missing).unwrap_err();
        let mut cache = DecodeCache::default();
        let logs = crate::test_support::capture_logs(|| {
            let source = SoundSource::File(missing.into());
            assert!(cache.get(&source, "Missing").is_err());
        });
        assert_eq!(
            logs,
            [format!(
                "WARN /nonexistent/sb/missing.wav: cannot read: {io}; the sound cannot play \
                 name=\"Missing\""
            )]
        );
    }
}
