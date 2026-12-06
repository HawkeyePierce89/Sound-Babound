//! The post-install note, persisted.
//!
//! After an install from the window, the window says how to use the device
//! ("choose CABLE Output as the microphone") while it is there, until the
//! user dismisses it. The install flow arms the note at most once per
//! attempt: as soon as the setup exits with 0 (before the device wait, so a
//! restart of Windows right after the setup cannot lose it), or when the
//! device is found after a non-zero exit (already there at the exit, or
//! showing up within the exit's observation window). A wait or window that
//! runs out arms nothing more. The state lives in the small `ui-state.toml`
//! next to the config (`paths::ui_state_file()`), so the note survives a
//! restart (Windows may need one to finish the install) and a dismissal is
//! remembered. A device that was there before any install from the window
//! shows no note.
//!
//! The note belongs to the platform's own virtual device: the window offers
//! the install only for it (a pattern the config sets itself gets no
//! button). So it never shows while the config names a device of its own,
//! which keeps a note armed for VB-CABLE (say, by a restart that never came)
//! from calling another device installed, also after a restart of the app.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};

use crate::config::DeviceTarget;
use crate::presence::Presence;

/// The key of the note's state in the ui-state file.
const NOTE_KEY: &str = "install_note";

/// Where the post-install note stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NoteState {
    /// No install from the window armed it.
    #[default]
    None,
    /// An install's setup exited with 0, or a non-zero exit's device was
    /// found: the note shows while the device is present.
    Pending,
    /// The user dismissed it.
    Dismissed,
}

impl NoteState {
    fn as_str(self) -> &'static str {
        match self {
            NoteState::None => "none",
            NoteState::Pending => "pending",
            NoteState::Dismissed => "dismissed",
        }
    }

    fn parse(text: &str) -> NoteState {
        match text {
            "pending" => NoteState::Pending,
            "dismissed" => NoteState::Dismissed,
            _ => NoteState::None,
        }
    }
}

/// The note's state and the file it is kept in.
#[derive(Debug)]
pub struct NoteStore {
    /// The ui-state file; `None` keeps the state in memory only.
    path: Option<PathBuf>,
    state: NoteState,
}

impl NoteStore {
    /// Reads the state from `path`. A missing, unreadable or malformed file
    /// reads as [`NoteState::None`].
    pub fn load(path: Option<PathBuf>) -> NoteStore {
        let state = path
            .as_deref()
            .and_then(|path| match fs::read_to_string(path) {
                Ok(text) => Some(text),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                Err(err) => {
                    tracing::debug!("cannot read {}: {err}", path.display());
                    None
                }
            })
            .and_then(|text| text.parse::<toml::Table>().ok())
            .and_then(|table| {
                table
                    .get(NOTE_KEY)
                    .and_then(toml::Value::as_str)
                    .map(NoteState::parse)
            })
            .unwrap_or_default();
        NoteStore { path, state }
    }

    #[cfg(test)]
    pub fn state(&self) -> NoteState {
        self.state
    }

    /// Whether the note shows: armed, the committed `target` is the
    /// platform's own device (the only one an install is for), and it is
    /// there (`presence` is that target's).
    pub fn shows(&self, target: &DeviceTarget, presence: Presence) -> bool {
        self.state == NoteState::Pending && !target.explicit && presence == Presence::Present
    }

    /// The install flow's [`Effect::ArmNote`](super::flow::Effect::ArmNote):
    /// the note shows whenever the device is there from now on.
    pub fn arm(&mut self) -> Result<()> {
        self.set(NoteState::Pending)
    }

    /// The user dismissed the note.
    pub fn dismiss(&mut self) -> Result<()> {
        self.set(NoteState::Dismissed)
    }

