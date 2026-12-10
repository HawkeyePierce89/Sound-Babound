//! The tray menu as plain data, and the mic indicator. Pure.
//!
//! [`TrayModel`] is the whole tray menu, built from the committed board and
//! the mic status line's text. A [`TrayHost`] (the tray of each shell)
//! applies it to its menu. [`mic_indicator`] is the main window's compact
//! mic state, fed by the same live status as the tray's status line
//! ([`tray_mic_status`]).

use babound_engine::{CaptureStatus, MicStatus};

use crate::actions::{
    self, ActionMap, MENU_OPEN, MENU_OPEN_CONFIG, MENU_QUIT, MENU_RELOAD, MENU_STOP_ALL,
    MENU_TOGGLE_MIC,
};
use crate::lang::Lang;
use crate::presence::MicToggle;
use crate::text::Text;
use crate::virtual_mic::DeviceWait;

/// One clickable or informational menu item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayItem {
    /// The menu id a click reports; `None` for an item that only informs
    /// (the mic status line, the empty-list placeholder).
    pub id: Option<String>,
    pub text: String,
    pub enabled: bool,
}

impl TrayItem {
    fn action(id: &str, text: String, enabled: bool) -> TrayItem {
        TrayItem {
            id: Some(id.to_owned()),
            text,
            enabled,
        }
    }

    fn info(text: String) -> TrayItem {
        TrayItem {
            id: None,
            text,
            enabled: false,
        }
    }
}

/// An entry of the tray menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayEntry {
    Item(TrayItem),
    Separator,
}

/// The tray menu, top to bottom: the mic status line and the mic toggle,
/// "Open Sound-Babound", the sounds in display order, then Stop all, Reload
/// config, Open config folder and Quit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrayModel {
    pub entries: Vec<TrayEntry>,
}

impl TrayModel {
    /// The menu for the board `map`, its fixed texts in `lang`. `mic_status`
    /// is the status line's text, already in `lang` (see
    /// [`MicStatusLine::label`]); `config_broken` disables the mic toggle,
    /// since an edit of a file that does not load is refused, and so does a
    /// `toggle` that refuses turning the mic on (the virtual device is
    /// absent), which also says so in the item's text. A sound that cannot
    /// play is listed disabled; sound names are shown as they are.
    pub fn new(
        map: &ActionMap,
        mic_status: &str,
        config_broken: bool,
        toggle: MicToggle,
        lang: Lang,
    ) -> TrayModel {
        let toggle_text = if toggle.allowed {
            actions::mic_toggle_label(map.mic().enabled)
        } else {
            Text::MicToggleRefused
        };
        let mut entries = vec![
            TrayEntry::Item(TrayItem::info(mic_status.to_owned())),
            TrayEntry::Item(TrayItem::action(
                MENU_TOGGLE_MIC,
                toggle_text.render(lang),
                !config_broken && toggle.allowed,
            )),
            TrayEntry::Separator,
            TrayEntry::Item(TrayItem::action(
                MENU_OPEN,
                Text::TrayOpen.render(lang),
                true,
            )),
            TrayEntry::Separator,
        ];
        if map.sound_items().is_empty() {
            entries.push(TrayEntry::Item(TrayItem::info(
                Text::TrayNoSounds.render(lang),
            )));
        }
        entries.extend(map.sound_items().iter().map(|item| {
            TrayEntry::Item(TrayItem::action(
                &item.menu_id,
                item.label.clone(),
                item.unplayable.is_none(),
            ))
        }));
        entries.push(TrayEntry::Separator);
        for (id, text) in [
            (MENU_STOP_ALL, Text::TrayStopAll),
            (MENU_RELOAD, Text::TrayReload),
            (MENU_OPEN_CONFIG, Text::TrayOpenConfigFolder),
        ] {
            entries.push(TrayEntry::Item(TrayItem::action(
                id,
                text.render(lang),
                true,
            )));
        }
        entries.push(TrayEntry::Separator);
        entries.push(TrayEntry::Item(TrayItem::action(
            MENU_QUIT,
            Text::TrayQuit.render(lang),
            true,
        )));
        TrayModel { entries }
    }