    /// Sets the state, then writes it (the state holds for this run even if
    /// the write fails). Other keys of the file are kept.
    fn set(&mut self, state: NoteState) -> Result<()> {
        self.state = state;
        let Some(path) = &self.path else {
            return Ok(());
        };
        let mut table = fs::read_to_string(path)
            .ok()
            .and_then(|text| text.parse::<toml::Table>().ok())
            .unwrap_or_default();
        table.insert(NOTE_KEY.to_owned(), state.as_str().into());
        let text = toml::to_string(&table).context("cannot format the ui state")?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("cannot create {}", parent.display()))?;
        }
        crate::config::replace_file(path, &text)
            .with_context(|| format!("failed to write {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    fn platform_target() -> DeviceTarget {
        DeviceTarget {
            pattern: "CABLE Input".to_owned(),
            prefer: None,
            explicit: false,
        }
    }

    #[test]
    fn a_pending_note_never_shows_for_a_device_the_config_names() {
        let tmp = TempDir::new("note-explicit");
        let (path, mut store) = store_in(&tmp);
        store.arm().unwrap();
        let own = DeviceTarget {
            pattern: "Speakers".to_owned(),
            prefer: None,
            explicit: true,
        };
        assert!(!store.shows(&own, Presence::Present));
        // Not even after a restart of the app; back on the platform's
        // device it shows again.
        let reloaded = NoteStore::load(Some(path));
        assert!(!reloaded.shows(&own, Presence::Present));
        assert!(reloaded.shows(&platform_target(), Presence::Present));
    }

    fn store_in(tmp: &TempDir) -> (PathBuf, NoteStore) {
        let path = tmp.path().join("ui-state.toml");
        (path.clone(), NoteStore::load(Some(path)))
    }

    #[test]
    fn no_note_without_a_pending_state() {
        let tmp = TempDir::new("note-none");
        let (path, store) = store_in(&tmp);
        assert_eq!(store.state(), NoteState::None);
        // A device that was there at startup shows nothing.
        assert!(!store.shows(&platform_target(), Presence::Present));
        assert!(!path.exists(), "loading writes nothing");
    }

    #[test]
    fn a_pending_note_persists_across_a_reload() {
        let tmp = TempDir::new("note-pending");
        let (path, mut store) = store_in(&tmp);
        store.arm().unwrap();
        assert!(store.shows(&platform_target(), Presence::Present));
        assert!(!store.shows(&platform_target(), Presence::Absent));
        assert!(!store.shows(&platform_target(), Presence::Unknown));

        let reloaded = NoteStore::load(Some(path));
        assert_eq!(reloaded.state(), NoteState::Pending);
        assert!(reloaded.shows(&platform_target(), Presence::Present));
    }

    #[test]
    fn a_zero_exit_arms_a_note_that_survives_a_restart() {
        use std::time::Instant;

        use crate::install::flow::{DEVICE_WAIT, Effect, InstallFlow};
        use crate::install::runner::{InstallEvent, Step};

        let tmp = TempDir::new("note-zero-exit");
        let (path, mut store) = store_in(&tmp);
        let now = Instant::now();
        let mut flow = InstallFlow::new();
        flow.config_changed(platform_target(), false);
        flow.presence(Presence::Absent, now);
        let Some(Effect::Run(attempt)) = flow.start(platform_target(), false) else {
            panic!("the install did not start");
        };
        for step in [Step::AwaitingApproval, Step::Installing] {
            assert!(flow.event(InstallEvent { attempt, step }, now).is_empty());
        }
        let effects = flow.event(
            InstallEvent {
                attempt,
                step: Step::Exited(0),
            },
            now,
        );
        assert_eq!(effects, [Effect::ArmNote]);
        for effect in effects {
            if effect == Effect::ArmNote {
                store.arm().unwrap();
            }
        }
        // Windows restarts before the device wait is over: the next run
        // reads the note from the file.
        assert_eq!(flow.next_due(), Some(now + DEVICE_WAIT));
        let reloaded = NoteStore::load(Some(path));
        assert_eq!(reloaded.state(), NoteState::Pending);
        assert!(reloaded.shows(&platform_target(), Presence::Present));
        assert!(!reloaded.shows(&platform_target(), Presence::Absent));
        let own = DeviceTarget {
            explicit: true,
            ..platform_target()
        };
        assert!(!reloaded.shows(&own, Presence::Present));
    }

    #[test]
    fn a_dismissal_is_remembered() {
        let tmp = TempDir::new("note-dismissed");
        let (path, mut store) = store_in(&tmp);
        store.arm().unwrap();
        store.dismiss().unwrap();
        assert!(!store.shows(&platform_target(), Presence::Present));

        let reloaded = NoteStore::load(Some(path.clone()));
        assert_eq!(reloaded.state(), NoteState::Dismissed);
        assert!(!reloaded.shows(&platform_target(), Presence::Present));

        // A later install arms it again.
        let mut again = reloaded;
        again.arm().unwrap();
        assert_eq!(NoteStore::load(Some(path)).state(), NoteState::Pending);
    }

    #[test]
    fn other_keys_are_kept_and_a_malformed_file_reads_as_none() {
        let tmp = TempDir::new("note-keys");
        let path = tmp.path().join("ui-state.toml");
        fs::write(&path, "other = 3\n").unwrap();
        let mut store = NoteStore::load(Some(path.clone()));
        assert_eq!(store.state(), NoteState::None);
        store.arm().unwrap();
        let table: toml::Table = fs::read_to_string(&path).unwrap().parse().unwrap();
        assert_eq!(table["other"].as_integer(), Some(3));
        assert_eq!(table[NOTE_KEY].as_str(), Some("pending"));

        fs::write(&path, "this is [not toml").unwrap();
        assert_eq!(NoteStore::load(Some(path)).state(), NoteState::None);
    }

    #[test]
    fn a_failed_write_keeps_the_state_for_the_run() {
        let tmp = TempDir::new("note-unwritable");
        // A regular file where the directory should be: the write fails.
        let blocker = tmp.path().join("blocker");
        fs::write(&blocker, "").unwrap();
        let mut store = NoteStore::load(Some(blocker.join("ui-state.toml")));
        assert!(store.arm().is_err());
        assert_eq!(store.state(), NoteState::Pending);
        assert!(store.shows(&platform_target(), Presence::Present));
    }

    #[test]
    fn a_malformed_file_is_replaced_by_the_next_write() {
        let tmp = TempDir::new("note-malformed");
        let path = tmp.path().join("ui-state.toml");
        fs::write(&path, "this is [not toml").unwrap();
        let mut store = NoteStore::load(Some(path.clone()));
        store.dismiss().unwrap();
        let table: toml::Table = fs::read_to_string(&path).unwrap().parse().unwrap();
        assert_eq!(table.len(), 1);
        assert_eq!(table[NOTE_KEY].as_str(), Some("dismissed"));
    }

    #[test]
    fn the_directory_is_created_and_no_temp_file_is_left() {
        let tmp = TempDir::new("note-dir");
        let path = tmp.path().join("nested").join("ui-state.toml");
        let mut store = NoteStore::load(Some(path.clone()));
        store.dismiss().unwrap();
        let names: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["ui-state.toml"]);
    }

    #[test]
    fn without_a_path_the_state_holds_in_memory() {
        let mut store = NoteStore::load(None);
        store.arm().unwrap();
        assert!(store.shows(&platform_target(), Presence::Present));
        store.dismiss().unwrap();
        assert!(!store.shows(&platform_target(), Presence::Present));
    }
}