    /// Whether `other` has the same entries with the same ids in the same
    /// order, so a host can update texts and enabled states in place
    /// instead of building a new menu.
    pub fn same_shape(&self, other: &TrayModel) -> bool {
        self.entries.len() == other.entries.len()
            && self
                .entries
                .iter()
                .zip(&other.entries)
                .all(|pair| match pair {
                    (TrayEntry::Separator, TrayEntry::Separator) => true,
                    (TrayEntry::Item(a), TrayEntry::Item(b)) => a.id == b.id,
                    _ => false,
                })
    }
}

/// A tray that shows a [`TrayModel`]: each shell's tray icon implements it.
pub trait TrayHost {
    /// Makes the menu show `model`. A failure is logged; the previous menu
    /// stays.
    fn set_model(&mut self, model: &TrayModel);
}

/// The tray's mic status line in the shell's language, and the status log,
/// which keeps today's English whatever the language.
///
/// Whether a status is logged is decided from its English line alone: a
/// status whose English line did not change (a capture that went from
/// starting to running) logs nothing, in either language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MicStatusLine {
    lang: Lang,
    /// The line in English, which the log writes and the decision compares.
    english: String,
    /// The line in `lang`, which the tray shows.
    label: String,
}

impl MicStatusLine {
    /// The line for the status at startup; nothing is logged.
    pub fn new(status: &MicStatus, not_found: Text, lang: Lang) -> MicStatusLine {
        let text = actions::mic_status_label(status, not_found);
        MicStatusLine {
            lang,
            english: text.render(Lang::En),
            label: text.render(lang),
        }
    }

    /// The line the tray shows, in the shell's language.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Takes the current `status`. When its English line changed, logs it
    /// at info (and `hint`, how to use the device, in English, for an
    /// active mic sink). Updates the tray's line, also when only its
    /// rendering in the shell's language changed (a device really named
    /// `<unknown device>` after an unnamed one), and returns whether either
    /// line changed.
    pub fn update(&mut self, status: &MicStatus, not_found: Text, hint: &Text) -> bool {
        let text = actions::mic_status_label(status, not_found);
        let english = text.render(Lang::En);
        let label = text.render(self.lang);
        let english_changed = english != self.english;
        if english_changed {
            tracing::info!("{english}");
            if matches!(status, MicStatus::Active { .. }) {
                tracing::info!("{}", hint.render(Lang::En));
            }
            self.english = english;
        }
        let label_changed = label != self.label;
        self.label = label;
        english_changed || label_changed
    }
}

/// The tray's mic status: the virtual mic's wait state while the mic path
/// waits for its device, otherwise the engine's status (asked only then).
/// Pure.
///
/// A device being created (or a stopped mic stream that has yet to end)
/// shows as starting; a failed create shows as not found for its pattern,
/// which makes the mic poll retry it.
pub fn tray_mic_status(
    wait: Option<DeviceWait<'_>>,
    engine: impl FnOnce() -> MicStatus,
) -> MicStatus {
    match wait {
        Some(DeviceWait::Pending) => MicStatus::Starting,
        Some(DeviceWait::Unavailable(pattern)) => MicStatus::NotFound(pattern.to_string()),
        None => engine(),
    }
}

/// The overall state the mic indicator shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndicatorState {
    /// The mic is off in the config.
    Off,
    /// The device, the mic sink or the capture is starting.
    Starting,
    /// The mic sink and the capture run: sounds and the microphone reach the
    /// call.
    On,
    /// Something keeps the mic from working fully; the text says what.
    Problem,
}

/// The main window's compact mic state: a state for its color and a short
/// text, rendered in the window's language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Indicator {
    pub state: IndicatorState,
    pub text: Text,
}

/// The mic indicator for the committed `[mic] enabled` and the live
/// `status` (from [`tray_mic_status`]). Pure.
///
/// - Off: the mic is off in the config.
/// - Starting: a pending device, mic sink or capture.
/// - On: the mic sink and the capture run.
/// - Problem: the mic sink is missing or failed, or the capture is denied or
///   unavailable. A running mic sink without the capture says that sounds
///   still reach the call. The mic enabled with the path off means its start
///   failed (the log says why).
pub fn mic_indicator(enabled: bool, status: &MicStatus) -> Indicator {
    let (state, text) = if !enabled {
        (IndicatorState::Off, Text::IndicatorOff)
    } else {
        match status {
            MicStatus::Off => (IndicatorState::Problem, Text::IndicatorNotRunning),
            MicStatus::Starting => (IndicatorState::Starting, Text::IndicatorStarting),
            MicStatus::NotFound(_) => (IndicatorState::Problem, Text::IndicatorNotFound),
            MicStatus::Failed(_) => (IndicatorState::Problem, Text::IndicatorError),
            MicStatus::Active { capture, .. } => match capture {
                CaptureStatus::Running(_) => (IndicatorState::On, Text::IndicatorOn),
                CaptureStatus::Starting => {
                    (IndicatorState::Starting, Text::IndicatorCaptureStarting)
                }
                CaptureStatus::Disabled => (IndicatorState::Problem, Text::IndicatorDenied),
                CaptureStatus::Unavailable { kind, .. } => (
                    IndicatorState::Problem,
                    Text::IndicatorUnavailable { kind: *kind },
                ),
            },
        }
    };
    Indicator { state, text }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use babound_engine::{BuildErrorKind, DeviceName};

    use super::*;
    use crate::actions::{Action, Soundboard};
    use crate::config;
    use crate::presence::{Presence, mic_toggle};

    fn board(text: &str) -> Soundboard {
        Soundboard::load(&config::parse(text).unwrap(), Path::new("/cfg"))
    }

    fn item(entry: &TrayEntry) -> &TrayItem {
        match entry {
            TrayEntry::Item(item) => item,
            TrayEntry::Separator => panic!("a separator where an item was expected"),
        }
    }

    /// The model's entries as `(id, text, enabled)`, separators as `"---"`.
    fn rows(model: &TrayModel) -> Vec<(Option<&str>, &str, bool)> {
        model
            .entries
            .iter()
            .map(|entry| match entry {
                TrayEntry::Separator => (None, "---", false),
                TrayEntry::Item(item) => (item.id.as_deref(), item.text.as_str(), item.enabled),
            })
            .collect()
    }

    #[test]
    fn the_model_lists_mic_open_sounds_then_the_fixed_items() {
        let board = board(
            "[[sound]]\nname = \"Gone\"\npath = \"builtin:nope\"\n\
             [[sound]]\nname = \"Chime\"\npath = \"builtin:demo\"\n\
             [mic]\nenabled = true\n",
        );
        let map = board.map();
        let model = TrayModel::new(map, "Virtual mic: starting", false, ALLOWED, Lang::En);
        let rows = rows(&model);

        assert_eq!(
            rows[..5],
            [
                (None, "Virtual mic: starting", false),
                (Some(MENU_TOGGLE_MIC), "Mic to call: on", true),
                (None, "---", false),
                (Some(MENU_OPEN), "Open Sound-Babound", true),
                (None, "---", false),
            ]
        );
        let sounds = &rows[5..5 + map.sound_items().len()];
        let mut labels: Vec<&str> = config::listed_builtins()
            .iter()
            .map(|builtin| builtin.label)
            .collect();
        labels.extend(["Gone", "Chime"]);
        assert_eq!(
            sounds.iter().map(|(_, text, _)| *text).collect::<Vec<_>>(),
            labels
        );
        for ((id, text, enabled), sound) in sounds.iter().zip(map.sound_items()) {
            assert_eq!(*id, Some(sound.menu_id.as_str()));
            assert_eq!(
                map.for_menu_id(&sound.menu_id),
                Some(Action::Play(sound.id))
            );
            // Only the unknown built-in cannot play.
            assert_eq!(*enabled, *text != "Gone", "{text}");
        }
        assert_eq!(
            rows[5 + map.sound_items().len()..],
            [
                (None, "---", false),
                (Some(MENU_STOP_ALL), "Stop all", true),
                (Some(MENU_RELOAD), "Reload config", true),
                (Some(MENU_OPEN_CONFIG), "Open config folder", true),
                (None, "---", false),
                (Some(MENU_QUIT), "Quit", true),
            ]
        );
    }

    #[test]
    fn a_broken_config_disables_only_the_mic_toggle() {
        let board = board("");
        let ok = TrayModel::new(board.map(), "Virtual mic: off", false, ALLOWED, Lang::En);
        let broken = TrayModel::new(board.map(), "Virtual mic: off", true, ALLOWED, Lang::En);
        let toggle = |model: &TrayModel| item(&model.entries[1]).clone();
        assert_eq!(toggle(&ok).text, "Mic to call: off");
        assert!(toggle(&ok).enabled);
        assert!(!toggle(&broken).enabled);
        // Everything else is the same, and the shape too.
        let mut fixed = broken.clone();
        if let TrayEntry::Item(item) = &mut fixed.entries[1] {
            item.enabled = true;
        }
        assert_eq!(fixed, ok);
        assert!(ok.same_shape(&broken));
    }

    #[test]
    fn an_empty_board_lists_a_disabled_placeholder() {
        let config = config::parse("").unwrap();
        let (resolved, _) = crate::hotkeys::resolve(&config, Path::new("/cfg"));
        let map = ActionMap::new(&resolved, Vec::new());
        let model = TrayModel::new(&map, "Virtual mic: off", false, ALLOWED, Lang::En);
        assert_eq!(rows(&model)[5], (None, "No sounds configured", false));
    }

    #[test]
    fn the_shape_ignores_texts_and_states_but_not_ids() {
        let off = board("");
        let base = TrayModel::new(off.map(), "Virtual mic: off", false, ALLOWED, Lang::En);
        // A new status text and a toggled mic keep the shape.
        let on = board_with_mic_on();
        let changed = TrayModel::new(on.map(), "Virtual mic: starting", true, ALLOWED, Lang::En);
        assert_ne!(base, changed);
        assert!(base.same_shape(&changed));
        // Another sound list does not.
        let more = board("[[sound]]\nname = \"Chime\"\npath = \"builtin:demo\"\n");
        let longer = TrayModel::new(more.map(), "Virtual mic: off", false, ALLOWED, Lang::En);
        assert!(!base.same_shape(&longer));
        // Nor does the same length with other ids, or a separator in place
        // of an item.
        let mut renamed = base.clone();
        if let TrayEntry::Item(item) = &mut renamed.entries[3] {
            item.id = Some("other".to_string());
        }
        assert!(!base.same_shape(&renamed));
        let mut split = base.clone();
        split.entries[3] = TrayEntry::Separator;
        assert!(!base.same_shape(&split));
    }

    /// The toggle of a present (or unknown) device: always allowed.
    const ALLOWED: MicToggle = MicToggle {
        allowed: true,
        refusal: None,
    };

    #[test]
    fn the_mic_toggle_item_follows_the_rule() {
        let off = board("");
        let on = board_with_mic_on();
        let toggle = |model: &TrayModel| item(&model.entries[1]).clone();
        for (board, enabled) in [(&off, false), (&on, true)] {
            for presence in [Presence::Present, Presence::Absent, Presence::Unknown] {
                for broken in [false, true] {
                    let rule = mic_toggle(enabled, presence);
                    let model =
                        TrayModel::new(board.map(), "Virtual mic: off", broken, rule, Lang::En);
                    let item = toggle(&model);
                    let refused = !enabled && presence == Presence::Absent;
                    let text = match (refused, enabled) {
                        (true, _) => "Mic to call: off (no virtual device)",
                        (false, true) => "Mic to call: on",
                        (false, false) => "Mic to call: off",
                    };
                    let case = format!("{enabled} {presence:?} broken {broken}");
                    assert_eq!(item.text, text, "{case}");
                    assert_eq!(item.id.as_deref(), Some(MENU_TOGGLE_MIC), "{case}");
                    assert_eq!(item.enabled, !broken && !refused, "{case}");
                    // The shape stays, so the host updates the item in place.
                    let base =
                        TrayModel::new(board.map(), "Virtual mic: off", false, ALLOWED, Lang::En);
                    assert!(base.same_shape(&model), "{case}");
                }
            }
        }
    }

    fn board_with_mic_on() -> Soundboard {
        board("[mic]\nenabled = true\n")
    }

    #[test]
    fn tray_mic_status_maps_the_device_wait() {
        // A device being created shows as starting, without asking the engine.
        let unasked = || -> MicStatus { panic!("the engine is not asked while waiting") };
        assert_eq!(
            tray_mic_status(Some(DeviceWait::Pending), unasked),
            MicStatus::Starting
        );
        // A failed create shows as not found for its pattern.
        assert_eq!(
            tray_mic_status(Some(DeviceWait::Unavailable("Sound-Babound")), unasked),
            MicStatus::NotFound("Sound-Babound".to_string())
        );
        // Without a wait, the engine's status stands.
        for engine in [
            MicStatus::Off,
            MicStatus::Starting,
            MicStatus::NotFound("BlackHole".to_string()),
        ] {
            let expected = engine.clone();
            assert_eq!(tray_mic_status(None, move || engine), expected);
        }
    }

    fn active(capture: CaptureStatus) -> MicStatus {
        MicStatus::Active {
            device: "BlackHole 2ch".into(),
            capture,
        }
    }

    fn unavailable(kind: BuildErrorKind) -> CaptureStatus {
        CaptureStatus::Unavailable {
            kind,
            error: "boom".to_string(),
        }
    }

    #[test]
    fn the_indicator_is_off_whenever_the_mic_is_off() {
        for status in [
            MicStatus::Off,
            MicStatus::Starting,
            MicStatus::NotFound("BlackHole".to_string()),
            MicStatus::Failed("boom".to_string()),
            active(CaptureStatus::Running("Built-in".into())),
        ] {
            let indicator = mic_indicator(false, &status);
            assert_eq!(indicator.state, IndicatorState::Off, "{status:?}");
            assert_eq!(indicator.text.render(Lang::En), "Mic off");
            assert_eq!(indicator.text.render(Lang::Ru), "Микрофон выкл.");
        }
    }

    #[test]
    fn the_indicator_maps_every_live_state() {
        let state = |status: MicStatus| mic_indicator(true, &status).state;
        // Starting: a pending device or mic sink (the tray status), or the
        // capture.
        assert_eq!(
            state(tray_mic_status(
                Some(DeviceWait::Pending),
                || unreachable!()
            )),
            IndicatorState::Starting
        );
        assert_eq!(state(MicStatus::Starting), IndicatorState::Starting);
        assert_eq!(
            state(active(CaptureStatus::Starting)),
            IndicatorState::Starting
        );
        // On: the mic sink and the capture run.
        assert_eq!(
            state(active(CaptureStatus::Running("Built-in".into()))),
            IndicatorState::On
        );
        // Problem: the mic sink missing (also a failed device create) or
        // failed, the path not running, the capture denied or unavailable.
        assert_eq!(
            state(tray_mic_status(
                Some(DeviceWait::Unavailable("Sound-Babound")),
                || unreachable!()
            )),
            IndicatorState::Problem
        );
        for status in [
            MicStatus::NotFound("BlackHole".to_string()),
            MicStatus::Failed("boom".to_string()),
            MicStatus::Off,
            active(CaptureStatus::Disabled),
            active(unavailable(BuildErrorKind::NoDevice)),
            active(unavailable(BuildErrorKind::FeedbackExcluded)),
        ] {
            assert_eq!(state(status.clone()), IndicatorState::Problem, "{status:?}");
        }
    }

    #[test]
    fn the_indicator_texts_say_what_is_wrong() {
        let text = |status: MicStatus| mic_indicator(true, &status).text.render(Lang::En);
        assert_eq!(
            text(active(CaptureStatus::Running("Built-in".into()))),
            "Mic on"
        );
        assert_eq!(text(MicStatus::Starting), "Mic starting…");
        assert_eq!(
            text(active(CaptureStatus::Starting)),
            "Microphone starting…"
        );
        assert_eq!(
            text(MicStatus::NotFound("BlackHole".to_string())),
            "Virtual mic device not found"
        );
        assert_eq!(
            text(MicStatus::Failed("boom".to_string())),
            "Virtual mic error, see log"
        );
        assert_eq!(text(MicStatus::Off), "Mic not running, see log");
    }

    #[test]
    fn a_running_sink_without_the_microphone_says_sounds_still_reach_the_call() {
        let denied = mic_indicator(true, &active(CaptureStatus::Disabled))
            .text
            .render(Lang::En);
        assert_eq!(
            denied,
            "Microphone access denied; sounds still reach the call"
        );
        for (kind, reason) in [
            (BuildErrorKind::NoDevice, "no input device"),
            (
                BuildErrorKind::FeedbackExcluded,
                "default input is the virtual mic device",
            ),
            (BuildErrorKind::DeviceNotFound, "input device not found"),
            (BuildErrorKind::Backend, "error, see log"),
        ] {
            let text = mic_indicator(true, &active(unavailable(kind)))
                .text
                .render(Lang::En);
            assert_eq!(
                text,
                format!("Microphone unavailable ({reason}); sounds still reach the call")
            );
        }
    }

    #[test]
    fn the_rows_read_as_today() {
        let board = board(
            "[[sound]]\nname = \"Gone\"\npath = \"builtin:nope\"\n\
             [mic]\nenabled = true\n",
        );
        let model = TrayModel::new(
            board.map(),
            "Virtual mic: starting",
            false,
            ALLOWED,
            Lang::En,
        );
        let texts: Vec<(&str, bool)> = rows(&model)
            .into_iter()
            .map(|(_, text, enabled)| (text, enabled))
            .collect();
        assert_eq!(
            texts,
            [
                ("Virtual mic: starting", false),
                ("Mic to call: on", true),
                ("---", false),
                ("Open Sound-Babound", true),
                ("---", false),
                ("Rimshot", true),
                ("Air horn", true),
                ("Drum roll", true),
                ("Crickets", true),
                ("Applause", true),
                ("Sad trombone", true),
                ("Bell", true),
                ("Buzzer", true),
                ("Ding", true),
                ("Boing", true),
                ("Laugh", true),
                ("Slide whistle", true),
                ("Gone", false),
                ("---", false),
                ("Stop all", true),
                ("Reload config", true),
                ("Open config folder", true),
                ("---", false),
                ("Quit", true),
            ]
        );
        assert_eq!(Text::TrayOpen.render(Lang::En), "Open Sound-Babound");
        assert_eq!(Text::TrayNoSounds.render(Lang::En), "No sounds configured");
        assert_eq!(
            Text::MicToggleRefused.render(Lang::En),
            "Mic to call: off (no virtual device)"
        );
    }

    #[test]
    fn every_indicator_text_reads_as_today() {
        let cases = [
            (false, MicStatus::Off, "Mic off"),
            (true, MicStatus::Off, "Mic not running, see log"),
            (true, MicStatus::Starting, "Mic starting…"),
            (
                true,
                MicStatus::NotFound("BlackHole".to_string()),
                "Virtual mic device not found",
            ),
            (
                true,
                MicStatus::Failed("boom".to_string()),
                "Virtual mic error, see log",
            ),
            (
                true,
                active(CaptureStatus::Running("Built-in".into())),
                "Mic on",
            ),
            (
                true,
                active(CaptureStatus::Starting),
                "Microphone starting…",
            ),
            (
                true,
                active(CaptureStatus::Disabled),
                "Microphone access denied; sounds still reach the call",
            ),
            (
                true,
                active(unavailable(BuildErrorKind::FeedbackExcluded)),
                "Microphone unavailable (default input is the virtual mic device); \
                 sounds still reach the call",
            ),
            (
                true,
                active(unavailable(BuildErrorKind::NoDevice)),
                "Microphone unavailable (no input device); sounds still reach the call",
            ),
            (
                true,
                active(unavailable(BuildErrorKind::DeviceNotFound)),
                "Microphone unavailable (input device not found); sounds still reach the call",
            ),
            (
                true,
                active(unavailable(BuildErrorKind::UnsupportedFormat)),
                "Microphone unavailable (error, see log); sounds still reach the call",
            ),
            (
                true,
                active(unavailable(BuildErrorKind::Backend)),
                "Microphone unavailable (error, see log); sounds still reach the call",
            ),
        ];
        for (enabled, status, text) in cases {
            assert_eq!(
                mic_indicator(enabled, &status).text.render(Lang::En),
                text,
                "{status:?}"
            );
        }
    }

    #[test]
    fn the_rows_read_in_russian() {
        let board = board(
            "[[sound]]\nname = \"Gone\"\npath = \"builtin:nope\"\n\
             [mic]\nenabled = true\n",
        );
        let model = TrayModel::new(
            board.map(),
            "Виртуальный микрофон: запуск",
            false,
            ALLOWED,
            Lang::Ru,
        );
        let texts: Vec<(&str, bool)> = rows(&model)
            .into_iter()
            .map(|(_, text, enabled)| (text, enabled))
            .collect();
        // Sound names are shown as they are.
        assert_eq!(
            texts,
            [
                ("Виртуальный микрофон: запуск", false),
                ("Микрофон в звонок: вкл.", true),
                ("---", false),
                ("Открыть Sound-Babound", true),
                ("---", false),
                ("Rimshot", true),
                ("Air horn", true),
                ("Drum roll", true),
                ("Crickets", true),
                ("Applause", true),
                ("Sad trombone", true),
                ("Bell", true),
                ("Buzzer", true),
                ("Ding", true),
                ("Boing", true),
                ("Laugh", true),
                ("Slide whistle", true),
                ("Gone", false),
                ("---", false),
                ("Остановить все", true),
                ("Перезагрузить конфигурацию", true),
                ("Открыть папку конфигурации", true),
                ("---", false),
                ("Выход", true),
            ]
        );
        // The same shape as in English, so ids and order do not depend on
        // the language.
        let english = TrayModel::new(
            board.map(),
            "Virtual mic: starting",
            false,
            ALLOWED,
            Lang::En,
        );
        assert!(english.same_shape(&model));
        // The placeholder and the refused toggle.
        let config = config::parse("").unwrap();
        let (resolved, _) = crate::hotkeys::resolve(&config, Path::new("/cfg"));
        let empty = ActionMap::new(&resolved, Vec::new());
        let refused = mic_toggle(false, Presence::Absent);
        let model = TrayModel::new(&empty, "", false, refused, Lang::Ru);
        assert_eq!(
            rows(&model)[1],
            (
                Some(MENU_TOGGLE_MIC),
                "Микрофон в звонок: выкл. (нет виртуального устройства)",
                false
            )
        );
        assert_eq!(rows(&model)[5], (None, "Звуки не настроены", false));
        let off = TrayModel::new(&empty, "", false, ALLOWED, Lang::Ru);
        assert_eq!(rows(&off)[1].1, "Микрофон в звонок: выкл.");
    }

    #[test]
    fn every_indicator_text_reads_in_russian() {
        let cases = [
            (false, MicStatus::Off, "Микрофон выкл."),
            (true, MicStatus::Off, "Микрофон не работает, см. журнал"),
            (true, MicStatus::Starting, "Микрофон запускается…"),
            (
                true,
                MicStatus::NotFound("BlackHole".to_string()),
                "Виртуальный микрофон не найден",
            ),
            (
                true,
                MicStatus::Failed("boom".to_string()),
                "Ошибка виртуального микрофона, см. журнал",
            ),
            (
                true,
                active(CaptureStatus::Running("Built-in".into())),
                "Микрофон вкл.",
            ),
            (
                true,
                active(CaptureStatus::Starting),
                "Захват микрофона запускается…",
            ),
            (
                true,
                active(CaptureStatus::Disabled),
                "Доступ к микрофону запрещён; звуки всё равно попадают в звонок",
            ),
            (
                true,
                active(unavailable(BuildErrorKind::FeedbackExcluded)),
                "Микрофон недоступен (вход по умолчанию — виртуальный микрофон); \
                 звуки всё равно попадают в звонок",
            ),
            (
                true,
                active(unavailable(BuildErrorKind::NoDevice)),
                "Микрофон недоступен (нет устройства ввода); звуки всё равно попадают в звонок",
            ),
            (
                true,
                active(unavailable(BuildErrorKind::DeviceNotFound)),
                "Микрофон недоступен (устройство ввода не найдено); \
                 звуки всё равно попадают в звонок",
            ),
            (
                true,
                active(unavailable(BuildErrorKind::UnsupportedFormat)),
                "Микрофон недоступен (ошибка, см. журнал); звуки всё равно попадают в звонок",
            ),
            (
                true,
                active(unavailable(BuildErrorKind::Backend)),
                "Микрофон недоступен (ошибка, см. журнал); звуки всё равно попадают в звонок",
            ),
        ];
        for (enabled, status, text) in cases {
            assert_eq!(
                mic_indicator(enabled, &status).text.render(Lang::Ru),
                text,
                "{status:?}"
            );
        }
    }

    const HINT: &str = "choose \"Sound-Babound Mic\" as the microphone in the call app";
    const HINT_TEXT: Text = Text::MicHintLinux;

    #[test]
    fn the_status_log_keeps_english_in_every_language() {
        for lang in Lang::ALL {
            let mut line = MicStatusLine::new(&MicStatus::Off, Text::MicNotFoundMacos, lang);
            // Startup logs nothing.
            assert_eq!(line.label(), Text::MicStatusOff.render(lang), "{lang:?}");
            let steps = [
                (MicStatus::Starting, true),
                (active(CaptureStatus::Starting), true),
                // The capture starts running: the line stays the same, so
                // nothing is logged, in either language.
                (active(CaptureStatus::Running("Built-in".into())), false),
                (active(CaptureStatus::Disabled), true),
                (MicStatus::NotFound("Sound-Babound Mic".to_string()), true),
                (MicStatus::NotFound("Other".to_string()), false),
                (MicStatus::Off, true),
            ];
            let mut changes = Vec::new();
            let logs = crate::test_support::capture_logs(|| {
                for (status, _) in &steps {
                    changes.push(line.update(status, Text::MicNotFoundMacos, &HINT_TEXT));
                }
            });
            assert_eq!(
                changes,
                steps
                    .iter()
                    .map(|(_, changed)| *changed)
                    .collect::<Vec<_>>(),
                "{lang:?}"
            );
            assert_eq!(
                logs,
                [
                    "INFO Virtual mic: starting",
                    "INFO Virtual mic: BlackHole 2ch (active)",
                    &format!("INFO {HINT}"),
                    "INFO Virtual mic: BlackHole 2ch (active, microphone access denied)",
                    &format!("INFO {HINT}"),
                    "INFO Virtual mic: not found, install the Sound-Babound Mic driver",
                    "INFO Virtual mic: off",
                ],
                "{lang:?}"
            );
            assert_eq!(line.label(), Text::MicStatusOff.render(lang), "{lang:?}");
        }
    }

    #[test]
    fn the_status_line_shows_the_tray_label_in_the_shells_language() {
        let mut line = MicStatusLine::new(&MicStatus::Off, Text::MicNotFoundLinux, Lang::Ru);
        assert_eq!(line.label(), "Виртуальный микрофон: выключен");
        let logs = crate::test_support::capture_logs(|| {
            assert!(line.update(
                &MicStatus::NotFound("sound_babound_sink".to_string()),
                Text::MicNotFoundLinux,
                &HINT_TEXT,
            ));
        });
        assert_eq!(logs, ["INFO Virtual mic: could not create it, see log"]);
        assert_eq!(
            line.label(),
            "Виртуальный микрофон: не удалось создать, см. журнал"
        );
        let english = MicStatusLine::new(
            &active(CaptureStatus::Disabled),
            Text::MicNotFoundLinux,
            Lang::En,
        );
        assert_eq!(
            english.label(),
            "Virtual mic: BlackHole 2ch (active, microphone access denied)"
        );
    }

    #[test]
    fn a_change_only_the_shells_language_shows_updates_the_label_without_a_log() {
        let unknown = MicStatus::Active {
            device: DeviceName::Unknown,
            capture: CaptureStatus::Running(DeviceName::Named("Built-in".into())),
        };
        let named = MicStatus::Active {
            device: DeviceName::Named("<unknown device>".into()),
            capture: CaptureStatus::Running(DeviceName::Named("Built-in".into())),
        };
        let mut line = MicStatusLine::new(&unknown, Text::MicNotFoundMacos, Lang::Ru);
        let before = line.label().to_owned();
        let logs = crate::test_support::capture_logs(|| {
            assert!(line.update(&named, Text::MicNotFoundMacos, &HINT_TEXT));
        });
        // The English line is the same, so nothing is logged.
        assert!(logs.is_empty(), "{logs:?}");
        assert_ne!(line.label(), before);
        assert_eq!(
            line.label(),
            Text::MicStatusActive {
                device: DeviceName::Named("<unknown device>".into())
            }
            .render(Lang::Ru)
        );
        // The same status again changes nothing.
        assert!(!line.update(&named, Text::MicNotFoundMacos, &HINT_TEXT));
    }
}
