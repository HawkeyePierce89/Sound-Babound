use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::Result;
use babound_engine::{BuildErrorKind, CaptureStatus};
use egui::{FontFamily, FontId};

use super::*;
use crate::actions::Soundboard;
use crate::config::{self, BUILTIN_SOUNDS, ConfigLoadError, ConfigLoadKind, UpdateStep};
use crate::config_edit::EntryTarget;
use crate::controller::{ConfigState, Refusal, Revision};
use crate::hotkey_capture::{hotkey_label, hotkey_label_of};
use crate::hotkeys;
use crate::install::OsError;
use crate::install::driver::{TxStep, UnknownCause};
use crate::install::driver_flow::{Cleanup, DriverEvent, DriverFlow, DriverStep, RestartRequest};
use crate::install::fail::FailReason;
use crate::install::flow::{InstallFlow, InstallState, OfferNote, SETUP_SLOW_AFTER, Unconfirmed};
use crate::install::runner::{InstallEvent, Step};
use crate::lang::Lang;
use crate::presence::MicRefusal;
use crate::sound_list::ListChange;
use crate::test_support::{en, read_only_config};
use crate::text::Text;
use crate::tray::IndicatorState;
use crate::window::audition::{AuditionError, RunningAudition, SpawnError};
use crate::window::device_block::InstallActivity;
use crate::window::keys::{UNSUPPORTED_UI_KEYS, config_key_name};
use crate::window::layout::{
    DEFAULT_SIZE, ELLIPSIS, MIN_SIZE, MIN_SLIDER_WIDTH, Size, Widths, list_width,
};
use crate::window::style::{ButtonLook, ChipDot, ControlState};

/// The chip's hint in English.
fn chip_hint() -> String {
    Text::ChipTooltip.render(Lang::En)
}

/// Measures text in `font` outside a frame, as the view's elision does.
fn measure(ctx: &egui::Context, font: &FontId) -> impl Fn(&str) -> f32 {
    let ctx = ctx.clone();
    let font = font.clone();
    move |text: &str| {
        ctx.fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(text.to_owned(), font.clone(), Color32::PLACEHOLDER)
                .size()
                .x
        })
    }
}

/// Every egui key either maps to a config key name that a hotkey can use
/// or is listed as unsupported, so a key egui renames or adds shows up
/// here instead of being silently ignored by the window.
#[test]
fn every_egui_key_is_mapped_or_listed_as_unsupported() {
    let mut wrong = Vec::new();
    for key in egui::Key::ALL {
        let name = key.name();
        match config_key_name(name) {
            Some(_) if UNSUPPORTED_UI_KEYS.contains(&name) => {
                wrong.push(format!("{name} is both mapped and listed as unsupported"));
            }
            Some(config) => {
                if hotkeys::parse_hotkey(&format!("CmdOrCtrl+Shift+{config}")).is_err() {
                    wrong.push(format!(
                        "{name} maps to {config}, which parse_hotkey rejects"
                    ));
                }
            }
            None if UNSUPPORTED_UI_KEYS.contains(&name) => {}
            None => wrong.push(format!(
                "{name} is neither mapped nor listed as unsupported"
            )),
        }
    }
    assert!(
        wrong.is_empty(),
        "egui keys out of step:\n{}",
        wrong.join("\n")
    );
}

struct Killed;

impl RunningAudition for Killed {
    fn kill(&mut self) {}
}

/// The calls the fakes saw, in order, shared between the host and the
/// spawner: "edit", "picker" and "spawn".
type CallLog = std::rc::Rc<std::cell::RefCell<Vec<&'static str>>>;

/// Records the auditions it starts; nothing is played.
#[derive(Default)]
struct FakeSpawner {
    spawned: Vec<(u64, String)>,
    /// Shared with the host when a test builds it so.
    log: CallLog,
    /// The volume of every spawn, in order.
    volumes: Vec<AuditionVolume>,
}

impl AuditionSpawner for FakeSpawner {
    fn spawn(
        &mut self,
        id: u64,
        target: &OsStr,
        volume: AuditionVolume,
    ) -> Result<Box<dyn RunningAudition>, SpawnError> {
        self.spawned
            .push((id, target.to_string_lossy().into_owned()));
        self.log.borrow_mut().push("spawn");
        self.volumes.push(volume);
        Ok(Box::new(Killed))
    }
}

/// A config at `path` that does not parse, for `detail`.
fn parse_error(detail: &str, path: impl Into<PathBuf>) -> ConfigLoadError {
    ConfigLoadError {
        path: path.into(),
        kind: ConfigLoadKind::Parse(detail.to_owned()),
    }
}

/// The state of a config at `path` that does not parse, for `detail`.
fn broken_state(detail: &str, path: impl Into<PathBuf>) -> ConfigState {
    ConfigState::Broken(parse_error(detail, path))
}

/// The committed state of a config text, and a record of the calls.
struct FakeHost {
    state: ConfigState,
    board: Soundboard,
    refused: HashSet<u32>,
    edits: Vec<ConfigEdit>,
    suspended: Vec<CaptureId>,
    resumes: usize,
    pickers: Vec<u64>,
    probes: Vec<u64>,
    /// The urls the view opened.
    urls: Vec<String>,
    /// The virtual device's presence the view reads.
    presence: Presence,
    /// The mic status the view reads.
    status: MicStatus,
    /// The install the view reads, unless `flow` is set.
    install: InstallView,
    /// A fake-clock install flow whose view the view reads instead of
    /// `install`.
    flow: Option<InstallFlow>,
    /// A fake-clock driver flow whose view the view reads instead of
    /// `install` (and `flow`).
    driver_flow: Option<DriverFlow>,
    /// How many times the view started an install.
    installs: usize,
    /// The post-install note the view reads; `dismiss_note` clears it.
    note: Option<PostInstallNote>,
    /// How many times the view dismissed the note.
    dismissals: usize,
    /// What the next `edit` does: fail with this failure, or commit this
    /// config text with this list change. `None`: commit nothing new.
    next_edit: Option<Result<(String, ListChange), EditFailure>>,
    /// What the next `reload` does: install this config text with fresh
    /// ids, or fail and leave the config broken with this error.
    /// `None`: succeed without a change.
    next_reload: Option<Result<String, String>>,
    /// The calls in order, shared with a spawner built from it.
    log: CallLog,
}

impl FakeHost {
    fn of(text: &str) -> FakeHost {
        let raw = config::parse(text).unwrap();
        FakeHost {
            board: Soundboard::load(&raw, Path::new("/cfg")),
            state: ConfigState::Ok(Revision { number: 1, raw }),
            refused: HashSet::new(),
            edits: Vec::new(),
            suspended: Vec::new(),
            resumes: 0,
            pickers: Vec::new(),
            probes: Vec::new(),
            urls: Vec::new(),
            presence: Presence::Present,
            status: MicStatus::Off,
            install: InstallView::default(),
            flow: None,
            driver_flow: None,
            installs: 0,
            note: None,
            dismissals: 0,
            next_edit: None,
            next_reload: None,
            log: CallLog::default(),
        }
    }
}

impl WindowHost for FakeHost {
    fn snapshot(&self) -> Snapshot<'_> {
        Snapshot {
            state: &self.state,
            list: self.board.list(),
            map: self.board.map(),
            refused: &self.refused,
        }
    }

    fn edit(&mut self, edit: ConfigEdit) -> Result<(), EditFailure> {
        self.edits.push(edit);
        self.log.borrow_mut().push("edit");
        match self.next_edit.take() {
            None => Ok(()),
            Some(Err(failure)) => Err(failure),
            Some(Ok((text, change))) => {
                let raw = config::parse(&text).unwrap();
                self.board.rebuild(&raw, Path::new("/cfg"), change);
                self.state = ConfigState::Ok(Revision { number: 2, raw });
                Ok(())
            }
        }
    }

    fn reload(&mut self) -> Result<Invalidated, EditFailure> {
        match self.next_reload.take() {
            None => Ok(Invalidated),
            Some(Err(detail)) => {
                let error = parse_error(&detail, "/cfg/config.toml");
                self.state = ConfigState::Broken(error.clone());
                Err(EditFailure::Load(error))
            }
            Some(Ok(text)) => {
                let raw = config::parse(&text).unwrap();
                self.board = self.board.reloaded(&raw, Path::new("/cfg"));
                self.state = ConfigState::Ok(Revision { number: 2, raw });
                Ok(Invalidated)
            }
        }
    }

    fn suspend_hotkeys(&mut self, id: CaptureId) {
        self.suspended.push(id);
    }

    fn resume_hotkeys(&mut self) {
        self.resumes += 1;
    }

    fn mic_status(&self) -> MicStatus {
        self.status.clone()
    }

    fn presence(&self) -> Presence {
        self.presence
    }

    fn open_picker(&mut self, tag: u64) {
        self.pickers.push(tag);
        self.log.borrow_mut().push("picker");
    }

    fn request_probe(&mut self, id: u64) {
        self.probes.push(id);
    }

    fn open_url(&mut self, url: &str) {
        self.urls.push(url.to_string());
    }

    fn install_state(&self) -> InstallView {
        if let Some(flow) = &self.driver_flow {
            return flow.view();
        }
        match &self.flow {
            Some(flow) => flow.view(),
            None => self.install.clone(),
        }
    }

    fn start_install(&mut self) {
        self.installs += 1;
    }

    fn note(&self) -> Option<PostInstallNote> {
        self.note.clone()
    }

    fn dismiss_note(&mut self) {
        self.dismissals += 1;
        self.note = None;
    }
}

const PLATFORM: ViewPlatform = ViewPlatform {
    style: HotkeyStyle::Text { meta: "Super" },
    keys: HotkeyKeys::Layout,
    hotkeys_supported: true,
    missing_hint: Text::MissingHintWindows,
    setup: DeviceSetup::VbCable,
    offer: Offer::Button,
    lang: Lang::En,
};

/// The macOS platform with an installable driver.
const DRIVER_PLATFORM: ViewPlatform = ViewPlatform {
    style: HotkeyStyle::Symbols,
    keys: HotkeyKeys::Position,
    hotkeys_supported: true,
    missing_hint: Text::MissingHintMacos,
    setup: DeviceSetup::Driver {
        hint: Text::MicHintMacos,
    },
    offer: Offer::Button,
    lang: Lang::En,
};

fn view(host: &FakeHost) -> WindowView<FakeSpawner> {
    view_on(host, PLATFORM)
}

#[test]
fn the_driver_button_needs_a_payload_and_a_backend() {
    let driver = DeviceSetup::Driver {
        hint: Text::MicHintMacos,
    };
    let all = Installable {
        pack_embedded: true,
        one_click_supported: true,
        driver_payload: true,
        driver_backend: true,
    };
    assert_eq!(platform_offer(&driver, all), Offer::Button);
    for can in [
        Installable {
            driver_payload: false,
            ..all
        },
        Installable {
            driver_backend: false,
            ..all
        },
    ] {
        assert_eq!(platform_offer(&driver, can), Offer::Link, "{can:?}");
    }
    // The VB-CABLE pack and setup do not make a driver installable.
    let vbcable_only = Installable {
        pack_embedded: true,
        one_click_supported: true,
        ..Installable::default()
    };
    assert_eq!(platform_offer(&driver, vbcable_only), Offer::Link);
}

#[test]
fn the_vbcable_button_ignores_the_driver() {
    let all = Installable {
        pack_embedded: true,
        one_click_supported: true,
        driver_payload: true,
        driver_backend: true,
    };
    assert_eq!(platform_offer(&DeviceSetup::VbCable, all), Offer::Button);
    let driver_only = Installable {
        driver_payload: true,
        driver_backend: true,
        ..Installable::default()
    };
    for setup in [DeviceSetup::VbCable, DeviceSetup::Hint(Text::MicHintOther)] {
        assert_eq!(
            platform_offer(&setup, driver_only),
            Offer::Link,
            "{setup:?}"
        );
    }
    assert_eq!(
        platform_offer(
            &DeviceSetup::VbCable,
            Installable {
                one_click_supported: false,
                ..all
            }
        ),
        Offer::Link
    );
}

fn view_on(host: &FakeHost, platform: ViewPlatform) -> WindowView<FakeSpawner> {
    WindowView::new(host, Auditions::new(FakeSpawner::default()), platform)
}

fn input(events: Vec<Event>) -> egui::RawInput {
    input_sized(DEFAULT_SIZE, events)
}

fn input_sized(size: Size, events: Vec<Event>) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            Vec2::new(size.width, size.height),
        )),
        events,
        ..egui::RawInput::default()
    }
}

/// Runs one frame of `view` in `ctx`.
fn frame(
    ctx: &egui::Context,
    view: &mut WindowView<FakeSpawner>,
    host: &mut FakeHost,
    events: Vec<Event>,
) {
    ctx.run_ui(input(events), |ui| view.ui(ui, host))
        .drop_without_applying_deltas();
}

fn key(key: egui::Key, modifiers: egui::Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    }
}

/// At the default size, with the default fonts and the view's style,
/// every built-in label fits its name column without elision.
#[test]
fn the_built_in_labels_fit_the_default_size() {
    for lang in [Lang::En, Lang::Ru] {
        let ctx = egui::Context::default();
        setup_context(&ctx);
        let mut host = FakeHost::of(config::DEFAULT_CONFIG);
        let mut view = view_on(&host, ViewPlatform { lang, ..PLATFORM });
        // Two frames: the first one lays the panels out.
        frame(&ctx, &mut view, &mut host, Vec::new());
        frame(&ctx, &mut view, &mut host, Vec::new());

        let columns = view.last_columns.unwrap();
        let expected = columns_at(DEFAULT_SIZE.width, lang);
        assert!(
            (columns.name - expected.name).abs() < 1.0,
            "{lang:?}: name column {} in the view, {} from the layout",
            columns.name,
            expected.name
        );
        let font = ctx.global_style().text_styles[&TextStyle::Body].clone();
        let listed: Vec<_> = config::listed_builtins().iter().collect();
        assert_eq!(listed.len(), 12);
        for entry in listed {
            let elided = elide_end(entry.label, columns.name, measure(&ctx, &font));
            assert_eq!(elided.tooltip, None, "{lang:?}: {} is elided", entry.label);
        }
    }
    let ctx = egui::Context::default();
    setup_context(&ctx);
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    let mut view = view(&host);
    frame(&ctx, &mut view, &mut host, Vec::new());
    // The default list shows every built-in, Rimshot first.
    let rows = view.model.rows();
    assert_eq!(rows[0].name, "Rimshot");
    assert!(
        BUILTIN_SOUNDS
            .iter()
            .skip(1)
            .all(|entry| rows.iter().any(|row| row.name == entry.label))
    );
}

/// Clicks the "Mic to call" box where the last frame drew it: a press
/// frame, then a release frame. Returns whether it was enabled.
fn click_mic_box(
    ctx: &egui::Context,
    view: &mut WindowView<FakeSpawner>,
    host: &mut FakeHost,
) -> bool {
    let (rect, enabled) = view.last_mic_box.expect("the box was drawn");
    let pos = rect.center();
    let button = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        ctx,
        view,
        host,
        vec![Event::PointerMoved(pos), button(true)],
    );
    frame(ctx, view, host, vec![button(false)]);
    enabled
}

/// A view of `text` with the device `presence`, one frame drawn.
fn mic_view(text: &str, presence: Presence) -> (egui::Context, WindowView<FakeSpawner>, FakeHost) {
    let ctx = egui::Context::default();
    setup_context(&ctx);
    let mut host = FakeHost::of(text);
    host.presence = presence;
    let mut view = view(&host);
    frame(&ctx, &mut view, &mut host, Vec::new());
    (ctx, view, host)
}

#[test]
fn turning_the_mic_on_is_refused_only_while_the_device_is_absent() {
    for presence in [Presence::Present, Presence::Unknown, Presence::Absent] {
        let (ctx, mut view, mut host) = mic_view(config::DEFAULT_CONFIG, presence);
        assert!(!view.model.mic_enabled());
        let enabled = click_mic_box(&ctx, &mut view, &mut host);
        if presence == Presence::Absent {
            assert!(!enabled, "{presence:?}");
            assert!(host.edits.is_empty(), "{presence:?}");
        } else {
            assert!(enabled, "{presence:?}");
            assert_eq!(
                host.edits,
                [ConfigEdit::SetMicEnabled(true)],
                "{presence:?}"
            );
        }
    }
}

#[test]
fn a_ticked_box_can_be_unticked_while_the_device_is_absent() {
    // `enabled = true` and no device: the box shows ticked (the mic path
    // keeps waiting) and stays enabled.
    let (ctx, mut view, mut host) = mic_view("[mic]\nenabled = true\n", Presence::Absent);
    assert!(view.model.mic_enabled());
    assert!(click_mic_box(&ctx, &mut view, &mut host));
    assert_eq!(host.edits, [ConfigEdit::SetMicEnabled(false)]);
}

#[test]
fn the_box_is_available_in_the_first_frame_after_the_device_appears() {
    let (ctx, mut view, mut host) = mic_view(config::DEFAULT_CONFIG, Presence::Absent);
    assert_eq!(view.last_mic_box.map(|(_, enabled)| enabled), Some(false));
    host.presence = Presence::Present;
    frame(&ctx, &mut view, &mut host, Vec::new());
    assert_eq!(view.last_mic_box.map(|(_, enabled)| enabled), Some(true));
    assert!(click_mic_box(&ctx, &mut view, &mut host));
    assert_eq!(host.edits, [ConfigEdit::SetMicEnabled(true)]);
    // And unavailable again in the first frame after it goes away.
    host.presence = Presence::Absent;
    frame(&ctx, &mut view, &mut host, Vec::new());
    assert_eq!(view.last_mic_box.map(|(_, enabled)| enabled), Some(false));
}

#[test]
fn a_refused_edit_shows_on_the_message_line() {
    let (_ctx, mut view, mut host) = mic_view(config::DEFAULT_CONFIG, Presence::Absent);
    host.next_edit = Some(Err(EditFailure::Mic(MicRefusal)));
    view.carry_out(Intent::Edit(ConfigEdit::SetMicEnabled(true)), &mut host);
    assert_eq!(
        view.message.as_deref(),
        Some("No virtual mic device: install it first")
    );
}

fn columns_at(window_width: f32, lang: Lang) -> Columns {
    columns(list_width(window_width), lang)
}

#[test]
fn a_capture_waits_for_the_ack_then_saves_the_pressed_hotkey() {
    let ctx = egui::Context::default();
    setup_context(&ctx);
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    let mut view = view(&host);
    frame(&ctx, &mut view, &mut host, Vec::new());

    view.carry_out(Intent::Capture(CaptureTarget::StopAll), &mut host);
    assert_eq!(host.suspended.len(), 1);
    // A press before the ack is swallowed and ignored.
    let ctrl_shift = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
    let release = Event::Key {
        key: egui::Key::F7,
        physical_key: Some(egui::Key::F7),
        pressed: false,
        repeat: false,
        modifiers: ctrl_shift,
    };
    frame(
        &ctx,
        &mut view,
        &mut host,
        vec![key(egui::Key::F7, ctrl_shift), release],
    );
    assert!(host.edits.is_empty());
    assert_eq!(view.capture.target(), Some(CaptureTarget::StopAll));

    assert!(view.capture_ack(host.suspended[0]));
    frame(
        &ctx,
        &mut view,
        &mut host,
        vec![key(egui::Key::F7, ctrl_shift)],
    );
    assert_eq!(
        host.edits,
        vec![ConfigEdit::SetStopAllHotkey(Some(
            "CmdOrCtrl+Shift+F7".to_string()
        ))]
    );
    assert_eq!(view.capture.target(), None);
    assert_eq!(host.resumes, 1);
}

#[test]
fn focus_loss_and_a_view_switch_end_the_capture_with_one_resume() {
    let ctx = egui::Context::default();
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    let mut view = view(&host);
    view.carry_out(Intent::Capture(CaptureTarget::StopAll), &mut host);
    let mut unfocused = input(Vec::new());
    unfocused.focused = false;
    ctx.run_ui(unfocused, |ui| view.ui(ui, &mut host))
        .drop_without_applying_deltas();
    assert_eq!(view.capture.target(), None);
    assert_eq!(host.resumes, 1);

    view.carry_out(Intent::Capture(CaptureTarget::StopAll), &mut host);
    view.carry_out(Intent::SwitchPage, &mut host);
    assert_eq!(view.capture.target(), None);
    assert_eq!(host.resumes, 2);
    assert_eq!(view.page, Page::Settings);
}

#[test]
fn a_picker_result_for_an_older_window_is_dropped() {
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    let mut view = view(&host);
    view.carry_out(Intent::AddSound, &mut host);
    // A second click while it is open opens nothing.
    view.carry_out(Intent::AddSound, &mut host);
    assert_eq!(host.pickers, vec![0]);

    view.forget_async_tags();
    let stale = PickerResult {
        tag: 0,
        path: Some(PathBuf::from("/music/old.wav")),
    };
    view.picked(stale, &mut host);
    assert!(host.edits.is_empty());

    view.carry_out(Intent::AddSound, &mut host);
    assert_eq!(host.pickers, vec![0, 1]);
    let current = PickerResult {
        tag: 1,
        path: Some(PathBuf::from("/music/new.wav")),
    };
    view.picked(current, &mut host);
    assert_eq!(
        host.edits,
        vec![ConfigEdit::AddSound {
            name: "new".to_string(),
            path: "/music/new.wav".to_string(),
        }]
    );
    // The picker can open again.
    view.carry_out(Intent::AddSound, &mut host);
    assert_eq!(host.pickers, vec![0, 1, 1]);

    // A cancelled pick adds nothing and lets it open again.
    let cancelled = PickerResult { tag: 1, path: None };
    view.picked(cancelled, &mut host);
    assert_eq!(host.edits.len(), 1);
    view.carry_out(Intent::AddSound, &mut host);
    assert_eq!(host.pickers, vec![0, 1, 1, 1]);
}

#[test]
fn stop_all_stops_the_audition() {
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    let mut view = view(&host);
    let rimshot = view.model.rows()[0].id;
    view.carry_out(Intent::Audition(rimshot), &mut host);
    assert_eq!(view.auditions.playing(), Some(rimshot));
    view.stop_all();
    assert_eq!(view.auditions.playing(), None);
}

#[test]
fn an_audition_plays_at_the_master_gain_and_the_row_gain() {
    let text = format!(
        "master_gain = 0.8\n{}",
        "[[sound]]\nname = \"Mine\"\npath = \"builtin:demo\"\ngain = 0.7\n"
    );
    let mut host = FakeHost::of(&text);
    let mut view = view(&host);
    let rimshot = view.model.rows()[0].id;
    let mine = view.model.rows().last().unwrap().id;
    view.carry_out(Intent::Audition(mine), &mut host);
    view.carry_out(Intent::Audition(rimshot), &mut host);
    assert_eq!(
        view.auditions.spawner().volumes,
        [
            AuditionVolume {
                master: 0.8,
                gain: 0.7,
            },
            // A built-in without an entry plays at its own gain of 1.0.
            AuditionVolume {
                master: 0.8,
                gain: 1.0,
            },
        ]
    );
}

/// The default list plus one user entry, "Mine" (entry 0).
const WITH_MINE: &str = "[[sound]]\nname = \"Mine\"\npath = \"builtin:demo\"\n";

#[test]
fn a_failed_edit_shows_its_error_until_an_edit_succeeds() {
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    let mut view = view(&host);
    host.next_edit = Some(Err(write_failure()));
    view.carry_out(Intent::VolumeCommit(VolumeControl::Sounds, 0.75), &mut host);
    assert_eq!(
        view.message.as_deref(),
        Some("failed to write config /cfg/config.toml: disk full")
    );

    view.carry_out(Intent::VolumeCommit(VolumeControl::Sounds, 0.25), &mut host);
    assert_eq!(view.message, None);
}

/// A save of `/cfg/config.toml` that failed to write: the disk is full.
fn write_failure() -> EditFailure {
    EditFailure::Update {
        path: PathBuf::from("/cfg/config.toml"),
        step: UpdateStep::Write("disk full".to_owned()),
    }
}

/// The message bar shows a failed edit in the view's language: the
/// app-written layers translated, the path and the io detail as they are.
#[test]
fn the_message_bar_shows_a_failed_edit_in_the_views_language() {
    let cases = [
        (
            Lang::En,
            write_failure(),
            "failed to write config /cfg/config.toml: disk full",
        ),
        (
            Lang::Ru,
            write_failure(),
            "не удалось записать конфигурацию /cfg/config.toml: disk full",
        ),
        (
            Lang::En,
            EditFailure::Refused(Refusal::Broken),
            "the config file has an error; fix it and reload the config before editing",
        ),
        (
            Lang::Ru,
            EditFailure::Refused(Refusal::Broken),
            "в файле конфигурации ошибка; исправьте её и перечитайте конфигурацию, \
             прежде чем что-то менять",
        ),
        (
            Lang::Ru,
            EditFailure::Edit {
                path: PathBuf::from("/cfg/config.toml"),
                error: crate::config_edit::EditError::TargetChanged,
            },
            "не удалось изменить конфигурацию /cfg/config.toml: звук тем временем изменился \
             в файле конфигурации; перечитайте конфигурацию и попробуйте снова",
        ),
        (
            Lang::Ru,
            EditFailure::Mic(MicRefusal),
            "Нет виртуального микрофона: сначала установите его",
        ),
    ];
    for (lang, failure, expected) in cases {
        let ctx = themed(egui::Theme::Light);
        let mut host = FakeHost::of(config::DEFAULT_CONFIG);
        let mut view = view_on(&host, ViewPlatform { lang, ..PLATFORM });
        host.next_edit = Some(Err(failure));
        view.carry_out(Intent::VolumeCommit(VolumeControl::Sounds, 0.75), &mut host);
        assert_eq!(view.message.as_deref(), Some(expected), "{lang:?}");
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert!(
            matches!(painted(expected).look, widgets::Look::Message { .. }),
            "{lang:?}"
        );
    }
}

/// A failed reload shows its error on the message bar and in the banner,
/// both in the view's language; the TOML detail and the path stay as
/// they are.
#[test]
fn a_failed_reload_shows_in_the_banner_and_the_message_bar_in_the_views_language() {
    let detail = "TOML parse error at line 3, column 7";
    let cases = [
        (
            Lang::En,
            format!("failed to parse config /cfg/config.toml: invalid config: {detail}"),
        ),
        (
            Lang::Ru,
            format!(
                "не удалось разобрать конфигурацию /cfg/config.toml: ошибка в конфигурации: \
                 {detail}"
            ),
        ),
    ];
    for (lang, expected) in cases {
        let ctx = themed(egui::Theme::Dark);
        let mut host = FakeHost::of(config::DEFAULT_CONFIG);
        let mut view = view_on(&host, ViewPlatform { lang, ..PLATFORM });
        host.next_reload = Some(Err(detail.to_owned()));
        view.carry_out(Intent::Reload, &mut host);
        assert_eq!(view.message.as_deref(), Some(expected.as_str()), "{lang:?}");
        frame(&ctx, &mut view, &mut host, Vec::new());
        let banner = view.last_banner.clone().expect("the banner was drawn");
        assert_eq!(banner.error, expected, "{lang:?}");
        assert!(
            matches!(painted(&expected).look, widgets::Look::Message { .. }),
            "{lang:?}"
        );
    }
}

#[test]
fn removing_a_row_whose_rename_the_click_committed_targets_the_renamed_entry() {
    let mut host = FakeHost::of(WITH_MINE);
    let mut view = view(&host);
    let mine = view.model.rows().last().unwrap().id;

    // The click on remove takes the focus from the edited name, so the
    // frame commits the rename first, then removes.
    view.carry_out(Intent::SetName(mine, "Yours".to_owned()), &mut host);
    let renamed = WITH_MINE.replace("Mine", "Yours");
    host.next_edit = Some(Ok((renamed.clone(), ListChange::Metadata)));
    view.carry_out(Intent::CommitName(mine), &mut host);
    view.carry_out(Intent::Remove(mine), &mut host);

    let raw = config::parse(&renamed).unwrap();
    assert_eq!(host.edits.len(), 2);
    assert_eq!(
        host.edits[1],
        ConfigEdit::RemoveSound {
            target: EntryTarget::Entry {
                index: 0,
                expected: raw.sounds[0].clone(),
            },
        }
    );
    assert_eq!(view.message, None);
}

#[test]
fn removing_a_row_stops_only_its_audition_and_ends_its_capture() {
    let mut host = FakeHost::of(WITH_MINE);
    let mut view = view(&host);
    let rows = view.model.rows();
    let mine = rows.last().unwrap().id;
    assert_eq!(rows.last().unwrap().name, "Mine");

    // A capture aimed at the removed row ends with one resume.
    view.carry_out(Intent::Audition(mine), &mut host);
    view.carry_out(Intent::Capture(CaptureTarget::Sound(mine)), &mut host);
    host.next_edit = Some(Ok((String::new(), ListChange::Removed(0))));
    view.carry_out(Intent::Remove(mine), &mut host);
    assert_eq!(view.auditions.playing(), None);
    assert_eq!(view.capture.target(), None);
    assert_eq!(host.resumes, 1);
    assert!(view.model.rows().iter().all(|row| row.id != mine));

    // Another row's audition and capture survive a removal.
    let mut host = FakeHost::of(WITH_MINE);
    let mut other = self::view(&host);
    let rimshot = other.model.rows()[0].id;
    let mine = other.model.rows().last().unwrap().id;
    other.carry_out(Intent::Audition(rimshot), &mut host);
    other.carry_out(Intent::Capture(CaptureTarget::Sound(rimshot)), &mut host);
    host.next_edit = Some(Ok((String::new(), ListChange::Removed(0))));
    other.carry_out(Intent::Remove(mine), &mut host);
    assert_eq!(other.auditions.playing(), Some(rimshot));
    assert_eq!(other.capture.target(), Some(CaptureTarget::Sound(rimshot)));
    assert_eq!(host.resumes, 0);
}

#[test]
fn a_reload_stops_the_audition_and_ends_the_capture() {
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    let mut view = view(&host);
    let rimshot = view.model.rows()[0].id;
    view.carry_out(Intent::Audition(rimshot), &mut host);
    view.carry_out(Intent::Capture(CaptureTarget::StopAll), &mut host);
    view.message = Some("an old failure".to_string());

    host.next_reload = Some(Ok(config::DEFAULT_CONFIG.to_string()));
    view.carry_out(Intent::Reload, &mut host);
    assert_eq!(view.auditions.playing(), None);
    assert_eq!(view.capture.target(), None);
    assert_eq!(host.resumes, 1);
    assert_eq!(view.message, None);
    // Every row has a fresh id.
    assert!(view.model.rows().iter().all(|row| row.id != rimshot));
}

#[test]
fn a_failed_reload_shows_the_error_and_ends_the_capture_of_the_broken_config() {
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    let mut view = view(&host);
    let rimshot = view.model.rows()[0].id;
    view.carry_out(Intent::Audition(rimshot), &mut host);
    view.carry_out(Intent::Capture(CaptureTarget::StopAll), &mut host);

    host.next_reload = Some(Err("bad toml".to_string()));
    view.carry_out(Intent::Reload, &mut host);
    assert_eq!(
        view.message.as_deref(),
        Some("failed to parse config /cfg/config.toml: invalid config: bad toml")
    );
    assert_eq!(view.capture.target(), None);
    assert_eq!(host.resumes, 1);
    // The board was kept, so its ids and the audition still stand.
    assert_eq!(view.auditions.playing(), Some(rimshot));
}

#[test]
fn a_volume_draft_commits_once_and_is_dropped() {
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    let mut view = view(&host);
    view.carry_out(Intent::VolumeDraft(VolumeControl::CallMic, 0.75), &mut host);
    assert!(host.edits.is_empty());
    assert_eq!(view.volume_draft, Some((VolumeControl::CallMic, 0.75)));
    view.carry_out(
        Intent::VolumeCommit(VolumeControl::CallMic, 0.75),
        &mut host,
    );
    assert_eq!(host.edits, vec![ConfigEdit::SetMicInputGain(0.75)]);
    assert_eq!(view.volume_draft, None);

    // Hiding and a reload drop a draft too.
    view.carry_out(Intent::VolumeDraft(VolumeControl::Sounds, 0.3), &mut host);
    view.drop_drafts();
    assert_eq!(view.volume_draft, None);
    view.carry_out(Intent::VolumeDraft(VolumeControl::Sounds, 0.3), &mut host);
    view.config_reloaded(&mut host, true);
    assert_eq!(view.volume_draft, None);
}

/// The volume tests' file: master 0.8, `sound_gain` 0.7, `mic_gain` 1.3.
const VOLUMES: &str = "master_gain = 0.8\n[mic]\nsound_gain = 0.7\nmic_gain = 1.3\n";

const CONTROLS: [VolumeControl; 3] = [
    VolumeControl::Sounds,
    VolumeControl::CallSounds,
    VolumeControl::CallMic,
];

/// Runs one frame of `view` in a window of `size`.
fn frame_sized(
    ctx: &egui::Context,
    view: &mut WindowView<FakeSpawner>,
    host: &mut FakeHost,
    size: Size,
    events: Vec<Event>,
) {
    ctx.run_ui(input_sized(size, events), |ui| view.ui(ui, host))
        .drop_without_applying_deltas();
}

/// A view of `host`'s config, laid out by two frames.
fn volume_view(host: &mut FakeHost) -> (egui::Context, WindowView<FakeSpawner>) {
    let ctx = egui::Context::default();
    setup_context(&ctx);
    let mut view = view(host);
    frame(&ctx, &mut view, host, Vec::new());
    frame(&ctx, &mut view, host, Vec::new());
    (ctx, view)
}

/// The slider of `control` the last frame drew.
fn slider(view: &WindowView<FakeSpawner>, control: VolumeControl) -> SliderRecord {
    *view
        .last_sliders
        .iter()
        .find(|record| record.control == control)
        .expect("the slider was drawn")
}

/// Where the handle of a slider drawn in `rect` sits at `position`: the
/// painted handle's centre, which is egui's own (a circle handle, its
/// range inset by its radius, the rect's height / 2.5).
fn handle_at(rect: egui::Rect, position: f32) -> egui::Pos2 {
    let x = crate::window::layout::slider_handle_x(
        rect.left(),
        rect.width(),
        rect.height(),
        position,
        SLIDER_MAX,
    );
    egui::pos2(x, rect.center().y)
}

fn pointer(pos: egui::Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

/// Drags `control`'s handle from its committed position to `to`
/// through two moves, then releases it; returns the edits made before
/// the release.
fn drag_slider(
    ctx: &egui::Context,
    view: &mut WindowView<FakeSpawner>,
    host: &mut FakeHost,
    control: VolumeControl,
    to: f32,
) -> Vec<ConfigEdit> {
    let rect = slider(view, control).rect;
    let from = handle_at(rect, view.model.volume(control).position);
    let middle = handle_at(rect, (view.model.volume(control).position + to) / 2.0);
    let end = handle_at(rect, to);
    frame(
        ctx,
        view,
        host,
        vec![Event::PointerMoved(from), pointer(from, true)],
    );
    frame(ctx, view, host, vec![Event::PointerMoved(middle)]);
    frame(ctx, view, host, vec![Event::PointerMoved(end)]);
    let during = host.edits.clone();
    frame(ctx, view, host, vec![pointer(end, false)]);
    frame(ctx, view, host, Vec::new());
    during
}

/// Presses and releases `control`'s handle without moving.
fn press_handle(
    ctx: &egui::Context,
    view: &mut WindowView<FakeSpawner>,
    host: &mut FakeHost,
    control: VolumeControl,
) {
    let rect = slider(view, control).rect;
    let at = handle_at(rect, view.model.volume(control).position);
    frame(
        ctx,
        view,
        host,
        vec![Event::PointerMoved(at), pointer(at, true)],
    );
    frame(ctx, view, host, vec![pointer(at, false)]);
    frame(ctx, view, host, Vec::new());
}

/// Gives `control`'s slider the keyboard focus, drawing one frame.
fn focus_slider(
    ctx: &egui::Context,
    view: &mut WindowView<FakeSpawner>,
    host: &mut FakeHost,
    control: VolumeControl,
) {
    let id = slider(view, control).id;
    ctx.memory_mut(|memory| memory.request_focus(id));
    frame(ctx, view, host, Vec::new());
    assert!(
        ctx.memory(|memory| memory.has_focus(id)),
        "{control:?} has the focus"
    );
}

#[test]
fn the_panel_shows_the_three_committed_volumes() {
    let mut host = FakeHost::of(VOLUMES);
    let (_ctx, view) = volume_view(&mut host);
    let readouts: Vec<_> = view
        .last_readouts
        .iter()
        .map(|(control, text, _)| (*control, text.as_str()))
        .collect();
    assert_eq!(
        readouts,
        [
            (VolumeControl::Sounds, "80%"),
            (VolumeControl::CallSounds, "70%"),
            (VolumeControl::CallMic, "130%"),
        ]
    );
    let order: Vec<_> = view
        .last_sliders
        .iter()
        .map(|record| record.control)
        .collect();
    assert_eq!(order, CONTROLS);
    assert!(view.last_sliders.iter().all(|record| record.enabled));
}

#[test]
fn each_slider_makes_exactly_its_edit_on_release() {
    for (control, edit) in [
        (VolumeControl::Sounds, ConfigEdit::SetMasterGain(1.5)),
        (VolumeControl::CallSounds, ConfigEdit::SetMicSoundGain(1.5)),
        (VolumeControl::CallMic, ConfigEdit::SetMicInputGain(1.5)),
    ] {
        let mut host = FakeHost::of(VOLUMES);
        let (ctx, mut view) = volume_view(&mut host);
        let during = drag_slider(&ctx, &mut view, &mut host, control, 1.5);
        assert!(during.is_empty(), "{control:?}: {during:?}");
        assert_eq!(host.edits, [edit], "{control:?}");
        assert_eq!(view.volume_draft, None, "{control:?}");
    }
}

#[test]
fn the_readout_follows_the_draft_while_dragging() {
    let mut host = FakeHost::of(VOLUMES);
    let (ctx, mut view) = volume_view(&mut host);
    let rect = slider(&view, VolumeControl::CallMic).rect;
    let from = handle_at(rect, 1.3);
    let to = handle_at(rect, 0.5);
    frame(
        &ctx,
        &mut view,
        &mut host,
        vec![Event::PointerMoved(from), pointer(from, true)],
    );
    frame(&ctx, &mut view, &mut host, vec![Event::PointerMoved(to)]);
    frame(&ctx, &mut view, &mut host, Vec::new());
    let readout = view
        .last_readouts
        .iter()
        .find(|(control, ..)| *control == VolumeControl::CallMic)
        .map(|(_, text, _)| text.clone());
    assert_eq!(readout.as_deref(), Some("50%"));
    assert!(host.edits.is_empty());
}

#[test]
fn an_arrow_key_on_a_focused_slider_makes_one_edit() {
    let mut host = FakeHost::of(VOLUMES);
    let (ctx, mut view) = volume_view(&mut host);
    focus_slider(&ctx, &mut view, &mut host, VolumeControl::Sounds);
    assert!(host.edits.is_empty());
    frame(
        &ctx,
        &mut view,
        &mut host,
        vec![key(egui::Key::ArrowLeft, egui::Modifiers::NONE)],
    );
    frame(&ctx, &mut view, &mut host, Vec::new());
    assert_eq!(host.edits, [ConfigEdit::SetMasterGain(0.79)]);
}

#[test]
fn a_press_and_release_without_movement_makes_no_edit() {
    let mut host = FakeHost::of(VOLUMES);
    let (ctx, mut view) = volume_view(&mut host);
    for control in CONTROLS {
        press_handle(&ctx, &mut view, &mut host, control);
    }
    assert!(host.edits.is_empty(), "{:?}", host.edits);
}

#[test]
fn the_readout_shows_the_committed_volume_after_a_release() {
    let mut host = FakeHost::of(VOLUMES);
    let (ctx, mut view) = volume_view(&mut host);
    let saved = VOLUMES.replace("master_gain = 0.8", "master_gain = 1.5");
    host.next_edit = Some(Ok((saved, ListChange::Metadata)));
    drag_slider(&ctx, &mut view, &mut host, VolumeControl::Sounds, 1.5);
    assert_eq!(host.edits, [ConfigEdit::SetMasterGain(1.5)]);
    assert_eq!(view.volume_draft, None);
    assert_eq!(view.model.volume(VolumeControl::Sounds).gain, 1.5);
    assert_eq!(view.last_readouts[0].1, "150%");
    // A later frame without input makes no second edit.
    frame(&ctx, &mut view, &mut host, Vec::new());
    assert_eq!(host.edits.len(), 1);
}

/// Gains off the slider's 0.01 grid, half-percent ones included.
const OFF_GRID: &str = "master_gain = 0.105\n[mic]\nsound_gain = 0.333\nmic_gain = 1.335\n";

#[test]
fn gains_off_the_slider_grid_are_never_saved_without_input() {
    let mut host = FakeHost::of(OFF_GRID);
    let (ctx, mut view) = volume_view(&mut host);
    for _ in 0..3 {
        frame(&ctx, &mut view, &mut host, Vec::new());
    }
    assert!(host.edits.is_empty(), "{:?}", host.edits);
    assert_eq!(view.volume_draft, None);
    // Focus and a press at the handle save nothing either.
    for control in CONTROLS {
        focus_slider(&ctx, &mut view, &mut host, control);
        press_handle(&ctx, &mut view, &mut host, control);
    }
    assert!(host.edits.is_empty(), "{:?}", host.edits);
}

#[test]
fn a_drag_keeps_its_draft_beside_gains_off_the_grid() {
    let mut host = FakeHost::of(OFF_GRID);
    let (ctx, mut view) = volume_view(&mut host);
    let rect = slider(&view, VolumeControl::Sounds).rect;
    let from = handle_at(rect, 0.105);
    let to = handle_at(rect, 1.5);
    frame(
        &ctx,
        &mut view,
        &mut host,
        vec![Event::PointerMoved(from), pointer(from, true)],
    );
    frame(&ctx, &mut view, &mut host, vec![Event::PointerMoved(to)]);
    frame(&ctx, &mut view, &mut host, Vec::new());
    assert_eq!(view.last_readouts[0].1, "150%");
    assert!(host.edits.is_empty(), "{:?}", host.edits);
    frame(&ctx, &mut view, &mut host, vec![pointer(to, false)]);
    frame(&ctx, &mut view, &mut host, Vec::new());
    assert_eq!(host.edits, [ConfigEdit::SetMasterGain(1.5)]);
}

#[test]
fn every_slider_is_disabled_while_the_config_is_broken() {
    let mut host = FakeHost::of(VOLUMES);
    let (ctx, mut view) = volume_view(&mut host);
    host.next_reload = Some(Err("bad toml".to_owned()));
    view.carry_out(Intent::Reload, &mut host);
    frame(&ctx, &mut view, &mut host, Vec::new());
    assert_eq!(view.last_sliders.len(), 3);
    assert!(view.last_sliders.iter().all(|record| !record.enabled));
    // A drag changes nothing.
    drag_slider(&ctx, &mut view, &mut host, VolumeControl::Sounds, 1.5);
    assert!(host.edits.is_empty(), "{:?}", host.edits);
}

#[test]
fn a_master_gain_above_the_slider_survives_focus_presses_and_other_edits() {
    let text = VOLUMES.replace("master_gain = 0.8", "master_gain = 3.5");
    let mut host = FakeHost::of(&text);
    let (ctx, mut view) = volume_view(&mut host);
    assert_eq!(view.last_readouts[0].1, "350%");
    focus_slider(&ctx, &mut view, &mut host, VolumeControl::Sounds);
    press_handle(&ctx, &mut view, &mut host, VolumeControl::Sounds);
    drag_slider(&ctx, &mut view, &mut host, VolumeControl::CallSounds, 1.5);
    assert_eq!(host.edits, [ConfigEdit::SetMicSoundGain(1.5)]);
    assert_eq!(view.last_readouts[0].1, "350%");
}

#[test]
fn the_call_sliders_save_with_the_mic_off_and_the_device_absent() {
    for presence in [Presence::Present, Presence::Absent] {
        let mut host = FakeHost::of(VOLUMES);
        host.presence = presence;
        let (ctx, mut view) = volume_view(&mut host);
        assert!(!view.model.mic_enabled());
        let box_enabled = view.last_mic_box.map(|(_, enabled)| enabled);
        assert_eq!(box_enabled, Some(presence == Presence::Present));
        assert!(view.last_sliders.iter().all(|record| record.enabled));
        drag_slider(&ctx, &mut view, &mut host, VolumeControl::CallSounds, 1.0);
        drag_slider(&ctx, &mut view, &mut host, VolumeControl::CallMic, 0.5);
        assert_eq!(
            host.edits,
            [
                ConfigEdit::SetMicSoundGain(1.0),
                ConfigEdit::SetMicInputGain(0.5),
            ],
            "{presence:?}"
        );
    }
}

#[test]
fn the_volume_texts_fit_their_cells() {
    let mut host = FakeHost::of(VOLUMES);
    let (ctx, _view) = volume_view(&mut host);
    let font = ctx.global_style().text_styles[&TextStyle::Body].clone();
    let width = measure(&ctx, &font);
    // The readouts are monospace.
    let mono = ctx.global_style().text_styles[&TextStyle::Monospace].clone();
    let mono_width = measure(&ctx, &mono);
    for lang in [Lang::En, Lang::Ru] {
        let widths = Widths::of(lang);
        for control in CONTROLS {
            let label = volume_texts(control).0.render(lang);
            assert!(
                width(&label) <= widths.volume_label,
                "{lang:?}: {label} is {} wide",
                width(&label)
            );
        }
        assert!(
            mono_width("400%") <= widths.percent,
            "{lang:?}: 400% is {}",
            mono_width("400%")
        );
    }
}

/// The volume panel at the minimum size, without and with the
/// missing-device block and the post-install note: the sliders stay in
/// the window, clear of the header, the block and the note, and a
/// scroll over the list does not move them.
#[test]
fn the_sliders_stay_in_place_at_the_minimum_size() {
    for with_block in [false, true] {
        let mut host = FakeHost::of(VOLUMES);
        if with_block {
            host.presence = Presence::Absent;
            host.note = Some(PostInstallNote::default());
        }
        let ctx = egui::Context::default();
        setup_context(&ctx);
        let mut view = view(&host);
        for _ in 0..2 {
            frame_sized(&ctx, &mut view, &mut host, MIN_SIZE, Vec::new());
        }
        let window =
            egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(MIN_SIZE.width, MIN_SIZE.height));
        let header = view.last_header.expect("the header was drawn");
        let others: Vec<egui::Rect> = [Some(header), view.last_block_rect, view.last_note_rect]
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(others.len(), if with_block { 3 } else { 1 });
        assert_eq!(view.last_sliders.len(), 3);
        for record in &view.last_sliders {
            assert!(
                window.contains_rect(record.rect),
                "{:?} at {:?}, block {with_block}",
                record.control,
                record.rect
            );
            for other in &others {
                assert!(
                    !record.rect.intersects(*other),
                    "{:?} at {:?} meets {other:?}, block {with_block}",
                    record.control,
                    record.rect
                );
            }
        }
        // No horizontal overflow: every readout ends inside the margin.
        for (control, _, rect) in &view.last_readouts {
            assert!(
                rect.right() <= MIN_SIZE.width - MARGIN + 0.5,
                "{control:?} readout at {rect:?}, block {with_block}"
            );
        }

        let before: Vec<egui::Rect> = view.last_sliders.iter().map(|record| record.rect).collect();
        assert_eq!(view.last_list_offset, 0.0);
        let over_list = egui::pos2(MIN_SIZE.width / 2.0, MIN_SIZE.height - 30.0);
        let wheel = Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -200.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        };
        frame_sized(
            &ctx,
            &mut view,
            &mut host,
            MIN_SIZE,
            vec![Event::PointerMoved(over_list), wheel],
        );
        for _ in 0..3 {
            frame_sized(&ctx, &mut view, &mut host, MIN_SIZE, Vec::new());
        }
        // The list did scroll, and the sliders stayed.
        assert!(
            view.last_list_offset > 0.0,
            "the list scrolled, block {with_block}"
        );
        let after: Vec<egui::Rect> = view.last_sliders.iter().map(|record| record.rect).collect();
        assert_eq!(before, after, "block {with_block}");
    }
}

/// At the minimum size the block and the note do not fit under the
/// volume panel: they scroll in their own area, so the list keeps its
/// room and the install button and the note's Dismiss can each be
/// scrolled fully into view.
#[test]
fn the_block_and_the_note_stay_reachable_at_the_minimum_size() {
    let ctx = egui::Context::default();
    setup_context(&ctx);
    assert_block_and_note_reachable(&ctx, Lang::En);
}

/// In Russian the chip takes a second header row at the minimum size;
/// with the block and the note (no report, no Wayland notice, no
/// message) the list still keeps two row pitches, and the install button
/// and Dismiss still come into view, in each theme.
#[test]
fn the_block_and_the_note_stay_reachable_at_the_minimum_size_in_russian() {
    for theme in THEMES {
        assert_block_and_note_reachable(&themed(theme), Lang::Ru);
    }
}

/// The block and the note at the minimum size in `lang`: the list keeps
/// two row pitches beside the notices, and the install button and the
/// note's Dismiss each come wholly into view as the notices scroll.
fn assert_block_and_note_reachable(ctx: &egui::Context, lang: Lang) {
    let ctx = ctx.clone();
    let mut host = FakeHost::of(VOLUMES);
    host.presence = Presence::Absent;
    host.note = Some(PostInstallNote::default());
    let mut view = view_on(&host, ViewPlatform { lang, ..PLATFORM });
    for _ in 0..2 {
        frame_sized(&ctx, &mut view, &mut host, MIN_SIZE, Vec::new());
    }
    let rows = match lang {
        Lang::En => HeaderRows::One,
        Lang::Ru => HeaderRows::Two,
    };
    assert_eq!(view.last_header_rows, Some(rows), "{lang:?}");
    let window =
        egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(MIN_SIZE.width, MIN_SIZE.height));
    let notices = view.last_notices_rect.expect("the notices were drawn");
    assert!(
        window.contains_rect(notices),
        "{lang:?}: notices at {notices:?}"
    );
    let list = view.last_list_rect.expect("the list was drawn");
    assert!(
        list.height() >= 2.0 * ROW_PITCH && window.contains_rect(list),
        "{lang:?}: list at {list:?}"
    );
    assert!(!notices.intersects(list.shrink(1.0)), "{lang:?}");

    let (mut button_seen, mut dismiss_seen) = (false, false);
    let inside = egui::pos2(notices.center().x, notices.center().y);
    for _ in 0..20 {
        let (button, _) = view.last_install_button.expect("the button was drawn");
        let (_, dismiss) = view.last_note.clone().expect("the note was drawn");
        button_seen |= notices.contains_rect(button);
        dismiss_seen |= notices.contains_rect(dismiss);
        let wheel = Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -20.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        };
        frame_sized(
            &ctx,
            &mut view,
            &mut host,
            MIN_SIZE,
            vec![Event::PointerMoved(inside), wheel],
        );
        for _ in 0..2 {
            frame_sized(&ctx, &mut view, &mut host, MIN_SIZE, Vec::new());
        }
    }
    assert!(button_seen, "{lang:?}: the install button came into view");
    assert!(dismiss_seen, "{lang:?}: the note's Dismiss came into view");
}

#[test]
fn the_settings_page_has_no_volume_slider() {
    let mut host = FakeHost::of(VOLUMES);
    let (ctx, mut view) = volume_view(&mut host);
    view.carry_out(Intent::SwitchPage, &mut host);
    frame(&ctx, &mut view, &mut host, Vec::new());
    assert!(view.last_sliders.is_empty());
    assert!(view.last_readouts.is_empty());
}

#[test]
fn the_open_report_requests_one_probe_per_tick() {
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    let mut view = view(&host);
    let now = Instant::now();
    view.tick(&mut host, now);
    assert!(host.probes.is_empty());
    view.carry_out(Intent::ToggleReport, &mut host);
    view.tick(&mut host, now);
    view.tick(&mut host, now);
    assert_eq!(host.probes, vec![0]);
    assert_eq!(view.next_due(now), None);
}

#[test]
fn block_on_waits_for_a_wake_from_another_thread() {
    struct Flag {
        set: Arc<AtomicBool>,
        started: bool,
    }

    impl Future for Flag {
        type Output = &'static str;

        fn poll(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut TaskContext<'_>,
        ) -> Poll<Self::Output> {
            if self.set.load(Ordering::SeqCst) {
                return Poll::Ready("done");
            }
            if !self.started {
                self.started = true;
                let set = Arc::clone(&self.set);
                let waker = cx.waker().clone();
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(20));
                    set.store(true, Ordering::SeqCst);
                    waker.wake();
                });
            }
            Poll::Pending
        }
    }

    let future = Flag {
        set: Arc::new(AtomicBool::new(false)),
        started: false,
    };
    let (sender, received) = mpsc::channel();
    spawn_blocking_on(future, move |output| sender.send(output).unwrap()).unwrap();
    assert_eq!(
        received.recv_timeout(Duration::from_secs(5)).unwrap(),
        "done"
    );
    assert_eq!(block_on(async { 7 }), 7);
}

/// Every indicator the chip can show: each live status with the mic on,
/// and the mic off.
fn every_indicator() -> Vec<Indicator> {
    every_indicator_input()
        .iter()
        .map(|(enabled, status)| mic_indicator(*enabled, status))
        .collect()
}

/// The inputs of [`every_indicator`]: whether the mic is on, and its
/// status.
fn every_indicator_input() -> Vec<(bool, MicStatus)> {
    let active = |capture| MicStatus::Active {
        device: "Cable".into(),
        capture,
    };
    let mut statuses = vec![
        MicStatus::Off,
        MicStatus::Starting,
        MicStatus::NotFound("Cable".to_string()),
        MicStatus::Failed("boom".to_string()),
        active(CaptureStatus::Running("Built-in".into())),
        active(CaptureStatus::Starting),
        active(CaptureStatus::Disabled),
    ];
    for kind in [
        BuildErrorKind::NoDevice,
        BuildErrorKind::DeviceNotFound,
        BuildErrorKind::FeedbackExcluded,
        BuildErrorKind::UnsupportedFormat,
        BuildErrorKind::Backend,
    ] {
        statuses.push(active(CaptureStatus::Unavailable {
            kind,
            error: "boom".to_string(),
        }));
    }
    let mut inputs: Vec<(bool, MicStatus)> =
        statuses.into_iter().map(|status| (true, status)).collect();
    inputs.push((false, MicStatus::Off));
    inputs
}

#[test]
fn every_indicator_state_has_a_chip_text_without_a_glyph_dot() {
    let indicators = every_indicator();
    for state in [
        IndicatorState::Off,
        IndicatorState::Starting,
        IndicatorState::On,
        IndicatorState::Problem,
    ] {
        assert!(
            indicators.iter().any(|indicator| indicator.state == state),
            "no indicator in {state:?}"
        );
    }
    for indicator in &indicators {
        for lang in Lang::ALL {
            let text = chip_text(indicator, lang);
            assert_eq!(text, indicator.text.render(lang));
            assert!(!text.contains('●'), "{text:?} draws the dot as a glyph");
        }
    }
}

/// Every hotkey label the window can show, in both styles: each key
/// `key_label` names specially (and a few plain ones) under every
/// modifier.
fn every_hotkey_label() -> Vec<String> {
    use global_hotkey::hotkey::{Code, HotKey, Modifiers};
    let codes = [
        Code::Digit1,
        Code::KeyA,
        Code::F1,
        Code::F12,
        Code::Numpad0,
        Code::Insert,
        Code::Minus,
        Code::Equal,
        Code::BracketLeft,
        Code::BracketRight,
        Code::Backslash,
        Code::Semicolon,
        Code::Quote,
        Code::Backquote,
        Code::Comma,
        Code::Period,
        Code::Slash,
        Code::Space,
        Code::ArrowUp,
        Code::ArrowDown,
        Code::ArrowLeft,
        Code::ArrowRight,
        Code::Enter,
        Code::Tab,
        Code::Backspace,
        Code::Delete,
        Code::Escape,
        Code::Home,
        Code::End,
        Code::PageUp,
        Code::PageDown,
    ];
    let mods = Modifiers::CONTROL | Modifiers::ALT | Modifiers::SHIFT | Modifiers::META;
    let styles = [
        HotkeyStyle::Symbols,
        HotkeyStyle::Text { meta: "Win" },
        HotkeyStyle::Text { meta: "Super" },
    ];
    let mut labels = Vec::new();
    for style in styles {
        for code in codes {
            labels.push(hotkey_label_of(HotKey::new(Some(mods), code), style));
        }
        labels.push(hotkey_label("CmdOrCtrl+Shift+1", style));
    }
    labels
}

/// Every fixed string the window renders, with the font family it is
/// rendered in. Add each new fixed text here.
fn fixed_ui_strings() -> Vec<(String, FontFamily)> {
    let proportional = [
        "350%",
        en(Text::BlockInstallVbCable),
        en(Text::BlockDownloadVbCable),
        en(Text::NoteVbCableInstalled),
        en(Text::BlockRestartNeeded),
        en(Text::BlockSetupSlow),
        en(Text::BlockAlreadyRunning),
        en(Text::BlockInstallDriver),
        en(Text::NoteDriverInstalled),
        en(Text::NoteMicAccessDenied),
        en(Text::BlockDriverLine),
        en(Text::BlockDriverApproval),
        en(Text::BlockEnablesWhenDone),
        en(Text::BlockAuthorizing),
        en(Text::BlockConfirmingRestart),
        en(Text::BlockDetectingDriver),
        en(Text::BlockRestartFailed),
        en(Text::BlockReplacementUnconfirmed),
        en(Text::BlockDeviceNotDetected),
        en(Text::BlockDenied),
        en(Text::BlockNothingInPlace),
        en(Text::BlockNoPrivileges),
    ];
    let mut strings: Vec<(String, FontFamily)> = proportional
        .iter()
        .map(|text| (text.to_string(), FontFamily::Proportional))
        .collect();
    // The list's count is digits.
    strings.push(("0123456789".to_owned(), FontFamily::Proportional));
    // The monospace texts: the volume readouts, the mic report (with this
    // platform's missing-device hint), the banner's error and paths, whole
    // and elided.
    for gain in [0.0, 0.05, 0.5, 1.0, 1.35, SLIDER_MAX, 4.0] {
        strings.push((percent_text(gain), FontFamily::Monospace));
    }
    for lang in Lang::ALL {
        for hint in [
            PLATFORM.missing_hint,
            DRIVER_PLATFORM.missing_hint,
            crate::platform::virtual_device_missing_hint(),
        ] {
            let report = crate::mic_report::format_mic_check(&probe_result(0, 3).check, hint, lang);
            strings.push((report.text, FontFamily::Monospace));
        }
    }
    strings.push((
        "TOML parse error at line 3, column 7\n  |\n3 | name = \"Rimshot\n  |       ^\n\
         invalid basic string, expected `\"`"
            .to_owned(),
        FontFamily::Monospace,
    ));
    for path in [
        "/home/someone/.config/sound-babound/config.toml",
        "/Users/someone/Library/Application Support/sound-babound/config.toml",
        "C:\\Users\\someone\\AppData\\Roaming\\sound-babound\\config\\config.toml",
    ] {
        strings.push((path.to_owned(), FontFamily::Monospace));
        let elided = elide_middle(path, 120.0, |text: &str| 7.0 * text.chars().count() as f32);
        assert!(elided.tooltip.is_some(), "{path} was cut");
        strings.push((elided.text, FontFamily::Monospace));
    }
    // The texts converted to the catalogue, in both languages.
    for lang in Lang::ALL {
        for indicator in every_indicator() {
            strings.push((chip_text(&indicator, lang), FontFamily::Proportional));
        }
        for text in [MicRefusal.text(), Text::ChipTooltip] {
            strings.push((text.render(lang), FontFamily::Proportional));
        }
        // Every painting of every entry; captions are drawn upper-cased.
        for sample in Text::samples() {
            for paint in sample.paints {
                let text = sample.text.render(lang);
                match paint {
                    crate::text::Paint::Proportional => {
                        strings.push((text, FontFamily::Proportional));
                    }
                    crate::text::Paint::Caption => {
                        strings.push((text.to_uppercase(), FontFamily::Proportional));
                    }
                    crate::text::Paint::Monospace => {
                        strings.push((text, FontFamily::Monospace));
                    }
                    crate::text::Paint::NotPainted => {}
                }
            }
        }
    }
    // The formatted error messages, in both languages: the message bar's
    // (proportional) and the banner's inset (monospace), with real io,
    // TOML and path details.
    let load_errors = [
        parse_error(
            "TOML parse error at line 3, column 7\nexpected `=`",
            "/Users/someone/Library/Application Support/sound-babound/config.toml",
        ),
        ConfigLoadError {
            path: PathBuf::from("C:\\Users\\someone\\AppData\\Roaming\\config.toml"),
            kind: ConfigLoadKind::Read("Access is denied. (os error 5)".to_owned()),
        },
    ];
    for lang in Lang::ALL {
        let mut messages = vec![
            write_failure().text().render(lang),
            read_only_config().text().render(lang),
            EditFailure::Refused(Refusal::Broken).text().render(lang),
            EditFailure::Refused(Refusal::NoConfigFile)
                .text()
                .render(lang),
            EditFailure::Refused(Refusal::ShuttingDown)
                .text()
                .render(lang),
            EditFailure::Mic(MicRefusal).text().render(lang),
            AuditionError::CannotPlay {
                name: "Ёжик «Тест»".to_owned(),
                reason: crate::config::ResolveError::UnknownBuiltin {
                    raw: "builtin:nope".to_owned(),
                },
            }
            .text()
            .render(lang),
            AuditionError::Spawn(SpawnError::Start("No such file or directory".to_owned()))
                .text()
                .render(lang),
            crate::window::audition::AuditionFailure::NoOutput {
                status: "exit status: 1".to_owned(),
            }
            .render(lang),
            crate::window::model::NotUtf8Path(PathBuf::from("/tmp/sound.wav"))
                .text()
                .render(lang),
        ];
        for error in &load_errors {
            let banner = error.text().render(lang);
            strings.push((banner, FontFamily::Monospace));
            messages.push(EditFailure::Load(error.clone()).text().render(lang));
        }
        for message in messages {
            strings.push((message, FontFamily::Proportional));
        }
    }
    // Hotkey labels show in the monospace field, and in problem lines.
    for label in every_hotkey_label() {
        strings.push((label.clone(), FontFamily::Monospace));
        strings.push((label, FontFamily::Proportional));
    }
    for lang in [Lang::En, Lang::Ru] {
        for state in every_install_state() {
            let view = InstallView {
                state,
                running: false,
            };
            for line in device_block::install_lines(&view, lang).lines {
                strings.push((line.text, FontFamily::Proportional));
            }
        }
        strings.push((
            device_block::enable_failed_text(&read_only_config()).render(lang),
            FontFamily::Proportional,
        ));
    }
    for block in every_block(Lang::En)
        .into_iter()
        .chain(every_block(Lang::Ru))
    {
        for line in block.lines() {
            match line {
                Line::Text(text) => strings.push((text.clone(), FontFamily::Proportional)),
                Line::TextWithLink { text, link, url } => {
                    for text in [text.as_str(), link, url] {
                        strings.push((text.to_string(), FontFamily::Proportional));
                    }
                }
            }
        }
    }
    strings
}

/// Every state of the install flow (a failure with a sample reason).
fn every_install_state() -> Vec<InstallState> {
    vec![
        InstallState::Offer {
            note: OfferNote::None,
        },
        InstallState::Offer {
            note: OfferNote::Failed(FailReason::Extract(OsError::os(
                "VB-CABLE setup exited with code 1",
            ))),
        },
        InstallState::Offer {
            note: OfferNote::Exited(1),
        },
        InstallState::Offer {
            note: OfferNote::AlreadyRunning,
        },
        InstallState::Preparing,
        InstallState::AwaitingApproval,
        InstallState::Installing {
            slow_at: Instant::now(),
        },
        InstallState::SetupSlow,
        InstallState::WaitingForDevice {
            until: Instant::now(),
        },
        InstallState::Exited {
            code: 1,
            until: Instant::now(),
        },
        InstallState::Installed { enable: None },
        InstallState::RestartNeeded,
        InstallState::Offer {
            note: OfferNote::Denied,
        },
        InstallState::Offer {
            note: OfferNote::Unknown(UnknownCause::UnexpectedOutput {
                excerpt: "osascript exited with 1".to_owned(),
            }),
        },
        InstallState::Offer {
            note: OfferNote::NotCommitted(TxStep::Signature),
        },
        InstallState::Offer {
            note: OfferNote::NoPrivileges,
        },
        InstallState::Offer {
            note: OfferNote::NothingInPlace,
        },
        InstallState::Authorizing,
        InstallState::ConfirmingRestart {
            until: Instant::now(),
        },
        InstallState::DetectingDriver {
            until: Instant::now(),
        },
        InstallState::DriverNotConfirmed(Unconfirmed::RestartFailed),
        InstallState::DriverNotConfirmed(Unconfirmed::ReplacementUnconfirmed),
        InstallState::DriverNotConfirmed(Unconfirmed::DeviceNotDetected),
    ]
}

/// Every variant of the missing-device block, with this platform's hint,
/// in `lang`.
fn every_block(lang: Lang) -> Vec<BlockView> {
    let default = config::MicConfig::default().target();
    let explicit = crate::config::DeviceTarget {
        explicit: true,
        ..default.clone()
    };
    let mut blocks = Vec::new();
    for (target, setup, offer) in [
        (&explicit, DeviceSetup::VbCable, Offer::Button),
        (&default, platform::virtual_device_setup(), Offer::Link),
        (&default, DeviceSetup::VbCable, Offer::Button),
        (&default, DeviceSetup::VbCable, Offer::Link),
        (&default, DRIVER_PLATFORM.setup, Offer::Button),
        (&default, DRIVER_PLATFORM.setup, Offer::Link),
    ] {
        blocks.extend(device_block::block(
            target,
            Presence::Absent,
            &setup,
            offer,
            InstallActivity::Idle,
            lang,
        ));
    }
    assert_eq!(blocks.len(), 6);
    blocks
}

/// The default config with the device `presence`, on `platform`, two
/// frames drawn (the first one lays the panels out).
fn block_view(
    text: &str,
    presence: Presence,
    platform: ViewPlatform,
) -> (egui::Context, WindowView<FakeSpawner>, FakeHost) {
    let ctx = egui::Context::default();
    setup_context(&ctx);
    let mut host = FakeHost::of(text);
    host.presence = presence;
    let mut view = view_on(&host, platform);
    frame(&ctx, &mut view, &mut host, Vec::new());
    frame(&ctx, &mut view, &mut host, Vec::new());
    (ctx, view, host)
}

/// Clicks at `pos` in two frames (press, then release).
fn click_at(
    ctx: &egui::Context,
    view: &mut WindowView<FakeSpawner>,
    host: &mut FakeHost,
    pos: egui::Pos2,
) {
    let button = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        ctx,
        view,
        host,
        vec![Event::PointerMoved(pos), button(true)],
    );
    frame(ctx, view, host, vec![button(false)]);
}

#[test]
fn no_block_while_the_device_is_present_or_unknown() {
    for presence in [Presence::Present, Presence::Unknown] {
        let (_ctx, view, _host) = block_view(config::DEFAULT_CONFIG, presence, PLATFORM);
        assert_eq!(view.last_block, None, "{presence:?}");
        assert!(view.last_block_links.is_empty());
        assert_eq!(view.last_install_button, None);
    }
}

#[test]
fn the_windows_block_with_the_button_is_drawn() {
    let (_ctx, view, _host) = block_view(config::DEFAULT_CONFIG, Presence::Absent, PLATFORM);
    let block = view.last_block.clone().expect("the block was drawn");
    assert_eq!(block.offer(), Some(Offer::Button));
    assert_eq!(
        view.last_install_button.map(|(_, enabled)| enabled),
        Some(true)
    );
    // The vendor link in the text.
    assert_eq!(view.last_block_links.len(), 1);
    assert_eq!(view.last_block_links[0].0, VB_CABLE_URL);
}

#[test]
fn the_windows_block_with_the_link_opens_the_vendor_page() {
    let platform = ViewPlatform {
        offer: Offer::Link,
        ..PLATFORM
    };
    let (ctx, mut view, mut host) = block_view(config::DEFAULT_CONFIG, Presence::Absent, platform);
    assert_eq!(
        view.last_block.as_ref().and_then(BlockView::offer),
        Some(Offer::Link)
    );
    assert_eq!(view.last_install_button, None);
    // The vendor link in the text, then the download link.
    assert_eq!(view.last_block_links.len(), 2);
    for index in 0..2 {
        let (url, rect) = view.last_block_links[index];
        click_at(&ctx, &mut view, &mut host, rect.center());
        assert_eq!(host.urls.last().map(String::as_str), Some(url));
    }
    assert_eq!(host.urls, [VB_CABLE_URL, VB_CABLE_URL]);
    assert!(host.edits.is_empty());
}

#[test]
fn the_hint_block_is_drawn_without_an_offer() {
    let platform = ViewPlatform {
        setup: DeviceSetup::Hint(Text::MicHintOther),
        offer: Offer::Link,
        ..PLATFORM
    };
    let (_ctx, view, _host) = block_view(config::DEFAULT_CONFIG, Presence::Absent, platform);
    let block = view.last_block.clone().expect("the block was drawn");
    assert_eq!(block.offer(), None);
    assert_eq!(
        block.lines().last(),
        Some(&Line::Text(
            "Set [mic] virtual_device to a virtual audio cable's playback device.".to_string()
        ))
    );
    assert!(view.last_block_links.is_empty());
    assert_eq!(view.last_install_button, None);
}

#[test]
fn an_explicit_pattern_draws_the_custom_block() {
    let text = format!(
        "{}\n[mic]\nvirtual_device = \"{}\"\n",
        WITH_MINE,
        config::MicConfig::default().virtual_device
    );
    let (_ctx, view, _host) = block_view(&text, Presence::Absent, PLATFORM);
    let block = view.last_block.clone().expect("the block was drawn");
    assert!(matches!(block, BlockView::Custom { .. }));
    assert!(view.last_block_links.is_empty());
    assert_eq!(view.last_install_button, None);
}

#[test]
fn an_install_started_before_an_explicit_pattern_keeps_its_status() {
    let text = format!("{WITH_MINE}\n[mic]\nvirtual_device = \"Speakers\"\n");
    for presence in [Presence::Present, Presence::Unknown, Presence::Absent] {
        let ctx = egui::Context::default();
        setup_context(&ctx);
        let mut host = FakeHost::of(&text);
        host.presence = presence;
        host.install = InstallView {
            state: InstallState::AwaitingApproval,
            running: true,
        };
        let mut view = view_on(&host, PLATFORM);
        frame(&ctx, &mut view, &mut host, Vec::new());
        frame(&ctx, &mut view, &mut host, Vec::new());
        let block = view.last_block.clone().expect("the block was drawn");
        assert!(matches!(block, BlockView::Custom { .. }), "{presence:?}");
        // The pattern is named as missing only while it is.
        assert_eq!(
            block.lines().is_empty(),
            presence != Presence::Absent,
            "{presence:?}"
        );
        assert_eq!(
            view.last_install_lines,
            [
                en(Text::BlockAwaitingApproval),
                en(Text::BlockDeviceSoftwareNote)
            ],
            "{presence:?}"
        );
        assert_eq!(view.last_install_button, None);
    }
}

/// The default config's view with `install` and the device `presence`,
/// two frames drawn.
fn install_view(
    install: InstallView,
    presence: Presence,
) -> (egui::Context, WindowView<FakeSpawner>, FakeHost) {
    let ctx = egui::Context::default();
    setup_context(&ctx);
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    host.presence = presence;
    host.install = install;
    let mut view = view(&host);
    frame(&ctx, &mut view, &mut host, Vec::new());
    frame(&ctx, &mut view, &mut host, Vec::new());
    (ctx, view, host)
}

#[test]
fn every_install_state_is_drawn_in_the_block() {
    for state in every_install_state() {
        if matches!(state, InstallState::Installed { .. }) {
            continue;
        }
        let running = device_block::activity(&state) == InstallActivity::Running;
        let install = InstallView {
            state: state.clone(),
            running,
        };
        // A running install shows the block even before the device's
        // presence is known.
        let presence = if running {
            Presence::Unknown
        } else {
            Presence::Absent
        };
        let (_ctx, view, _host) = install_view(install.clone(), presence);
        assert!(view.last_block.is_some(), "{state:?}");
        let expected: Vec<String> = device_block::install_lines(&install, Lang::En)
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect();
        assert_eq!(view.last_install_lines, expected, "{state:?}");
        assert_eq!(
            view.last_install_button.map(|(_, enabled)| enabled),
            Some(!running),
            "{state:?}"
        );
    }
}

#[test]
fn the_install_button_starts_an_install() {
    let (ctx, mut view, mut host) = install_view(InstallView::default(), Presence::Absent);
    let (rect, enabled) = view.last_install_button.expect("the button was drawn");
    assert!(enabled);
    click_at(&ctx, &mut view, &mut host, rect.center());
    assert_eq!(host.installs, 1);
    assert!(host.edits.is_empty());
}

#[test]
fn the_install_button_is_disabled_while_an_attempt_runs() {
    let install = InstallView {
        state: InstallState::Installing {
            slow_at: Instant::now(),
        },
        running: true,
    };
    let (ctx, mut view, mut host) = install_view(install, Presence::Absent);
    let (rect, enabled) = view.last_install_button.expect("the button was drawn");
    assert!(!enabled);
    click_at(&ctx, &mut view, &mut host, rect.center());
    assert_eq!(host.installs, 0);
}

/// Hiding runs the view's hide steps, which cancel nothing of the
/// install (the shell owns it); the reopened window shows the state the
/// install reached meanwhile, with the button still disabled.
#[test]
fn hiding_and_reopening_during_an_install_shows_its_state() {
    let install = InstallView {
        state: InstallState::Installing {
            slow_at: Instant::now(),
        },
        running: true,
    };
    let (ctx, mut view, mut host) = install_view(install, Presence::Absent);
    assert!(view.last_block.is_some());

    view.stop_audition();
    assert!(!view.end_capture(CaptureEnd::Cancel));
    view.drop_drafts();
    view.forget_async_tags();
    assert_eq!(host.installs, 0);
    assert!(host.edits.is_empty());

    // The install moved on while the window was hidden.
    host.install = InstallView {
        state: InstallState::WaitingForDevice {
            until: Instant::now() + Duration::from_secs(30),
        },
        running: true,
    };
    frame(&ctx, &mut view, &mut host, Vec::new());
    frame(&ctx, &mut view, &mut host, Vec::new());
    assert!(view.last_block.is_some());
    let expected: Vec<String> = device_block::install_lines(&host.install, Lang::En)
        .lines
        .into_iter()
        .map(|line| line.text)
        .collect();
    assert_eq!(view.last_install_lines, expected);
    assert_eq!(
        view.last_install_button.map(|(_, enabled)| enabled),
        Some(false)
    );
    assert_eq!(host.installs, 0);
}

#[test]
fn the_restart_text_shows_with_the_vendor_link() {
    let install = InstallView {
        state: InstallState::RestartNeeded,
        running: false,
    };
    let (ctx, mut view, mut host) = install_view(install, Presence::Absent);
    // In the same frame: the restart text, the vendor link and an
    // enabled button.
    assert_eq!(view.last_install_lines, [en(Text::BlockRestartNeeded)]);
    assert_eq!(view.last_block_links.len(), 1);
    let (url, rect) = view.last_block_links[0];
    assert_eq!(url, VB_CABLE_URL);
    assert_eq!(
        view.last_install_button.map(|(_, enabled)| enabled),
        Some(true)
    );
    click_at(&ctx, &mut view, &mut host, rect.center());
    assert_eq!(host.urls, [VB_CABLE_URL]);
    assert_eq!(host.installs, 0);
    assert!(host.edits.is_empty());
}

#[test]
fn the_busy_text_is_drawn() {
    let install = InstallView {
        state: InstallState::Offer {
            note: OfferNote::AlreadyRunning,
        },
        running: false,
    };
    let (_ctx, view, _host) = install_view(install, Presence::Absent);
    assert!(view.last_block.is_some());
    assert_eq!(view.last_install_lines, [en(Text::BlockAlreadyRunning)]);
    assert_eq!(
        view.last_install_button.map(|(_, enabled)| enabled),
        Some(true)
    );
}

/// The default config's view over a fresh fake-clock install flow that
/// started an attempt for the default target, the device absent.
fn flow_view() -> (egui::Context, WindowView<FakeSpawner>, FakeHost) {
    let ctx = egui::Context::default();
    setup_context(&ctx);
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    host.presence = Presence::Absent;
    let mut flow = InstallFlow::new();
    assert!(
        flow.start(config::MicConfig::default().target(), false)
            .is_some()
    );
    host.flow = Some(flow);
    let view = view(&host);
    (ctx, view, host)
}

fn flow_of(host: &mut FakeHost) -> &mut InstallFlow {
    host.flow.as_mut().expect("a flow")
}

/// Two frames, so the panels are laid out.
fn redraw(ctx: &egui::Context, view: &mut WindowView<FakeSpawner>, host: &mut FakeHost) {
    frame(ctx, view, host, Vec::new());
    frame(ctx, view, host, Vec::new());
}

/// The window's hide steps, then a reopen (two frames).
fn hide_and_reopen(ctx: &egui::Context, view: &mut WindowView<FakeSpawner>, host: &mut FakeHost) {
    view.stop_audition();
    assert!(!view.end_capture(CaptureEnd::Cancel));
    view.drop_drafts();
    view.forget_async_tags();
    redraw(ctx, view, host);
}

fn button_enabled(view: &WindowView<FakeSpawner>) -> Option<bool> {
    view.last_install_button.map(|(_, enabled)| enabled)
}

#[test]
fn the_slow_setup_warning_shows_survives_a_hide_and_clears_on_the_exit() {
    for code in [0, 2] {
        let (ctx, mut view, mut host) = flow_view();
        let t0 = Instant::now();
        flow_of(&mut host).event(
            InstallEvent {
                attempt: 1,
                step: Step::Installing,
            },
            t0,
        );
        let slow_at = t0 + SETUP_SLOW_AFTER;

        assert!(!flow_of(&mut host).tick(slow_at - Duration::from_nanos(1)));
        redraw(&ctx, &mut view, &mut host);
        assert_eq!(view.last_install_lines, [en(Text::BlockInstalling)]);
        assert_eq!(button_enabled(&view), Some(false));

        assert!(flow_of(&mut host).tick(slow_at));
        redraw(&ctx, &mut view, &mut host);
        assert_eq!(view.last_install_lines, [en(Text::BlockSetupSlow)]);
        assert_eq!(button_enabled(&view), Some(false));

        // Hiding cancels nothing; the reopened window still warns.
        hide_and_reopen(&ctx, &mut view, &mut host);
        assert_eq!(view.last_install_lines, [en(Text::BlockSetupSlow)]);
        assert_eq!(button_enabled(&view), Some(false));
        assert_eq!(host.installs, 0);

        // The setup's exit replaces the warning.
        let exited = slow_at + Duration::from_secs(60);
        flow_of(&mut host).event(
            InstallEvent {
                attempt: 1,
                step: Step::Exited(code),
            },
            exited,
        );
        redraw(&ctx, &mut view, &mut host);
        let expected: Vec<String> =
            device_block::install_lines(&flow_of(&mut host).view(), Lang::En)
                .lines
                .into_iter()
                .map(|line| line.text)
                .collect();
        assert!(!expected.is_empty(), "{code}");
        assert_eq!(view.last_install_lines, expected, "{code}");
        assert!(
            !view
                .last_install_lines
                .iter()
                .any(|line| line == en(Text::BlockSetupSlow)),
            "{code}"
        );
        if code == 0 {
            assert_eq!(view.last_install_lines, [en(Text::BlockFinishing)]);
        } else {
            assert_eq!(
                view.last_install_lines,
                ["The installation failed: VB-CABLE setup exited with code 2"]
            );
        }
    }
}

#[test]
fn hiding_and_reopening_while_preparing_keeps_the_attempt() {
    let (ctx, mut view, mut host) = flow_view();
    redraw(&ctx, &mut view, &mut host);
    assert_eq!(view.last_install_lines, [en(Text::BlockPreparing)]);
    assert_eq!(button_enabled(&view), Some(false));

    hide_and_reopen(&ctx, &mut view, &mut host);
    assert_eq!(view.last_install_lines, [en(Text::BlockPreparing)]);
    assert_eq!(button_enabled(&view), Some(false));
    assert!(flow_of(&mut host).attempt_running());
    assert_eq!(host.installs, 0);

    // The same attempt goes on.
    flow_of(&mut host).event(
        InstallEvent {
            attempt: 1,
            step: Step::AwaitingApproval,
        },
        Instant::now(),
    );
    redraw(&ctx, &mut view, &mut host);
    assert_eq!(
        view.last_install_lines,
        [
            en(Text::BlockAwaitingApproval),
            en(Text::BlockDeviceSoftwareNote)
        ]
    );
}

#[test]
fn the_note_is_dismissed_and_gone_in_the_next_frame() {
    let ctx = egui::Context::default();
    setup_context(&ctx);
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    host.note = Some(PostInstallNote::default());
    let mut view = view(&host);
    frame(&ctx, &mut view, &mut host, Vec::new());
    frame(&ctx, &mut view, &mut host, Vec::new());
    // The device is there: no block, only the note.
    assert_eq!(view.last_block, None);
    let (lines, rect) = view.last_note.clone().expect("the note was drawn");
    assert_eq!(lines, [en(Text::NoteVbCableInstalled)]);
    click_at(&ctx, &mut view, &mut host, rect.center());
    assert_eq!(host.dismissals, 1);
    frame(&ctx, &mut view, &mut host, Vec::new());
    assert_eq!(view.last_note, None);
}

#[test]
fn a_failed_enable_shows_under_the_note() {
    let ctx = egui::Context::default();
    setup_context(&ctx);
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    host.install = InstallView {
        state: InstallState::Installed {
            enable: Some(Err(read_only_config())),
        },
        running: false,
    };
    host.note = Some(PostInstallNote {
        enable_error: Some(read_only_config()),
        ..Default::default()
    });
    let mut view = view(&host);
    frame(&ctx, &mut view, &mut host, Vec::new());
    let (lines, _) = view.last_note.clone().expect("the note was drawn");
    assert_eq!(
        lines,
        [
            en(Text::NoteVbCableInstalled).to_owned(),
            en(device_block::enable_failed_text(&read_only_config())).to_owned(),
        ]
    );
    // Apart from the install's own result: no block, no failure line.
    assert_eq!(view.last_block, None);
    assert!(view.last_install_lines.is_empty());
    assert_eq!(view.message, None);
}

#[test]
fn the_block_shows_above_the_settings_page_too() {
    let (ctx, mut view, mut host) = block_view(config::DEFAULT_CONFIG, Presence::Absent, PLATFORM);
    view.carry_out(Intent::SwitchPage, &mut host);
    frame(&ctx, &mut view, &mut host, Vec::new());
    assert_eq!(view.page, Page::Settings);
    assert!(view.last_block.is_some());
}

/// The default config's view on the driver platform with `install` and
/// the device `presence`, two frames drawn.
fn driver_view(
    install: InstallView,
    presence: Presence,
) -> (egui::Context, WindowView<FakeSpawner>, FakeHost) {
    let ctx = egui::Context::default();
    setup_context(&ctx);
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    host.presence = presence;
    host.install = install;
    let mut view = view_on(&host, DRIVER_PLATFORM);
    redraw(&ctx, &mut view, &mut host);
    (ctx, view, host)
}

fn lines_of(install: &InstallView) -> Vec<String> {
    device_block::install_lines(install, Lang::En)
        .lines
        .into_iter()
        .map(|line| line.text)
        .collect()
}

#[test]
fn the_driver_block_with_its_button_starts_an_install() {
    let (ctx, mut view, mut host) = driver_view(InstallView::default(), Presence::Absent);
    let block = view.last_block.clone().expect("the block was drawn");
    assert_eq!(block.offer(), Some(Offer::Button));
    assert!(
        block
            .lines()
            .contains(&Line::Text(en(Text::BlockDriverApproval).to_owned()))
    );
    assert!(view.last_block_links.is_empty());
    assert_eq!(
        view.last_install_button_text,
        Some(en(Text::BlockInstallDriver).to_owned())
    );
    let (rect, enabled) = view.last_install_button.expect("the button was drawn");
    assert!(enabled);
    click_at(&ctx, &mut view, &mut host, rect.center());
    assert_eq!(host.installs, 1);
    assert!(host.edits.is_empty());
    assert!(host.urls.is_empty());
}

#[test]
fn the_driver_block_without_a_payload_shows_the_hint_and_no_button() {
    let platform = ViewPlatform {
        offer: Offer::Link,
        ..DRIVER_PLATFORM
    };
    let (_ctx, view, _host) = block_view(config::DEFAULT_CONFIG, Presence::Absent, platform);
    let block = view.last_block.clone().expect("the block was drawn");
    assert_eq!(block.offer(), None);
    assert_eq!(
        block.lines().last(),
        Some(&Line::Text(
            "Install the Sound-Babound Mic driver (scripts/install-driver-macos.sh), then choose \
             \"Sound-Babound Mic\" as the microphone in the call app."
                .to_string()
        ))
    );
    assert!(view.last_block_links.is_empty());
    assert_eq!(view.last_install_button, None);
    assert_eq!(view.last_install_button_text, None);
}

#[test]
fn no_driver_block_while_the_device_is_present_and_nothing_runs() {
    for presence in [Presence::Present, Presence::Unknown] {
        let (_ctx, view, _host) = driver_view(InstallView::default(), presence);
        assert_eq!(view.last_block, None, "{presence:?}");
        assert_eq!(view.last_install_button, None, "{presence:?}");
        assert!(view.last_install_lines.is_empty(), "{presence:?}");
    }
}

/// Every driver state and note is drawn with its lines; the button is
/// disabled while an attempt runs.
#[test]
fn every_driver_state_is_drawn_in_the_block() {
    let until = Instant::now();
    let cases: [(InstallState, bool); 11] = [
        (InstallState::Authorizing, true),
        (InstallState::ConfirmingRestart { until }, true),
        (InstallState::DetectingDriver { until }, true),
        (
            InstallState::DriverNotConfirmed(Unconfirmed::RestartFailed),
            false,
        ),
        (
            InstallState::DriverNotConfirmed(Unconfirmed::ReplacementUnconfirmed),
            false,
        ),
        (
            InstallState::DriverNotConfirmed(Unconfirmed::DeviceNotDetected),
            false,
        ),
        (
            InstallState::Offer {
                note: OfferNote::Denied,
            },
            false,
        ),
        (
            InstallState::Offer {
                note: OfferNote::Unknown(UnknownCause::UnexpectedOutput {
                    excerpt: "osascript exited with 1".to_owned(),
                }),
            },
            false,
        ),
        (
            InstallState::Offer {
                note: OfferNote::NotCommitted(TxStep::Signature),
            },
            false,
        ),
        (
            InstallState::Offer {
                note: OfferNote::NoPrivileges,
            },
            false,
        ),
        (
            InstallState::Offer {
                note: OfferNote::NothingInPlace,
            },
            false,
        ),
    ];
    for (state, running) in cases {
        let install = InstallView {
            state: state.clone(),
            running,
        };
        let presence = if running {
            Presence::Unknown
        } else {
            Presence::Absent
        };
        let (_ctx, view, _host) = driver_view(install.clone(), presence);
        assert!(view.last_block.is_some(), "{state:?}");
        let expected = lines_of(&install);
        assert_eq!(expected.len(), 1, "{state:?}");
        assert_eq!(view.last_install_lines, expected, "{state:?}");
        assert_eq!(button_enabled(&view), Some(!running), "{state:?}");
        assert_eq!(
            view.last_install_button_text,
            Some(en(Text::BlockInstallDriver).to_owned())
        );
    }
}

#[test]
fn the_driver_failure_lines_are_drawn() {
    for (note, text) in [
        (
            OfferNote::NoPrivileges,
            en(Text::BlockNoPrivileges).to_owned(),
        ),
        (OfferNote::Denied, en(Text::BlockDenied).to_owned()),
        (
            OfferNote::NotCommitted(TxStep::Copy),
            en(device_block::driver_failed_text(TxStep::Copy)).to_owned(),
        ),
        (
            OfferNote::Unknown(UnknownCause::NoResult),
            en(device_block::commit_unknown_text(&UnknownCause::NoResult)).to_owned(),
        ),
        (
            OfferNote::NothingInPlace,
            en(Text::BlockNothingInPlace).to_owned(),
        ),
    ] {
        let install = InstallView {
            state: InstallState::Offer { note: note.clone() },
            running: false,
        };
        let (ctx, mut view, mut host) = driver_view(install, Presence::Absent);
        assert_eq!(view.last_install_lines, [text], "{note:?}");
        // The button stays for another try.
        let (rect, enabled) = view.last_install_button.expect("the button was drawn");
        assert!(enabled, "{note:?}");
        click_at(&ctx, &mut view, &mut host, rect.center());
        assert_eq!(host.installs, 1, "{note:?}");
    }
}

#[test]
fn an_unconfirmed_driver_install_disables_the_button_unless_the_device_is_absent() {
    let install = InstallView {
        state: InstallState::DriverNotConfirmed(Unconfirmed::ReplacementUnconfirmed),
        running: false,
    };
    let (ctx, mut view, mut host) = driver_view(install.clone(), Presence::Unknown);
    assert!(view.last_block.is_some());
    let (rect, enabled) = view.last_install_button.expect("the button was drawn");
    assert!(!enabled);
    click_at(&ctx, &mut view, &mut host, rect.center());
    assert_eq!(host.installs, 0);

    let (_ctx, view, _host) = driver_view(install, Presence::Absent);
    assert_eq!(button_enabled(&view), Some(true));
}

/// A fake-clock driver flow through one attempt, drawn at each step:
/// authorizing, confirming the restart, detecting the device, then the
/// note once it is there.
#[test]
fn the_driver_statuses_follow_the_flow() {
    let ctx = egui::Context::default();
    setup_context(&ctx);
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    host.presence = Presence::Absent;
    let mut flow = DriverFlow::new();
    assert!(
        flow.start(
            config::MicConfig::default().target(),
            false,
            Presence::Absent,
            true
        )
        .is_some()
    );
    host.driver_flow = Some(flow);
    let mut view = view_on(&host, DRIVER_PLATFORM);
    fn flow_of(host: &mut FakeHost) -> &mut DriverFlow {
        host.driver_flow.as_mut().expect("a driver flow")
    }

    redraw(&ctx, &mut view, &mut host);
    assert_eq!(view.last_install_lines, [en(Text::BlockAuthorizing)]);
    assert_eq!(button_enabled(&view), Some(false));

    let t0 = Instant::now();
    let step = |step| DriverEvent { attempt: 1, step };
    flow_of(&mut host).event(
        step(DriverStep::Committed {
            pid: Some(88),
            restart: RestartRequest::Requested,
            cleanup: Cleanup::LeftOver,
        }),
        t0,
    );
    flow_of(&mut host).event(step(DriverStep::Finished), t0);
    redraw(&ctx, &mut view, &mut host);
    assert_eq!(view.last_install_lines, [en(Text::BlockConfirmingRestart)]);
    assert_eq!(button_enabled(&view), Some(false));

    flow_of(&mut host).event(step(DriverStep::ServerReplaced), t0);
    host.presence = Presence::Unknown;
    redraw(&ctx, &mut view, &mut host);
    assert!(view.last_block.is_some());
    assert_eq!(view.last_install_lines, [en(Text::BlockDetectingDriver)]);
    assert_eq!(button_enabled(&view), Some(false));

    flow_of(&mut host).presence(Presence::Present, t0 + Duration::from_secs(1));
    host.presence = Presence::Present;
    host.note = Some(PostInstallNote::default());
    redraw(&ctx, &mut view, &mut host);
    assert_eq!(view.last_block, None);
    let (lines, _) = view.last_note.clone().expect("the note was drawn");
    assert_eq!(lines, [en(Text::NoteDriverInstalled)]);
}

#[test]
fn the_driver_note_with_a_denied_microphone() {
    let ctx = egui::Context::default();
    setup_context(&ctx);
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    host.note = Some(PostInstallNote {
        capture_denied: true,
        ..Default::default()
    });
    let mut view = view_on(&host, DRIVER_PLATFORM);
    redraw(&ctx, &mut view, &mut host);
    let (lines, _) = view.last_note.clone().expect("the note was drawn");
    assert_eq!(
        lines,
        [en(Text::NoteDriverInstalled), en(Text::NoteMicAccessDenied)]
    );
    assert_eq!(view.last_block, None);

    // With a failed auto-enable too, each on its own line.
    host.note = Some(PostInstallNote {
        capture_denied: true,
        enable_error: Some(read_only_config()),
    });
    redraw(&ctx, &mut view, &mut host);
    let (lines, rect) = view.last_note.clone().expect("the note was drawn");
    assert_eq!(
        lines,
        [
            en(Text::NoteDriverInstalled).to_owned(),
            en(Text::NoteMicAccessDenied).to_owned(),
            en(device_block::enable_failed_text(&read_only_config())).to_owned(),
        ]
    );

    click_at(&ctx, &mut view, &mut host, rect.center());
    assert_eq!(host.dismissals, 1);

    // VB-CABLE's note never shows the driver's text.
    host.note = Some(PostInstallNote {
        capture_denied: true,
        ..Default::default()
    });
    let mut windows = view_on(&host, PLATFORM);
    redraw(&ctx, &mut windows, &mut host);
    let (lines, _) = windows.last_note.clone().expect("the note was drawn");
    assert_eq!(
        lines,
        [
            en(Text::NoteVbCableInstalled),
            en(Text::NoteMicAccessDenied)
        ]
    );
}

/// The fonts `setup_context` leaves installed (the ones the app ships,
/// with no font provider, as the painter sets them) cover every
/// character of every fixed UI string in the family it is rendered in.
#[test]
fn the_shipped_fonts_cover_every_fixed_ui_string() {
    let ctx = egui::Context::default();
    setup_context(&ctx);
    ctx.set_font_providers(Vec::new());
    // The fonts exist only after the first pass.
    ctx.run_ui(input(Vec::new()), |_| {})
        .drop_without_applying_deltas();
    let mut missing = Vec::new();
    for (text, family) in fixed_ui_strings() {
        let font = FontId::new(14.0, family.clone());
        let uncovered: String = ctx.fonts_mut(|fonts| {
            text.chars()
                .filter(|c| !c.is_whitespace() && !fonts.has_glyph(&font, *c))
                .collect()
        });
        if !uncovered.is_empty() {
            missing.push(format!("{text:?} ({family:?}) lacks {uncovered:?}"));
        }
    }
    assert!(missing.is_empty(), "uncovered:\n{}", missing.join("\n"));
    // The test really checks: the old glyph dot is not covered.
    let font = FontId::proportional(14.0);
    assert!(!ctx.fonts_mut(|fonts| fonts.has_glyph(&font, '●')));
}

/// Every circle in `shape`, flattened.
fn circles(shape: &egui::Shape, found: &mut Vec<egui::epaint::CircleShape>) {
    match shape {
        egui::Shape::Circle(circle) => found.push(*circle),
        egui::Shape::Vec(shapes) => {
            for shape in shapes {
                circles(shape, found);
            }
        }
        _ => {}
    }
}

/// The chip paints its look's dot (a filled circle in its token, or a
/// ring in its text colour) at its left, for every state, in both themes.
#[test]
fn the_chip_paints_its_dot_at_its_left_in_its_look() {
    let cases = [
        (false, MicStatus::Off, IndicatorState::Off),
        (true, MicStatus::Starting, IndicatorState::Starting),
        (
            true,
            MicStatus::Active {
                device: "Cable".into(),
                capture: CaptureStatus::Running("Built-in".into()),
            },
            IndicatorState::On,
        ),
        (
            true,
            MicStatus::NotFound("Cable".to_string()),
            IndicatorState::Problem,
        ),
    ];
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        for (enabled, status, state) in cases.clone() {
            let text = if enabled {
                "[mic]\nenabled = true\n"
            } else {
                "[mic]\nenabled = false\n"
            };
            let ctx = egui::Context::default();
            setup_context(&ctx);
            ctx.set_theme(theme);
            let mut host = FakeHost::of(text);
            host.status = status;
            let mut view = view(&host);
            frame(&ctx, &mut view, &mut host, Vec::new());
            let mut output = ctx.run_ui(input(Vec::new()), |ui| view.ui(ui, &mut host));
            let shapes = std::mem::take(&mut output.shapes);
            output.drop_without_applying_deltas();

            let chip = view.last_chip.expect("the chip was drawn");
            let look = chip_look(state, false);
            let record = widgets::records()
                .into_iter()
                .find(|record| matches!(record.look, widgets::Look::Chip { .. }))
                .expect("the chip was recorded");
            assert_eq!(
                record.look,
                widgets::Look::Chip {
                    look,
                    elided: false
                }
            );
            let design = theme::theme_of(theme);
            let ink = theme::color(design, look.text);
            let mut found = Vec::new();
            for clipped in &shapes {
                circles(&clipped.shape, &mut found);
            }
            let in_chip = |circle: &&egui::epaint::CircleShape| {
                chip.contains(circle.center) && circle.center.x < chip.center().x
            };
            let dot = match look.dot {
                ChipDot::Solid(token) => {
                    let fill = theme::color(design, token);
                    found
                        .iter()
                        .filter(in_chip)
                        .find(|circle| circle.fill == fill)
                }
                ChipDot::HalfRing | ChipDot::EmptyRing => {
                    found.iter().filter(in_chip).find(|circle| {
                        circle.stroke.color == ink && circle.fill == Color32::TRANSPARENT
                    })
                }
            };
            let dot = dot.unwrap_or_else(|| panic!("no {state:?} dot in the chip ({theme:?})"));
            assert!(dot.radius <= widgets::DOT_SIZE / 2.0 + 0.01);
        }
    }
}

/// The chip is one clickable response that toggles the report panel,
/// shown selected while it is open.
#[test]
fn clicking_the_chip_toggles_the_report() {
    let ctx = egui::Context::default();
    setup_context(&ctx);
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    let mut view = view(&host);
    frame(&ctx, &mut view, &mut host, Vec::new());
    for open in [true, false] {
        let pos = view.last_chip.expect("the chip was drawn").center();
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &ctx,
            &mut view,
            &mut host,
            vec![Event::PointerMoved(pos), button(true)],
        );
        frame(&ctx, &mut view, &mut host, vec![button(false)]);
        assert_eq!(view.report.is_open(), open);
    }
    assert_eq!(host.probes.len(), 1, "opening asks for one probe");
}

/// The painted widget the last frame drew with `label`.
fn painted(label: &str) -> widgets::Record {
    widgets::records()
        .into_iter()
        .find(|record| record.label == label)
        .unwrap_or_else(|| panic!("{label} was drawn"))
}

/// Space on a focused painted button produces its intent: a row's Play
/// starts the audition (on the fake spawner) and shows the focus outline,
/// "Add sound…" opens the picker, the settings switch switches the page.
#[test]
fn space_on_a_focused_painted_button_produces_its_intent() {
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        let ctx = egui::Context::default();
        setup_context(&ctx);
        ctx.set_theme(theme);
        let mut host = FakeHost::of(config::DEFAULT_CONFIG);
        let mut view = view(&host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        frame(&ctx, &mut view, &mut host, Vec::new());
        let space = || vec![key(egui::Key::Space, egui::Modifiers::NONE)];

        let play = painted(en(Text::Play));
        ctx.memory_mut(|memory| memory.request_focus(play.id));
        frame(&ctx, &mut view, &mut host, Vec::new());
        match painted(en(Text::Play)).look {
            widgets::Look::Button(look) => {
                assert_eq!(look.focus, Some(crate::window::style::FOCUS_OUTLINE));
            }
            other => panic!("{other:?}"),
        }
        frame(&ctx, &mut view, &mut host, space());
        let rimshot = view.model.rows()[0].id;
        assert_eq!(view.auditions.playing(), Some(rimshot), "{theme:?}");
        assert_eq!(view.auditions.spawner().spawned.len(), 1);
        // The row now shows Stop, in the playing look.
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert!(matches!(
            painted(en(Text::Stop)).look,
            widgets::Look::Button(look) if look.fill == Some(Token::Accent)
                || look.fill == Some(Token::AccentHover)
        ));

        let add = painted(en(Text::AddSound));
        ctx.memory_mut(|memory| memory.request_focus(add.id));
        frame(&ctx, &mut view, &mut host, Vec::new());
        frame(&ctx, &mut view, &mut host, space());
        assert_eq!(host.pickers.len(), 1, "{theme:?}");

        let switch = painted(en(Text::Settings));
        ctx.memory_mut(|memory| memory.request_focus(switch.id));
        frame(&ctx, &mut view, &mut host, Vec::new());
        frame(&ctx, &mut view, &mut host, space());
        assert_eq!(view.page, Page::Settings, "{theme:?}");
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert!(matches!(
            painted(en(Text::Settings)).look,
            widgets::Look::Button(look) if look.text == Token::AccentText
        ));
    }
}

/// While the config is broken, the painted Play, hotkey field and "Add
/// sound…" are disabled and a click on them does nothing.
#[test]
fn painted_widgets_of_a_broken_config_take_no_click() {
    let ctx = egui::Context::default();
    setup_context(&ctx);
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    let mut view = view(&host);
    host.next_reload = Some(Err("bad toml".to_owned()));
    view.carry_out(Intent::Reload, &mut host);
    frame(&ctx, &mut view, &mut host, Vec::new());
    frame(&ctx, &mut view, &mut host, Vec::new());
    let add = painted(en(Text::AddSound));
    assert!(!add.enabled);
    let fields: Vec<_> = widgets::records()
        .into_iter()
        .filter(|record| matches!(record.look, widgets::Look::Hotkey(_)))
        .collect();
    assert!(!fields.is_empty());
    for record in std::iter::once(add).chain(fields) {
        assert!(!record.enabled, "{record:?}");
        let pos = record.rect.center();
        frame(
            &ctx,
            &mut view,
            &mut host,
            vec![Event::PointerMoved(pos), pointer(pos, true)],
        );
        frame(&ctx, &mut view, &mut host, vec![pointer(pos, false)]);
    }
    assert!(host.pickers.is_empty());
    assert!(host.suspended.is_empty());
    assert!(host.edits.is_empty());
}

/// A probe result whose report has `notes` extra lines.
fn probe_result(id: u64, notes: usize) -> ProbeResult {
    use crate::config::MicConfig;
    use crate::mic_report::MicCheck;
    use crate::platform::MicrophoneAccess;
    use babound_engine::{BuildError, MicProbe};
    ProbeResult {
        id,
        check: MicCheck {
            config: Some(PathBuf::from("/cfg/config.toml")),
            notes: (0..notes)
                .map(|n| crate::config::ConfigNote::CannotLocate {
                    detail: format!("note {n}"),
                })
                .collect(),
            mic: MicConfig {
                enabled: true,
                virtual_device: "Cable".to_string(),
                device_prefer: None,
                ..MicConfig::default()
            },
            device_uid: None,
            access: MicrophoneAccess::Granted,
            probe: MicProbe {
                sink: Err(BuildError::DeviceNotFound("Cable".into())),
                capture: None,
                excluded_default: None,
            },
        },
    }
}

/// A context set up by the view, in `theme`.
fn themed(theme: egui::Theme) -> egui::Context {
    let ctx = egui::Context::default();
    setup_context(&ctx);
    ctx.set_theme(theme);
    ctx
}

const THEMES: [egui::Theme; 2] = [egui::Theme::Light, egui::Theme::Dark];

/// The chip in each of its four states shows its look, its text and the
/// chevron pointing down; with the report open the chevron points up and
/// the look is the open one.
#[test]
fn the_chip_shows_its_state_text_and_chevron() {
    let cases = [
        (false, MicStatus::Off, IndicatorState::Off),
        (true, MicStatus::Starting, IndicatorState::Starting),
        (
            true,
            MicStatus::Active {
                device: "Cable".into(),
                capture: CaptureStatus::Running("Built-in".into()),
            },
            IndicatorState::On,
        ),
        (
            true,
            MicStatus::NotFound("Cable".to_string()),
            IndicatorState::Problem,
        ),
    ];
    for theme in THEMES {
        for (enabled, status, state) in cases.clone() {
            let ctx = themed(theme);
            let text = format!("[mic]\nenabled = {enabled}\n");
            let mut host = FakeHost::of(&text);
            host.status = status.clone();
            let mut view = view(&host);
            let expected = mic_indicator(enabled, &status);
            for open in [false, true] {
                if open {
                    view.carry_out(Intent::ToggleReport, &mut host);
                }
                frame(&ctx, &mut view, &mut host, Vec::new());
                let record = widgets::records()
                    .into_iter()
                    .find(|record| matches!(record.look, widgets::Look::Chip { .. }))
                    .expect("the chip was recorded");
                assert_eq!(
                    record.label,
                    expected.text.render(Lang::En),
                    "{theme:?} {state:?}"
                );
                let look = chip_look(state, open);
                assert_eq!(
                    record.look,
                    widgets::Look::Chip {
                        look,
                        elided: false
                    },
                    "{theme:?} {state:?} open {open}"
                );
                let chevron = if open {
                    crate::window::style::Chevron::Up
                } else {
                    crate::window::style::Chevron::Down
                };
                assert_eq!(look.chevron, chevron);
                assert_eq!(
                    view.last_chip_tooltip.as_deref(),
                    Some(chip_hint().as_str())
                );
            }
        }
    }
}

/// In the narrowest window a long status is elided: the full text leads
/// the tooltip, and the chip leaves the settings switch inside the window.
#[test]
fn a_long_status_is_elided_and_settings_stays_in_the_window() {
    for theme in THEMES {
        let ctx = themed(theme);
        let mut host = FakeHost::of("[mic]\nenabled = true\n");
        host.status = MicStatus::Active {
            device: "Cable".into(),
            capture: CaptureStatus::Disabled,
        };
        let full = mic_indicator(true, &host.status).text.render(Lang::En);
        let mut view = view(&host);
        for _ in 0..2 {
            frame_sized(&ctx, &mut view, &mut host, MIN_SIZE, Vec::new());
        }
        let chip = widgets::records()
            .into_iter()
            .find(|record| matches!(record.look, widgets::Look::Chip { .. }))
            .expect("the chip was recorded");
        assert!(
            matches!(chip.look, widgets::Look::Chip { elided: true, .. }),
            "{theme:?}: {chip:?}"
        );
        assert_eq!(
            view.last_chip_tooltip.as_deref(),
            Some(chip_tooltip(&full, &chip_hint(), true).as_str())
        );
        assert!(
            view.last_chip_tooltip
                .as_deref()
                .is_some_and(|tip| tip.starts_with(&full) && tip.ends_with(&chip_hint()))
        );
        let switch = painted(en(Text::Settings));
        assert!(
            switch.rect.right() <= MIN_SIZE.width - MARGIN + 0.5,
            "{theme:?}: settings at {:?}",
            switch.rect
        );
        assert!(chip.rect.right() <= switch.rect.left(), "{theme:?}");
        // At the default size the same text fits and the tooltip is the
        // hint alone.
        frame(&ctx, &mut view, &mut host, Vec::new());
        frame(&ctx, &mut view, &mut host, Vec::new());
        let wide = widgets::records()
            .into_iter()
            .find(|record| matches!(record.look, widgets::Look::Chip { .. }))
            .expect("the chip was recorded");
        let elided = matches!(wide.look, widgets::Look::Chip { elided: true, .. });
        assert_eq!(
            view.last_chip_tooltip.as_deref(),
            Some(chip_tooltip(&full, &chip_hint(), elided).as_str())
        );
    }
}

/// A window that leaves the chip room for its fixed parts but not even
/// an ellipsis: the chip shows no text, reports it as elided, and its
/// tooltip leads with the full status text.
#[test]
fn a_chip_without_room_for_its_text_keeps_the_full_text_in_its_tooltip() {
    for theme in THEMES {
        let ctx = themed(theme);
        let mut host = FakeHost::of("[mic]\nenabled = true\n");
        host.status = MicStatus::Active {
            device: "Cable".into(),
            capture: CaptureStatus::Disabled,
        };
        let full = mic_indicator(true, &host.status).text.render(Lang::En);
        let mut view = view(&host);
        // Far below the minimum size the chip goes onto a second row,
        // where the panel's width leaves it between its fixed parts and
        // its fixed parts plus the ellipsis.
        let narrow = Size {
            width: 2.0 * PANEL_PADDING + widgets::CHIP_FIXED + 6.0,
            height: MIN_SIZE.height,
        };
        frame_sized(&ctx, &mut view, &mut host, narrow, Vec::new());
        let shapes = painted_frame(&ctx, &mut view, &mut host, narrow);
        assert_eq!(view.last_header_rows, Some(HeaderRows::Two), "{theme:?}");
        let chip = widgets::records()
            .into_iter()
            .find(|record| matches!(record.look, widgets::Look::Chip { .. }))
            .expect("the chip was recorded");
        assert!(
            matches!(chip.look, widgets::Look::Chip { elided: true, .. }),
            "{theme:?}: {chip:?}"
        );
        assert_eq!(
            view.last_chip_tooltip.as_deref(),
            Some(chip_tooltip(&full, &chip_hint(), true).as_str()),
            "{theme:?}"
        );
        // No text of the chip's is painted: its room held not even the
        // ellipsis.
        let rect = view.last_chip.expect("the chip was drawn");
        assert!(rect.width() > 0.0, "{theme:?}: the chip has room: {rect:?}");
        let inside: Vec<_> = shapes
            .iter()
            .filter_map(|(_, shape)| match shape {
                egui::Shape::Text(text) if rect.intersects(text.visual_bounding_rect()) => {
                    Some(text.galley.job.text.clone())
                }
                _ => None,
            })
            .collect();
        assert!(
            inside.is_empty(),
            "{theme:?}: {inside:?} in the chip at {rect:?}"
        );
    }
}

/// The widths the chip tests sweep: from the minimum size up, past the
/// default size and past the Russian threshold.
fn chip_sweep() -> Vec<f32> {
    let mut widths = vec![MIN_SIZE.width, DEFAULT_SIZE.width];
    let mut width = MIN_SIZE.width;
    while width <= 1100.0 {
        widths.push(width);
        width += 40.0;
    }
    widths
}

/// The chip record the last frame drew.
fn chip_record() -> widgets::Record {
    widgets::records()
        .into_iter()
        .find(|record| matches!(record.look, widgets::Look::Chip { .. }))
        .expect("the chip was recorded")
}

/// Clicks at `pos` in a window of `size`, in two frames.
fn click_sized(
    ctx: &egui::Context,
    view: &mut WindowView<FakeSpawner>,
    host: &mut FakeHost,
    size: Size,
    pos: egui::Pos2,
) {
    let button = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame_sized(
        ctx,
        view,
        host,
        size,
        vec![Event::PointerMoved(pos), button(true)],
    );
    frame_sized(ctx, view, host, size, vec![button(false)]);
    frame_sized(ctx, view, host, size, vec![Event::PointerGone]);
}

/// Every indicator, in both languages and both themes, at the minimum
/// size, the default size and a sweep of widths: the chip paints its dot,
/// its chevron and at least one character of its status inside its rect
/// (a cut text a start of the full one and the ellipsis), and the
/// checkbox and the Settings switch lie inside the window, whole. At the
/// two named sizes a click on the chip opens the report and a second one
/// closes it.
#[test]
fn the_chip_paints_its_status_at_every_width() {
    for lang in Lang::ALL {
        for theme in THEMES {
            for (enabled, status) in every_indicator_input() {
                let ctx = themed(theme);
                let mut host = FakeHost::of(&format!("[mic]\nenabled = {enabled}\n"));
                host.status = status.clone();
                let platform = ViewPlatform { lang, ..PLATFORM };
                let mut view = view_on(&host, platform);
                let full = mic_indicator(enabled, &status).text.render(lang);
                for width in chip_sweep() {
                    let size = Size {
                        width,
                        height: if width == DEFAULT_SIZE.width {
                            DEFAULT_SIZE.height
                        } else {
                            MIN_SIZE.height
                        },
                    };
                    let at = format!("{lang:?} {theme:?} {full:?} at {width}");
                    frame_sized(&ctx, &mut view, &mut host, size, Vec::new());
                    frame_sized(&ctx, &mut view, &mut host, size, Vec::new());
                    let chip = chip_record();
                    assert_eq!(chip.label, full, "{at}");
                    assert_chip_paint(&at, &chip);
                    assert!(
                        chip.rect.left() >= -0.5 && chip.rect.right() <= width + 0.5,
                        "{at}: the chip at {:?}",
                        chip.rect
                    );
                    for label in [Text::Settings.render(lang), Text::MicBox.render(lang)] {
                        let record = painted(&label);
                        assert!(
                            record.rect.left() >= -0.5 && record.rect.right() <= width + 0.5,
                            "{at}: {label:?} at {:?}",
                            record.rect
                        );
                        assert!(!record.elided, "{at}: {label:?} is elided");
                        if let Some(content) = record.content {
                            assert!(
                                record.rect.expand(0.5).contains_rect(content),
                                "{at}: {label:?}"
                            );
                        }
                    }
                    let room = view.last_chip_room.expect("the header measured its room");
                    let rows = header_rows(room, Widths::of(lang).chip_room);
                    assert_eq!(view.last_header_rows, Some(rows), "{at}");
                    if lang == Lang::En {
                        assert_english_chip_in_place(&at, &ctx, &chip, room);
                    }
                    if size == MIN_SIZE || size == DEFAULT_SIZE {
                        for open in [true, false] {
                            let pos = chip.rect.center();
                            click_sized(&ctx, &mut view, &mut host, size, pos);
                            assert_eq!(view.report.is_open(), open, "{at}");
                        }
                    }
                }
            }
        }
    }
}

/// The width of `text` in the chip's font.
fn chip_text_width(ctx: &egui::Context, text: &str) -> f32 {
    let font = egui::TextStyle::Button.resolve(&ctx.global_style());
    ctx.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER)
            .size()
            .x
    })
}

/// The English chip as it always was: on the first row, which left it at
/// least its chip room, right after the checkbox and level with it, before
/// the Settings switch, as wide as its fixed parts and its text (whole, or
/// cut to the room).
fn assert_english_chip_in_place(at: &str, ctx: &egui::Context, chip: &widgets::Record, room: f32) {
    assert!(room >= Widths::of(Lang::En).chip_room, "{at}: room {room}");
    let mic_box = painted(&Text::MicBox.render(Lang::En));
    let switch = painted(&Text::Settings.render(Lang::En));
    assert!(
        (chip.rect.center().y - mic_box.rect.center().y).abs() < 0.5,
        "{at}: the chip at {:?}, the box at {:?}",
        chip.rect,
        mic_box.rect
    );
    assert!(
        (chip.rect.left() - (mic_box.rect.right() + COLUMN_GAP)).abs() < 0.5,
        "{at}: the chip at {:?} after the box at {:?}",
        chip.rect,
        mic_box.rect
    );
    assert!(chip.rect.width() <= room + 0.5, "{at}");
    assert!(
        chip.rect.right() <= switch.rect.left() - COLUMN_GAP + 0.5,
        "{at}"
    );
    let painted_text = chip
        .chip
        .as_ref()
        .and_then(|paint| paint.text.as_ref())
        .map(|(text, _)| text.clone())
        .unwrap_or_default();
    let width = widgets::CHIP_FIXED + chip_text_width(ctx, &painted_text);
    assert!(
        (chip.rect.width() - width).abs() < 0.5,
        "{at}: the chip is {} wide for {painted_text:?}",
        chip.rect.width()
    );
    if !chip.elided {
        assert_eq!(painted_text, chip.label, "{at}");
    }
}

/// The first header row's room and the chip's record in a window of
/// `width`, after two frames.
fn header_at(
    ctx: &egui::Context,
    view: &mut WindowView<FakeSpawner>,
    host: &mut FakeHost,
    width: f32,
) -> (f32, widgets::Record) {
    let size = Size {
        width,
        height: MIN_SIZE.height,
    };
    frame_sized(ctx, view, host, size, Vec::new());
    frame_sized(ctx, view, host, size, Vec::new());
    let room = view.last_chip_room.expect("the header measured its room");
    (room, chip_record())
}

/// Russian puts the chip alone on a second row, left-aligned under the
/// title, at the minimum and the default size, and back on the first row
/// once the window leaves it the Russian chip room: just under the
/// threshold width it stacks, just past it it does not, and its widest
/// label then shows whole.
#[test]
fn russian_stacks_the_chip_only_below_its_threshold() {
    let need = Widths::of(Lang::Ru).chip_room;
    for theme in THEMES {
        let ctx = themed(theme);
        let mut host = FakeHost::of("[mic]\nenabled = true\n");
        host.status = MicStatus::Failed("boom".to_string());
        let full = mic_indicator(true, &host.status).text.render(Lang::Ru);
        let platform = ViewPlatform {
            lang: Lang::Ru,
            ..PLATFORM
        };
        let mut view = view_on(&host, platform);
        for size in [MIN_SIZE, DEFAULT_SIZE] {
            let at = format!("{theme:?} at {}", size.width);
            frame_sized(&ctx, &mut view, &mut host, size, Vec::new());
            frame_sized(&ctx, &mut view, &mut host, size, Vec::new());
            assert_eq!(view.last_header_rows, Some(HeaderRows::Two), "{at}");
            let chip = chip_record();
            let mic_box = painted(&Text::MicBox.render(Lang::Ru));
            let header = view.last_header.expect("the header was drawn");
            assert!(chip.rect.top() >= mic_box.rect.bottom(), "{at}");
            assert!(
                (chip.rect.left() - (header.left() + PANEL_PADDING)).abs() < 0.5,
                "{at}: the chip at {:?} in {header:?}",
                chip.rect
            );
            assert!(!chip.elided, "{at}: {full:?}");
            assert!(header.contains_rect(chip.rect), "{at}");
        }
        // The room grows one for one with the width.
        let (room, _) = header_at(&ctx, &mut view, &mut host, DEFAULT_SIZE.width);
        let threshold = DEFAULT_SIZE.width + (need - room);
        assert!(threshold > DEFAULT_SIZE.width, "{theme:?}: {threshold}");
        let (below, _) = header_at(&ctx, &mut view, &mut host, threshold - 1.0);
        assert!(below < need, "{theme:?}: {below}");
        assert_eq!(view.last_header_rows, Some(HeaderRows::Two), "{theme:?}");
        for width in [threshold + 1.0, 1200.0] {
            let (above, chip) = header_at(&ctx, &mut view, &mut host, width);
            let at = format!("{theme:?} at {width}");
            assert!(above >= need, "{at}: {above}");
            assert_eq!(view.last_header_rows, Some(HeaderRows::One), "{at}");
            let mic_box = painted(&Text::MicBox.render(Lang::Ru));
            assert!(
                (chip.rect.center().y - mic_box.rect.center().y).abs() < 0.5,
                "{at}"
            );
            assert_eq!(chip.label, full, "{at}");
            assert!(!chip.elided, "{at}: {full:?}");
            assert_chip_paint(&at, &chip);
        }
    }
}

/// At the default size every status English shows whole, Russian shows
/// whole too.
#[test]
fn at_the_default_size_russian_shows_whole_what_english_does() {
    let mut whole_in_english = 0;
    for (enabled, status) in every_indicator_input() {
        let elided = |lang: Lang| {
            let ctx = themed(egui::Theme::Light);
            let mut host = FakeHost::of(&format!("[mic]\nenabled = {enabled}\n"));
            host.status = status.clone();
            let mut view = view_on(&host, ViewPlatform { lang, ..PLATFORM });
            frame_sized(&ctx, &mut view, &mut host, DEFAULT_SIZE, Vec::new());
            frame_sized(&ctx, &mut view, &mut host, DEFAULT_SIZE, Vec::new());
            let chip = chip_record();
            assert_chip_paint(&format!("{lang:?} {status:?}"), &chip);
            chip.elided
        };
        if !elided(Lang::En) {
            whole_in_english += 1;
            assert!(!elided(Lang::Ru), "{enabled} {status:?}");
        }
    }
    // Every status but the denied and the unavailable microphone.
    let denied_or_unavailable = every_indicator_input()
        .iter()
        .filter(|(_, status)| {
            matches!(
                status,
                MicStatus::Active {
                    capture: CaptureStatus::Disabled | CaptureStatus::Unavailable { .. },
                    ..
                }
            )
        })
        .count();
    assert!(denied_or_unavailable > 0);
    assert_eq!(
        whole_in_english,
        every_indicator_input().len() - denied_or_unavailable
    );
}

/// Each language's chip room holds its labels whole, measured in the
/// shipped fonts, with no more than a point to spare: in English one
/// character of any status and the ellipsis, which the first row leaves
/// at the minimum size; in Russian every status but the denied and the
/// unavailable microphone.
#[test]
fn the_chip_room_holds_its_labels_whole() {
    let ctx = themed(egui::Theme::Light);
    // The English first row at the minimum size holds the English room
    // (the frames also load the fonts the measures need).
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    let mut view = view(&host);
    let (room, _) = header_at(&ctx, &mut view, &mut host, MIN_SIZE.width);
    assert!(room >= Widths::of(Lang::En).chip_room, "{room}");
    assert_eq!(view.last_header_rows, Some(HeaderRows::One));
    let mut widest = [0.0_f32; 2];
    for indicator in every_indicator() {
        let english = indicator.text.render(Lang::En);
        let first: String = english.chars().take(1).chain([ELLIPSIS]).collect();
        let need = widgets::CHIP_FIXED + chip_text_width(&ctx, &first);
        assert!(
            need <= Widths::of(Lang::En).chip_room,
            "{first:?} needs {need}"
        );
        widest[0] = widest[0].max(need);
        if matches!(
            indicator.text,
            Text::IndicatorDenied | Text::IndicatorUnavailable { .. }
        ) {
            continue;
        }
        let russian = indicator.text.render(Lang::Ru);
        let need = widgets::CHIP_FIXED + chip_text_width(&ctx, &russian);
        assert!(
            need <= Widths::of(Lang::Ru).chip_room,
            "{russian:?} needs {need}"
        );
        widest[1] = widest[1].max(need);
    }
    for (lang, widest) in [(Lang::En, widest[0]), (Lang::Ru, widest[1])] {
        let room = Widths::of(lang).chip_room;
        assert!(room - widest < 1.0, "{lang:?}: {room} for {widest}");
    }
}

/// The open report: "Checking…" with the spinner until the probe comes
/// back, then the report in monospace in a surface-2 inset under the
/// header row, inside the header panel.
#[test]
fn the_report_shows_checking_then_the_report() {
    for theme in THEMES {
        let ctx = themed(theme);
        let mut host = FakeHost::of(config::DEFAULT_CONFIG);
        let mut view = view(&host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert_eq!(view.last_report, None);
        view.carry_out(Intent::ToggleReport, &mut host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        let report = view.last_report.clone().expect("the report was drawn");
        assert!(report.checking);
        let header = view.last_header.expect("the header was drawn");
        let chip = view.last_chip.expect("the chip was drawn");
        assert!(header.contains_rect(report.inset));
        assert!(report.inset.top() >= chip.bottom());
        assert_eq!(host.probes, [0]);

        assert!(view.probe_finished(probe_result(0, 0), Instant::now()));
        frame(&ctx, &mut view, &mut host, Vec::new());
        let report = view.last_report.clone().expect("the report was drawn");
        assert!(!report.checking);
        // A short report is not capped: the inset shrinks to show it
        // whole.
        assert!(report.content_height < report.cap, "{report:?}");
        assert!(
            report.inset.height() <= report.content_height + 2.0 * REPORT_PADDING + 2.0,
            "{report:?}"
        );
        // Closing it removes it.
        view.carry_out(Intent::ToggleReport, &mut host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert_eq!(view.last_report, None);
    }
}

/// Runs one frame of `view` and returns the frame's repaint delay and the
/// spinners' repaint requests.
fn timed_frame(
    ctx: &egui::Context,
    view: &mut WindowView<FakeSpawner>,
    host: &mut FakeHost,
) -> (Duration, Vec<(egui::Rect, Duration)>) {
    let output = ctx.run_ui(input(Vec::new()), |ui| view.ui(ui, host));
    let delay = output
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .map_or(Duration::MAX, |viewport| viewport.repaint_delay);
    output.drop_without_applying_deltas();
    (delay, widgets::spinner_requests())
}

/// Runs frames until one asks for no repaint at all, and returns the
/// spinners' requests of that frame.
fn settled_frame(
    ctx: &egui::Context,
    view: &mut WindowView<FakeSpawner>,
    host: &mut FakeHost,
) -> Vec<(egui::Rect, Duration)> {
    for _ in 0..60 {
        let (delay, requests) = timed_frame(ctx, view, host);
        if delay == Duration::MAX {
            return requests;
        }
    }
    panic!("the view never settled");
}

/// The open report's "Checking…" spinner asks for its next frame after
/// `SPINNER_FRAME`, and nothing does once the report is shown.
#[test]
fn the_checking_spinner_asks_for_a_throttled_frame() {
    let ctx = themed(egui::Theme::Light);
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    let mut view = view(&host);
    view.carry_out(Intent::ToggleReport, &mut host);
    // Once the panels are laid out, every frame of the open report asks
    // for exactly the spinner's throttled frame.
    let mut settled = false;
    for _ in 0..60 {
        let (delay, requests) = timed_frame(&ctx, &mut view, &mut host);
        assert!(
            view.last_report
                .as_ref()
                .is_some_and(|report| report.checking)
        );
        if delay != Duration::ZERO {
            assert_eq!(delay, widgets::SPINNER_FRAME);
            assert_eq!(requests.len(), 1, "{requests:?}");
            assert_eq!(requests[0].1, widgets::SPINNER_FRAME);
            settled = true;
            break;
        }
    }
    assert!(settled, "the report never settled on the spinner's frame");
    assert!(view.probe_finished(probe_result(0, 0), Instant::now()));
    let requests = settled_frame(&ctx, &mut view, &mut host);
    assert!(
        view.last_report
            .as_ref()
            .is_some_and(|report| !report.checking)
    );
    assert!(requests.is_empty(), "{requests:?}");
}

/// An install on a progress step shows a spinner status line, which asks
/// for one throttled frame.
#[test]
fn an_install_in_progress_asks_for_a_throttled_frame() {
    let install = InstallView {
        state: InstallState::Preparing,
        running: true,
    };
    let (ctx, mut view, mut host) = install_view(install, Presence::Unknown);
    // Once the panels are laid out, every frame asks for exactly the
    // spinner's throttled frame.
    for _ in 0..60 {
        let (delay, requests) = timed_frame(&ctx, &mut view, &mut host);
        assert!(!view.last_install_lines.is_empty());
        if delay != Duration::ZERO {
            assert_eq!(delay, widgets::SPINNER_FRAME);
            assert_eq!(requests.len(), 1, "{requests:?}");
            return;
        }
    }
    panic!("the install never settled on the spinner's frame");
}

#[test]
fn the_default_list_page_asks_for_no_spinner_frame() {
    let ctx = themed(egui::Theme::Dark);
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    let mut view = view(&host);
    for _ in 0..3 {
        let (_, requests) = timed_frame(&ctx, &mut view, &mut host);
        assert!(requests.is_empty(), "{requests:?}");
    }
    assert!(settled_frame(&ctx, &mut view, &mut host).is_empty());
}

/// A report longer than its cap: the viewport is exactly the cap (30 % of
/// the window), and a wheel over it scrolls it while the volume sliders
/// stay where they were.
#[test]
fn a_long_report_is_capped_and_scrolls() {
    let ctx = themed(egui::Theme::Light);
    let mut host = FakeHost::of(VOLUMES);
    let mut view = view(&host);
    frame(&ctx, &mut view, &mut host, Vec::new());
    view.carry_out(Intent::ToggleReport, &mut host);
    frame(&ctx, &mut view, &mut host, Vec::new());
    // One note of one long word, which wraps anywhere, so the text
    // reaches the right edge of the width it is given.
    let mut result = probe_result(0, 60);
    result
        .check
        .notes
        .push(crate::config::ConfigNote::CannotLocate {
            detail: "x".repeat(400),
        });
    assert!(view.probe_finished(result, Instant::now()));
    frame(&ctx, &mut view, &mut host, Vec::new());
    frame(&ctx, &mut view, &mut host, Vec::new());
    let report = view.last_report.clone().expect("the report was drawn");
    assert!(!report.checking);
    assert!(report.content_height > report.cap);
    assert_eq!(report.cap, 0.3 * DEFAULT_SIZE.height);
    assert!(
        (report.viewport.height() - report.cap).abs() < 0.5,
        "{report:?}"
    );
    assert!(
        (report.inset.height() - report.cap - 2.0 * REPORT_PADDING).abs() < 2.5,
        "{report:?}"
    );
    assert_eq!(report.offset, 0.0);
    // The text leaves the scroll gutter free on the viewport's right,
    // where the thin thumb floats.
    let gutter = report.viewport.right() - report.content.right();
    assert!(gutter >= SCROLL_GUTTER - 0.5, "gutter {gutter}: {report:?}");
    assert!(report.content.left() >= report.viewport.left() - 0.5);
    // Everything stays inside the window, the sliders under the report.
    let window = egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        Vec2::new(DEFAULT_SIZE.width, DEFAULT_SIZE.height),
    );
    let sliders: Vec<egui::Rect> = view.last_sliders.iter().map(|record| record.rect).collect();
    assert_eq!(sliders.len(), 3);
    for rect in &sliders {
        assert!(window.contains_rect(*rect), "{rect:?}");
        assert!(rect.top() >= report.inset.bottom(), "{rect:?}");
    }

    let inside = report.viewport.center();
    let wheel = Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: Vec2::new(0.0, -100.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        &ctx,
        &mut view,
        &mut host,
        vec![Event::PointerMoved(inside), wheel],
    );
    for _ in 0..3 {
        frame(&ctx, &mut view, &mut host, Vec::new());
    }
    let scrolled = view.last_report.clone().expect("the report was drawn");
    assert!(scrolled.offset > 0.0, "{scrolled:?}");
    let after: Vec<egui::Rect> = view.last_sliders.iter().map(|record| record.rect).collect();
    assert_eq!(sliders, after);
}

/// In a short window the cap shrinks to what the other parts leave, but
/// never below one monospace line.
#[test]
fn the_report_cap_follows_the_room_left_at_the_minimum_size() {
    let ctx = themed(egui::Theme::Dark);
    let mut host = FakeHost::of(VOLUMES);
    let wayland = ViewPlatform {
        hotkeys_supported: false,
        ..PLATFORM
    };
    let mut view = view_on(&host, wayland);
    frame_sized(&ctx, &mut view, &mut host, MIN_SIZE, Vec::new());
    view.carry_out(Intent::ToggleReport, &mut host);
    frame_sized(&ctx, &mut view, &mut host, MIN_SIZE, Vec::new());
    assert!(view.probe_finished(probe_result(0, 60), Instant::now()));
    for _ in 0..2 {
        frame_sized(&ctx, &mut view, &mut host, MIN_SIZE, Vec::new());
    }
    let report = view.last_report.clone().expect("the report was drawn");
    let line = ctx
        .fonts_mut(|fonts| fonts.row_height(&FontId::monospace(crate::window::tokens::MONO_SIZE)));
    assert!(report.cap >= line, "{report:?}");
    assert!(report.cap <= 0.3 * MIN_SIZE.height);
    assert!(
        (report.viewport.height() - report.cap).abs() < 0.5,
        "{report:?}"
    );
    assert!(view.last_wayland.is_some());
    // The header, the report and the volume panel stay inside the window.
    let header = view.last_header.expect("the header was drawn");
    assert!(header.bottom() <= MIN_SIZE.height, "{header:?}");
    for record in &view.last_sliders {
        assert!(record.rect.bottom() <= MIN_SIZE.height, "{record:?}");
    }
}

/// The Wayland notice is a muted, wrapped line in the header panel, under
/// the header row and inside the window's width.
#[test]
fn the_wayland_notice_is_a_muted_line_in_the_header() {
    let ctx = themed(egui::Theme::Light);
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    let wayland = ViewPlatform {
        hotkeys_supported: false,
        ..PLATFORM
    };
    let mut view = view_on(&host, wayland);
    frame_sized(&ctx, &mut view, &mut host, MIN_SIZE, Vec::new());
    let mut output = ctx.run_ui(input_sized(MIN_SIZE, Vec::new()), |ui| {
        view.ui(ui, &mut host)
    });
    let shapes = std::mem::take(&mut output.shapes);
    output.drop_without_applying_deltas();
    let notice = view.last_wayland.expect("the notice was drawn");
    let header = view.last_header.expect("the header was drawn");
    assert!(header.contains_rect(notice));
    assert!(notice.right() <= MIN_SIZE.width - PANEL_PADDING + 0.5);
    assert!(notice.top() >= view.last_chip.expect("the chip").bottom());
    let muted = theme::color(crate::window::tokens::Theme::Light, Token::TextMuted);
    let text = shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.text().starts_with("Global hotkeys") => {
                Some(text.clone())
            }
            _ => None,
        })
        .expect("the notice's text");
    assert!(text.galley.rows.len() > 1, "it wraps");
    let colour = text.galley.job.sections[0].format.color;
    assert!(
        colour == muted || text.fallback_color == muted || text.override_text_color == Some(muted),
        "{colour:?}"
    );
}

/// The header and the volume panel are one surface block, each with a
/// hairline under it; the central panel under them is the background.
#[test]
fn the_header_and_the_volumes_form_the_surface_block() {
    for theme in THEMES {
        let ctx = themed(theme);
        let mut host = FakeHost::of(VOLUMES);
        let mut view = view(&host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        let mut output = ctx.run_ui(input(Vec::new()), |ui| view.ui(ui, &mut host));
        let shapes = std::mem::take(&mut output.shapes);
        output.drop_without_applying_deltas();
        let design = theme::theme_of(theme);
        let surface = theme::color(design, Token::Surface);
        let border = theme::color(design, Token::Border);
        let header = view.last_header.expect("the header was drawn");
        let fills: Vec<egui::Rect> = shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(rect) if rect.fill == surface => Some(rect.rect),
                _ => None,
            })
            .collect();
        assert!(
            fills
                .iter()
                .any(|rect| rect.contains_rect(header.shrink(1.0))),
            "{theme:?}: the header's surface fill"
        );
        let first = slider(&view, VolumeControl::Sounds).rect;
        let last = slider(&view, VolumeControl::CallMic).rect;
        assert!(
            fills
                .iter()
                .any(|rect| rect.contains_rect(first.union(last)) && rect.top() >= header.top()),
            "{theme:?}: the volume panel's surface fill"
        );
        // Full-width border hairlines: under the header and under the
        // volume panel.
        let mut hairlines = Vec::new();
        for clipped in &shapes {
            if let egui::Shape::LineSegment { points, stroke } = &clipped.shape
                && stroke.color == border
                && points[0].y == points[1].y
                && (points[1].x - points[0].x).abs() >= DEFAULT_SIZE.width - 1.0
            {
                hairlines.push(points[0].y);
            }
        }
        hairlines.sort_by(f32::total_cmp);
        assert_eq!(hairlines.len(), 2, "{theme:?}: {hairlines:?}");
        assert!(hairlines[0] >= header.bottom() - 1.0 && hairlines[0] < first.top());
        assert!(hairlines[1] > last.bottom());
        // No group frame around the volumes any more.
        let group_strokes = shapes.iter().any(|clipped| match &clipped.shape {
            egui::Shape::Rect(rect) => {
                rect.stroke.width > 0.0 && rect.rect.contains_rect(first.union(last))
            }
            _ => false,
        });
        assert!(!group_strokes, "{theme:?}: a frame around the volumes");
    }
}

/// While the mic is off the call rows are dimmed and the caption says
/// "off"; while the config is broken every row is disabled; the readouts
/// are monospace and right-aligned in their cells.
#[test]
fn the_volume_rows_are_dimmed_or_disabled_by_their_look() {
    use crate::window::style::SliderLook;
    let on = format!("{VOLUMES}enabled = true\n");
    for theme in THEMES {
        for (text, broken, expected) in [
            (
                VOLUMES.to_owned(),
                false,
                [SliderLook::Normal, SliderLook::Dimmed, SliderLook::Dimmed],
            ),
            (on.clone(), false, [SliderLook::Normal; 3]),
            (VOLUMES.to_owned(), true, [SliderLook::Disabled; 3]),
        ] {
            let ctx = themed(theme);
            let mut host = FakeHost::of(&text);
            let mut view = view(&host);
            if broken {
                host.next_reload = Some(Err("bad toml".to_owned()));
                view.carry_out(Intent::Reload, &mut host);
            }
            frame(&ctx, &mut view, &mut host, Vec::new());
            let mut output = ctx.run_ui(input(Vec::new()), |ui| view.ui(ui, &mut host));
            let shapes = std::mem::take(&mut output.shapes);
            output.drop_without_applying_deltas();
            let looks: Vec<SliderLook> = view.last_sliders.iter().map(|r| r.look).collect();
            assert_eq!(looks, expected, "{theme:?} broken {broken}");
            for record in widgets::records() {
                if let widgets::Look::Slider { look, .. } = record.look {
                    assert!(expected.contains(&look));
                }
            }
            let design = theme::theme_of(theme);
            let texts: Vec<egui::epaint::TextShape> = shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) => Some(text.clone()),
                    _ => None,
                })
                .collect();
            let caption = texts
                .iter()
                .find(|text| text.galley.text().starts_with("MIC TO CALL"))
                .expect("the caption");
            let mic_off = text == VOLUMES;
            assert_eq!(
                caption.galley.text().ends_with(en(Text::MicOffSuffix)),
                mic_off,
                "{theme:?}: {}",
                caption.galley.text()
            );
            for (index, (control, readout, cell)) in view.last_readouts.iter().enumerate() {
                let shape = texts
                    .iter()
                    .find(|text| {
                        text.galley.text() == readout
                            && cell.intersects(text.visual_bounding_rect())
                    })
                    .unwrap_or_else(|| panic!("{control:?}'s readout"));
                let format = &shape.galley.job.sections[0].format;
                assert_eq!(format.font_id.family, FontFamily::Monospace);
                assert_eq!(
                    format.color,
                    theme::color(design, expected[index].readout())
                );
                let bounds = shape.visual_bounding_rect();
                assert!(
                    (bounds.right() - cell.right()).abs() < 1.0,
                    "{control:?} right-aligned: {bounds:?} in {cell:?}"
                );
                let label = en(volume_texts(*control).0);
                let label = texts
                    .iter()
                    .find(|text| text.galley.text() == label)
                    .unwrap_or_else(|| panic!("{control:?}'s label"));
                assert_eq!(
                    label.galley.job.sections[0].format.color,
                    theme::color(design, expected[index].label())
                );
            }
        }
    }
}

/// A gain above 200 % puts the painted handle at the slider's right end
/// and reads "350%"; a press at the painted handle's centre makes no edit.
#[test]
fn a_gain_above_the_range_puts_the_handle_at_the_right_end() {
    let text = VOLUMES.replace("master_gain = 0.8", "master_gain = 3.5");
    let mut host = FakeHost::of(&text);
    let (ctx, mut view) = volume_view(&mut host);
    assert_eq!(view.last_readouts[0].1, "350%");
    let rect = slider(&view, VolumeControl::Sounds).rect;
    let handle = widgets::records()
        .into_iter()
        .find_map(|record| match record.look {
            widgets::Look::Slider { handle_x, .. } if record.rect == rect => Some(handle_x),
            _ => None,
        })
        .expect("the slider was recorded");
    let right = crate::window::layout::slider_handle_x(
        rect.left(),
        rect.width(),
        rect.height(),
        SLIDER_MAX,
        SLIDER_MAX,
    );
    assert_eq!(handle, right);
    assert_eq!(handle_at(rect, 3.5).x, right);
    press_handle(&ctx, &mut view, &mut host, VolumeControl::Sounds);
    assert!(host.edits.is_empty(), "{:?}", host.edits);
}

/// A list view of `text` in `theme`, laid out by two frames.
fn list_view(text: &str, theme: egui::Theme) -> (egui::Context, WindowView<FakeSpawner>, FakeHost) {
    let ctx = themed(theme);
    let mut host = FakeHost::of(text);
    let spawner = FakeSpawner {
        log: host.log.clone(),
        ..FakeSpawner::default()
    };
    let mut view = WindowView::new(&host, Auditions::new(spawner), PLATFORM);
    frame(&ctx, &mut view, &mut host, Vec::new());
    frame(&ctx, &mut view, &mut host, Vec::new());
    (ctx, view, host)
}

/// The id of the row named `name`.
fn row_id(view: &WindowView<FakeSpawner>, name: &str) -> SoundId {
    view.model
        .rows()
        .into_iter()
        .find(|row| row.name == name)
        .unwrap_or_else(|| panic!("{name} is listed"))
        .id
}

/// The row `id` as the last frame drew it.
fn drawn_row(view: &WindowView<FakeSpawner>, id: SoundId) -> RowRecord {
    view.last_rows
        .iter()
        .find(|record| record.id == id)
        .cloned()
        .expect("the row was drawn")
}

/// The painted hotkey field the last frame drew in `row`'s cell.
fn row_hotkey(row: &RowRecord) -> (String, HotkeyFieldLook) {
    widgets::records()
        .into_iter()
        .find_map(|record| match record.look {
            widgets::Look::Hotkey(look) if row.hotkey.contains(record.rect.center()) => {
                Some((record.label, look))
            }
            _ => None,
        })
        .expect("the row's hotkey field was drawn")
}

/// Clicks at `pos`: a press frame, then a release frame.
fn click_pos(
    ctx: &egui::Context,
    view: &mut WindowView<FakeSpawner>,
    host: &mut FakeHost,
    pos: egui::Pos2,
) {
    frame(
        ctx,
        view,
        host,
        vec![Event::PointerMoved(pos), pointer(pos, true)],
    );
    frame(ctx, view, host, vec![pointer(pos, false)]);
}

/// The toolbar sits above the list, outside its scroll area: the
/// upper-cased caption with the row count, and "Add sound…" at its right
/// edge, enabled exactly while the config can be edited and no picker is
/// open.
#[test]
fn the_toolbar_shows_the_count_and_add_sound_above_the_list() {
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        let (ctx, mut view, mut host) = list_view(WITH_MINE, theme);
        let (toolbar, count) = view.last_toolbar.clone().expect("the toolbar was drawn");
        assert_eq!(count, view.model.rows().len().to_string());
        assert_eq!(count, "13");
        let list = view.last_list_rect.expect("the list was drawn");
        assert!(toolbar.bottom() <= list.top(), "{toolbar:?} over {list:?}");
        let add = painted(en(Text::AddSound));
        assert!(add.enabled);
        assert!(toolbar.contains_rect(add.rect), "{:?}", add.rect);
        // The button reaches the window margin; the rows stop at the
        // scroll gutter.
        let last = view.last_rows.last().expect("rows were drawn");
        assert!(
            (add.rect.right() - (last.line.right() + SCROLL_GUTTER)).abs() < 1.0,
            "{:?} against {:?}",
            add.rect,
            last.line
        );
        assert!((toolbar.right() - add.rect.right()).abs() < 1.0);
        assert!(matches!(
            add.look,
            widgets::Look::Button(look)
                if look == ButtonLook::of(ButtonKind::Secondary, ControlState::idle())
        ));

        // While a picker is open, the button takes no click.
        click_pos(&ctx, &mut view, &mut host, add.rect.center());
        assert_eq!(host.pickers.len(), 1, "{theme:?}");
        frame(&ctx, &mut view, &mut host, Vec::new());
        let add = painted(en(Text::AddSound));
        assert!(!add.enabled);
        click_pos(&ctx, &mut view, &mut host, add.rect.center());
        assert_eq!(host.pickers.len(), 1);

        // Nor while the config is broken.
        view.picked(PickerResult { tag: 0, path: None }, &mut host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert!(painted(en(Text::AddSound)).enabled);
        host.next_reload = Some(Err("bad toml".to_owned()));
        view.carry_out(Intent::Reload, &mut host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert!(!painted(en(Text::AddSound)).enabled);
    }
}

/// The cells run Play, name, hotkey, remove, left to right at the
/// layout's offsets; each row takes a pitch, its hairline included.
#[test]
fn the_rows_draw_play_name_hotkey_and_remove_in_a_row_pitch() {
    let (_ctx, view, _host) = list_view(WITH_MINE, egui::Theme::Light);
    let columns = view.last_columns.expect("the list was drawn");
    let offsets = columns.offsets();
    assert_eq!(view.last_rows.len(), 13);
    for pair in view.last_rows.windows(2) {
        let pitch = pair[1].line.top() - pair[0].line.top();
        assert!((pitch - ROW_PITCH).abs() < 0.01, "pitch {pitch}");
    }
    for row in &view.last_rows {
        let left = row.line.left();
        assert!((row.line.height() - (ROW_PITCH - HAIRLINE)).abs() < 0.01);
        assert!((row.play.left() - (left + offsets.play)).abs() < 0.01);
        assert!((row.name.left() - (left + offsets.name)).abs() < 0.01);
        assert!((row.hotkey.left() - (left + offsets.hotkey)).abs() < 0.01);
        assert!(row.play.right() < row.name.left());
        assert!(row.name.right() < row.hotkey.left());
    }
    // The rows leave the scroll gutter free on the list's right, where
    // the thin thumb floats; nothing is wider than the viewport.
    let list = view.last_list_rect.expect("the list was drawn");
    for row in &view.last_rows {
        let gutter = list.right() - row.line.right();
        assert!((gutter - SCROLL_GUTTER).abs() < 0.5, "gutter {gutter}");
    }
    let scroll = _ctx.global_style().spacing.scroll;
    assert_eq!(scroll.bar_width, crate::window::layout::SCROLL_THUMB);
    // Only the user's entry can be removed.
    let mine = drawn_row(&view, row_id(&view, "Mine"));
    let remove = mine.remove.expect("Mine is removable");
    assert!(mine.hotkey.right() < remove.left());
    assert!((remove.right() - mine.line.right()).abs() < 0.01);
    let rimshot = drawn_row(&view, row_id(&view, "Rimshot"));
    assert_eq!(rimshot.remove, None);
    // Each control is the control height.
    let play = widgets::records()
        .into_iter()
        .find(|record| mine.play.contains(record.rect.center()))
        .expect("Mine's Play was drawn");
    assert!((play.rect.height() - CONTROL_HEIGHT).abs() < 0.01);
    assert!(
        mine.play.contains_rect(play.rect),
        "{:?} in {:?}",
        play.rect,
        mine.play
    );
}

/// Play shows its triangle, Stop its square in the playing look, and the
/// playing row alone gets the accent-soft background.
#[test]
fn the_playing_row_shows_stop_on_an_accent_soft_background() {
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        let (ctx, mut view, mut host) = list_view(WITH_MINE, theme);
        assert!(view.last_rows.iter().all(|row| row.background.is_none()));
        let mine = row_id(&view, "Mine");
        let row = drawn_row(&view, mine);
        let play = widgets::records()
            .into_iter()
            .find(|record| row.play.contains(record.rect.center()))
            .expect("Play was drawn");
        assert_eq!(play.label, en(Text::Play));
        let widgets::Look::Button(look) = play.look else {
            panic!("{:?}", play.look);
        };
        assert_eq!(look.icon, Some(crate::window::style::ButtonIcon::Play));

        click_pos(&ctx, &mut view, &mut host, row.play.center());
        assert_eq!(view.auditions.playing(), Some(mine), "{theme:?}");
        frame(&ctx, &mut view, &mut host, Vec::new());
        for drawn in &view.last_rows {
            let expected = (drawn.id == mine).then_some(Token::AccentSoft);
            assert_eq!(drawn.background, expected, "{:?}", drawn.id);
        }
        let stop = painted(en(Text::Stop));
        let widgets::Look::Button(look) = stop.look else {
            panic!("{:?}", stop.look);
        };
        assert_eq!(look.icon, Some(crate::window::style::ButtonIcon::Stop));
        assert!(matches!(
            look.fill,
            Some(Token::Accent | Token::AccentHover)
        ));
        // The background is painted behind the row, in the theme's colour.
        let row = drawn_row(&view, mine);
        let fill = theme::color(theme::theme_of(theme), Token::AccentSoft);
        let painted_behind = ctx.run_ui(input(Vec::new()), |ui| view.ui(ui, &mut host));
        let found = painted_behind.shapes.iter().any(|clipped| {
            matches!(&clipped.shape, egui::Shape::Rect(rect)
                if rect.fill == fill && rect.rect.min == row.line.min)
        });
        assert!(found, "the accent-soft background was painted");
    }
}

/// A playing row's background covers the lines under it too, down to
/// its hairline.
#[test]
fn the_playing_row_background_covers_the_lines_under_it() {
    const CLASH: &str = "[[sound]]\nname = \"Bound\"\npath = \"builtin:demo\"\n\
        hotkey = \"CmdOrCtrl+Shift+5\"\n\
        [[sound]]\nname = \"Clash\"\npath = \"builtin:demo\"\n\
        hotkey = \"CmdOrCtrl+Shift+5\"\n";
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        let (ctx, mut view, mut host) = list_view(CLASH, theme);
        let clash = row_id(&view, "Clash");
        view.carry_out(Intent::Audition(clash), &mut host);
        assert_eq!(view.auditions.playing(), Some(clash), "{theme:?}");
        frame(&ctx, &mut view, &mut host, Vec::new());
        let row = drawn_row(&view, clash);
        assert_eq!(row.background, Some(Token::AccentSoft));
        assert_eq!(row.under.len(), 1, "{:?}", row.under);
        let under_bottom = row.under[0].2.bottom();
        let fill = theme::color(theme::theme_of(theme), Token::AccentSoft);
        let output = ctx.run_ui(input(Vec::new()), |ui| view.ui(ui, &mut host));
        let background = output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(rect) if rect.fill == fill && rect.rect.min == row.line.min => {
                    Some(rect.rect)
                }
                _ => None,
            })
            .expect("the accent-soft background was painted");
        assert!(
            background.bottom() >= under_bottom - 0.01,
            "{background:?} stops above the line under the row at {under_bottom}"
        );
        assert!((background.right() - row.line.right()).abs() < 0.01);
    }
}

/// The hotkey field of a row in each of its five states, and the
/// precedence: armed and requested beat a problem, a problem beats the
/// binding, and a refused binding looks like a binding (with the warn
/// note under the row).
#[test]
fn the_hotkey_field_shows_its_five_states_in_a_row() {
    const HOTKEYS: &str = "[[sound]]\nname = \"Bound\"\npath = \"builtin:demo\"\n\
        hotkey = \"CmdOrCtrl+Shift+5\"\n\
        [[sound]]\nname = \"Clash\"\npath = \"builtin:demo\"\n\
        hotkey = \"CmdOrCtrl+Shift+5\"\n\
        [[sound]]\nname = \"Free\"\npath = \"builtin:demo\"\n";
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        let (ctx, mut view, mut host) = list_view(HOTKEYS, theme);
        let (bound, clash, free) = (
            row_id(&view, "Bound"),
            row_id(&view, "Clash"),
            row_id(&view, "Free"),
        );
        let label = hotkey_label("CmdOrCtrl+Shift+5", PLATFORM.style);
        let (text, look) = row_hotkey(&drawn_row(&view, bound));
        assert_eq!(
            (text.as_str(), look),
            (label.as_str(), HotkeyFieldLook::Binding { faint: false })
        );
        let (text, look) = row_hotkey(&drawn_row(&view, clash));
        assert_eq!(
            (text.as_str(), look),
            (label.as_str(), HotkeyFieldLook::Problem)
        );
        let (text, look) = row_hotkey(&drawn_row(&view, free));
        assert_eq!(text, en(Text::HotkeyNone));
        assert!(matches!(look, HotkeyFieldLook::Empty { faint: false }));
        // The clash's problem line is under its row, in danger.
        let under = drawn_row(&view, clash).under;
        assert_eq!(under.len(), 1);
        assert_eq!(under[0].0, Token::Danger);

        // Requested, then armed, beat the problem.
        // (The row lies below the list's viewport, so the request goes in
        // as the field's intent.)
        view.carry_out(Intent::Capture(CaptureTarget::Sound(clash)), &mut host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        let (text, look) = row_hotkey(&drawn_row(&view, clash));
        assert_eq!(
            (text.as_str(), look),
            (en(Text::HotkeyWaiting), HotkeyFieldLook::Requested)
        );
        let id = *host
            .suspended
            .last()
            .expect("the capture suspended the hotkeys");
        assert!(view.capture_ack(id));
        frame(&ctx, &mut view, &mut host, Vec::new());
        let (text, look) = row_hotkey(&drawn_row(&view, clash));
        assert_eq!(
            (text.as_str(), look),
            (en(Text::HotkeyPressAKey), HotkeyFieldLook::Armed)
        );
        assert_eq!(
            row_hotkey(&drawn_row(&view, bound)).1,
            HotkeyFieldLook::Binding { faint: false }
        );
        frame(
            &ctx,
            &mut view,
            &mut host,
            vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
        );

        // A binding the OS refused still looks like a binding.
        let hotkey = hotkeys::parse_hotkey("CmdOrCtrl+Shift+5").unwrap();
        host.refused.insert(hotkey.id());
        view.refresh(&mut host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        let row = drawn_row(&view, bound);
        assert_eq!(
            row_hotkey(&row).1,
            HotkeyFieldLook::Binding { faint: false }
        );
        assert_eq!(row.under.len(), 1);
        assert_eq!(row.under[0].0, Token::Warn);
        assert_eq!(row.under[0].1, en(Text::HotkeyRefused));
    }
}

/// While the config is broken every hotkey field is disabled and looks it:
/// a bound row's label faint on the binding's fill, and no danger outline or
/// danger-soft tint on a clashing row's field, which shows a faint "None"
/// (a broken config shows only the bindings the board claimed, so the clash
/// has no label then), like an empty field.
#[test]
fn a_broken_config_draws_every_hotkey_field_faint() {
    const HOTKEYS: &str = "[[sound]]\nname = \"Bound\"\npath = \"builtin:demo\"\n\
        hotkey = \"CmdOrCtrl+Shift+5\"\n\
        [[sound]]\nname = \"Clash\"\npath = \"builtin:demo\"\n\
        hotkey = \"CmdOrCtrl+Shift+5\"\n\
        [[sound]]\nname = \"Free\"\npath = \"builtin:demo\"\n";
    // Tall enough that the three rows below the built-in ones are painted.
    let tall = Size {
        width: DEFAULT_SIZE.width,
        height: 1600.0,
    };
    for theme in THEMES {
        let (ctx, mut view, mut host) = list_view(HOTKEYS, theme);
        let (bound, clash, free) = (
            row_id(&view, "Bound"),
            row_id(&view, "Clash"),
            row_id(&view, "Free"),
        );
        // Enabled, the clash is a problem.
        assert_eq!(
            row_hotkey(&drawn_row(&view, clash)).1,
            HotkeyFieldLook::Problem
        );

        host.next_reload = Some(Err("bad toml".to_owned()));
        view.carry_out(Intent::Reload, &mut host);
        painted_frame(&ctx, &mut view, &mut host, tall);
        let shapes = painted_frame(&ctx, &mut view, &mut host, tall);
        let themed = theme::theme_of(theme);
        let label = hotkey_label("CmdOrCtrl+Shift+5", PLATFORM.style);
        let records = widgets::records();
        let field = |id: SoundId| {
            let row = drawn_row(&view, id);
            records
                .iter()
                .find(|record| {
                    matches!(record.look, widgets::Look::Hotkey(_))
                        && row.hotkey.contains(record.rect.center())
                })
                .cloned()
                .expect("the row's hotkey field was drawn")
        };
        let expected = [
            (
                bound,
                label.as_str(),
                HotkeyFieldLook::Binding { faint: true },
            ),
            (
                clash,
                en(Text::HotkeyNone),
                HotkeyFieldLook::Empty { faint: true },
            ),
            (
                free,
                en(Text::HotkeyNone),
                HotkeyFieldLook::Empty { faint: true },
            ),
        ];
        for (id, text, look) in expected {
            let record = field(id);
            assert!(!record.enabled, "{record:?}");
            assert_eq!(
                (record.label.as_str(), &record.look),
                (text, &widgets::Look::Hotkey(look))
            );
            let rect = record.rect;
            let ink = shapes
                .iter()
                .find_map(|(clip, shape)| match shape {
                    egui::Shape::Text(painted)
                        if painted.galley.job.text == text && rect.contains(painted.pos) =>
                    {
                        Some(painted_texts(&[(*clip, shape.clone())])[0].2)
                    }
                    _ => None,
                })
                .expect("the field's text was painted");
            assert_eq!(ink, theme::color(themed, Token::TextFaint));
            let danger = theme::color(themed, Token::Danger);
            let danger_soft = theme::color(themed, Token::DangerSoft);
            for (_, shape) in &shapes {
                if let egui::Shape::Rect(shape) = shape
                    && shape.rect.intersects(rect)
                {
                    assert_ne!(shape.stroke.color, danger, "a danger stroke in {rect:?}");
                    assert_ne!(shape.fill, danger_soft, "a danger-soft fill in {rect:?}");
                }
            }
        }
    }
}

/// The name: a field for an editable row, with the accent outline while
/// focused; a blank name in danger, focused or not, with its problem line
/// from the name column to the row's right edge; a label for a canonical
/// row and for every row of a broken config.
#[test]
fn the_name_field_follows_its_look() {
    use crate::window::style::Outline;
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        let (ctx, mut view, mut host) = list_view(WITH_MINE, theme);
        let mine = row_id(&view, "Mine");
        let rimshot = row_id(&view, "Rimshot");
        assert_eq!(drawn_row(&view, rimshot).name_look, NameLook::Label);
        assert_eq!(
            drawn_row(&view, mine).name_look,
            NameLook::Field {
                fill: Token::Surface,
                stroke: Outline::plain(Token::Border),
            }
        );
        let name_id = egui::Id::unique(("sound-name", mine));
        ctx.memory_mut(|memory| memory.request_focus(name_id));
        frame(&ctx, &mut view, &mut host, Vec::new());
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert_eq!(
            drawn_row(&view, mine).name_look,
            NameLook::Field {
                fill: Token::Surface,
                stroke: Outline::strong(Token::Accent),
            },
            "{theme:?}"
        );

        // The field fills its cell at the control height, focused too.
        let cell = drawn_row(&view, mine).name;
        let field = ctx
            .read_response(name_id)
            .expect("the field was drawn")
            .rect;
        assert!(
            cell.expand(0.5).contains_rect(field),
            "{field:?} in {cell:?}"
        );
        assert!((field.width() - cell.width()).abs() < 1.0, "{field:?}");
        assert!((field.height() - CONTROL_HEIGHT).abs() < 1.0, "{field:?}");

        // A blank name is danger, focused or not.
        view.carry_out(Intent::SetName(mine, "  ".to_owned()), &mut host);
        view.carry_out(Intent::CommitName(mine), &mut host);
        assert!(host.edits.is_empty(), "a blank name is not saved");
        ctx.memory_mut(|memory| memory.request_focus(name_id));
        frame(&ctx, &mut view, &mut host, Vec::new());
        frame(&ctx, &mut view, &mut host, Vec::new());
        let row = drawn_row(&view, mine);
        assert_eq!(
            row.name_look,
            NameLook::Field {
                fill: Token::DangerSoft,
                stroke: Outline::strong(Token::Danger),
            }
        );
        assert_eq!(row.under.len(), 1);
        let (tone, _, rect) = &row.under[0];
        assert_eq!(*tone, Token::Danger);
        assert!((rect.left() - row.name.left()).abs() < 0.5, "{rect:?}");
        assert!((rect.right() - row.line.right()).abs() < 0.5, "{rect:?}");
        assert!(rect.top() >= row.line.bottom());
        ctx.memory_mut(|memory| memory.surrender_focus(name_id));
        frame(&ctx, &mut view, &mut host, Vec::new());
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert_eq!(
            drawn_row(&view, mine).name_look,
            NameLook::Field {
                fill: Token::DangerSoft,
                stroke: Outline::plain(Token::Danger),
            }
        );

        // A broken config shows labels only.
        host.next_reload = Some(Err("bad toml".to_owned()));
        view.carry_out(Intent::Reload, &mut host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert!(
            view.last_rows
                .iter()
                .all(|row| row.name_look == NameLook::Label)
        );
    }
}

/// Types " too" at the end of the user's row's name through the view:
/// a click into the field, End, then the text.
fn type_into_mine(
    ctx: &egui::Context,
    view: &mut WindowView<FakeSpawner>,
    host: &mut FakeHost,
    mine: SoundId,
) {
    let name = drawn_row(view, mine).name;
    click_pos(ctx, view, host, name.center());
    frame(
        ctx,
        view,
        host,
        vec![key(egui::Key::End, egui::Modifiers::NONE)],
    );
    frame(ctx, view, host, vec![Event::Text(" too".to_owned())]);
    assert_eq!(view.model.rows().last().unwrap().name, "Mine too");
    assert!(host.edits.is_empty(), "nothing is saved while typing");
}

/// With pointer and keyboard input only: a click on the edited row's
/// Play, its remove, or "Add sound…" saves the rename first, although
/// Play is drawn before the name and "Add sound…" above the list.
#[test]
fn a_click_after_typing_a_name_saves_the_rename_first() {
    let renamed = WITH_MINE.replace("Mine", "Mine too");
    let rename = |raw: &crate::config::RawConfig| ConfigEdit::SetName {
        target: EntryTarget::Entry {
            index: 0,
            expected: raw.sounds[0].clone(),
        },
        name: "Mine too".to_owned(),
    };
    let original = config::parse(WITH_MINE).unwrap();

    // Play: the audition starts after the rename, under the new name.
    let (ctx, mut view, mut host) = list_view(WITH_MINE, egui::Theme::Light);
    let mine = row_id(&view, "Mine");
    type_into_mine(&ctx, &mut view, &mut host, mine);
    host.next_edit = Some(Ok((renamed.clone(), ListChange::Metadata)));
    let play = drawn_row(&view, mine).play.center();
    click_pos(&ctx, &mut view, &mut host, play);
    assert_eq!(host.edits, vec![rename(&original)]);
    assert_eq!(*host.log.borrow(), ["edit", "spawn"]);
    assert_eq!(view.auditions.playing(), Some(mine));
    assert_eq!(view.model.row(mine).unwrap().name, "Mine too");

    // Remove: the removal targets the renamed entry.
    let (ctx, mut view, mut host) = list_view(WITH_MINE, egui::Theme::Light);
    let mine = row_id(&view, "Mine");
    type_into_mine(&ctx, &mut view, &mut host, mine);
    host.next_edit = Some(Ok((renamed.clone(), ListChange::Metadata)));
    let remove = drawn_row(&view, mine).remove.unwrap().center();
    click_pos(&ctx, &mut view, &mut host, remove);
    let raw = config::parse(&renamed).unwrap();
    assert_eq!(
        host.edits,
        vec![
            rename(&original),
            ConfigEdit::RemoveSound {
                target: EntryTarget::Entry {
                    index: 0,
                    expected: raw.sounds[0].clone(),
                },
            },
        ]
    );

    // "Add sound…": the picker opens after the rename is saved.
    let (ctx, mut view, mut host) = list_view(WITH_MINE, egui::Theme::Light);
    let mine = row_id(&view, "Mine");
    type_into_mine(&ctx, &mut view, &mut host, mine);
    host.next_edit = Some(Ok((renamed.clone(), ListChange::Metadata)));
    let add = painted(en(Text::AddSound)).rect.center();
    click_pos(&ctx, &mut view, &mut host, add);
    assert_eq!(host.edits, vec![rename(&original)]);
    assert_eq!(*host.log.borrow(), ["edit", "picker"]);
}

/// Every shape of `shapes`, nested ones included, with its clip rect.
fn flat_shapes(shapes: &[egui::epaint::ClippedShape]) -> Vec<(egui::Rect, egui::Shape)> {
    fn walk(clip: egui::Rect, shape: &egui::Shape, out: &mut Vec<(egui::Rect, egui::Shape)>) {
        if let egui::Shape::Vec(shapes) = shape {
            for shape in shapes {
                walk(clip, shape, out);
            }
        } else {
            out.push((clip, shape.clone()));
        }
    }
    let mut out = Vec::new();
    for clipped in shapes {
        walk(clipped.clip_rect, &clipped.shape, &mut out);
    }
    out
}

/// Runs one frame of `view` and returns what it painted.
fn painted_frame(
    ctx: &egui::Context,
    view: &mut WindowView<FakeSpawner>,
    host: &mut FakeHost,
    size: Size,
) -> Vec<(egui::Rect, egui::Shape)> {
    let mut output = ctx.run_ui(input_sized(size, Vec::new()), |ui| view.ui(ui, host));
    let shapes = std::mem::take(&mut output.shapes);
    output.drop_without_applying_deltas();
    flat_shapes(&shapes)
}

/// The texts painted in `shapes`, each with its first section's font and
/// colour.
fn painted_texts(shapes: &[(egui::Rect, egui::Shape)]) -> Vec<(String, FontId, Color32)> {
    shapes
        .iter()
        .filter_map(|(_, shape)| match shape {
            egui::Shape::Text(text) => {
                let format = &text.galley.job.sections.first()?.format;
                // A galley laid out in the placeholder colour takes the
                // painter's.
                let color = match text.override_text_color {
                    Some(color) => color,
                    None if format.color == Color32::PLACEHOLDER => text.fallback_color,
                    None => format.color,
                };
                Some((text.galley.job.text.clone(), format.font_id.clone(), color))
            }
            _ => None,
        })
        .collect()
}

/// The card labelled `label` the last frame drew, with its tone.
fn card(label: &str) -> (CardTone, egui::Rect) {
    let record = painted(label);
    match record.look {
        widgets::Look::Card(tone) => (tone, record.rect),
        look => panic!("{label} is a {look:?}"),
    }
}

/// A card's frame and its bar as painted: the surface fill with the border
/// stroke and radius 8 over the card's rect, and the tone's fill clipped to
/// the 3 points down its left edge.
fn assert_card_painted(
    shapes: &[(egui::Rect, egui::Shape)],
    theme: egui::Theme,
    rect: egui::Rect,
    tone: CardTone,
) {
    let theme = theme::theme_of(theme);
    let frame = shapes.iter().any(|(_, shape)| match shape {
        egui::Shape::Rect(shape) => {
            shape.rect == rect
                && shape.fill == theme::color(theme, Token::Surface)
                && shape.stroke == Stroke::new(HAIRLINE, theme::color(theme, Token::Border))
                && shape.corner_radius == egui::CornerRadius::same(tokens::CARD_RADIUS)
        }
        _ => false,
    });
    assert!(frame, "the card's frame at {rect:?}");
    let bar = shapes.iter().any(|(clip, shape)| match shape {
        egui::Shape::Rect(shape) => {
            shape.fill == theme::color(theme, tone.bar())
                && (clip.left() - rect.left()).abs() < 0.01
                && (clip.width() - widgets::CARD_BAR_WIDTH).abs() < 0.01
        }
        _ => false,
    });
    assert!(bar, "the {tone:?} bar down {rect:?}");
}

/// The status lines the last frame drew, with their looks.
fn status_lines() -> Vec<(String, StatusLineLookOf)> {
    widgets::records()
        .into_iter()
        .filter_map(|record| match record.look {
            widgets::Look::StatusLine(look) => Some((record.label, look)),
            _ => None,
        })
        .collect()
}

type StatusLineLookOf = crate::window::style::StatusLineLook;

/// Every VB-CABLE and driver install state draws its block as a card in
/// the install lines' tone, each status line with its kind's mark and
/// colour, in both themes.
#[test]
fn every_install_state_draws_its_card_tone_and_line_kinds() {
    let mut tones = HashSet::new();
    let mut kinds = HashSet::new();
    for theme in THEMES {
        for (platform, state) in every_install_state()
            .into_iter()
            .map(|state| (PLATFORM, state))
            .chain(
                every_install_state()
                    .into_iter()
                    .map(|state| (DRIVER_PLATFORM, state)),
            )
        {
            if matches!(state, InstallState::Installed { .. }) {
                continue;
            }
            let running = device_block::activity(&state) == InstallActivity::Running;
            let install = InstallView {
                state: state.clone(),
                running,
            };
            let presence = if running {
                Presence::Unknown
            } else {
                Presence::Absent
            };
            let ctx = themed(theme);
            let mut host = FakeHost::of(config::DEFAULT_CONFIG);
            host.presence = presence;
            host.install = install.clone();
            let mut view = view_on(&host, platform);
            frame(&ctx, &mut view, &mut host, Vec::new());
            let shapes = painted_frame(&ctx, &mut view, &mut host, DEFAULT_SIZE);
            let lines = device_block::install_lines(&install, Lang::En);
            let (tone, rect) = card(en(Text::BlockName));
            assert_eq!(tone, lines.tone(), "{state:?}");
            assert_eq!(Some(rect), view.last_block_rect);
            assert_card_painted(&shapes, theme, rect, tone);
            let expected: Vec<_> = lines
                .lines
                .iter()
                .map(|line| (line.text.clone(), status_line_look(line.kind)))
                .collect();
            assert_eq!(status_lines(), expected, "{state:?}");
            for line in &lines.lines {
                kinds.insert(format!("{:?}", line.kind));
                // The line's text is painted in its look's colour.
                let look = status_line_look(line.kind);
                let ink = theme::color(theme::theme_of(theme), look.text);
                assert!(
                    painted_texts(&shapes)
                        .iter()
                        .any(|(text, _, color)| *text == line.text && *color == ink),
                    "{state:?}: {}",
                    line.text
                );
            }
            tones.insert(format!("{tone:?}"));
        }
    }
    for tone in ["Danger", "Warn", "Accent"] {
        assert!(tones.contains(tone), "{tone} in {tones:?}");
    }
    for kind in ["Progress", "Info", "Warning", "Problem"] {
        assert!(kinds.contains(kind), "{kind} in {kinds:?}");
    }
}

/// The block's links are painted in accent-text at the block's size.
#[test]
fn the_block_links_are_accent_text_at_the_block_size() {
    for theme in THEMES {
        let ctx = themed(theme);
        let mut host = FakeHost::of(config::DEFAULT_CONFIG);
        host.presence = Presence::Absent;
        let platform = ViewPlatform {
            offer: Offer::Link,
            ..PLATFORM
        };
        let mut view = view_on(&host, platform);
        frame(&ctx, &mut view, &mut host, Vec::new());
        let shapes = painted_frame(&ctx, &mut view, &mut host, DEFAULT_SIZE);
        let links: Vec<_> = widgets::records()
            .into_iter()
            .filter(|record| record.look == widgets::Look::Link)
            .collect();
        assert_eq!(links.len(), 2, "{links:?}");
        let ink = theme::color(theme::theme_of(theme), Token::AccentText);
        for link in links {
            let (_, font, color) = painted_texts(&shapes)
                .into_iter()
                .find(|(text, _, _)| *text == link.label)
                .expect("the link's text was painted");
            assert_eq!(color, ink);
            assert_eq!(font.size, tokens::BLOCK_SIZE);
        }
    }
}

/// A broken config shows the banner as a danger card: its error in
/// monospace danger text on the danger-soft inset, the path in muted
/// monospace elided in the middle (the full path as its tooltip) and
/// Reload, a secondary button, at the right inside the card.
#[test]
fn the_banner_shows_its_monospace_error_and_its_elided_path() {
    let long = format!("/Users/someone/{}/config.toml", "deep/".repeat(40));
    for theme in THEMES {
        let ctx = themed(theme);
        let mut host = FakeHost::of(config::DEFAULT_CONFIG);
        host.state = broken_state("TOML parse error at line 14", PathBuf::from(&long));
        let mut view = view(&host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        let shapes = painted_frame(&ctx, &mut view, &mut host, DEFAULT_SIZE);
        let banner = view.last_banner.clone().expect("the banner was drawn");
        let (tone, rect) = card(en(Text::BannerName));
        assert_eq!(tone, CardTone::Danger);
        assert_eq!(rect, banner.card);
        assert_card_painted(&shapes, theme, rect, tone);
        assert!(rect.contains_rect(banner.inset));
        assert!(rect.contains_rect(banner.reload));

        let themed = theme::theme_of(theme);
        let inset = shapes.iter().any(|(_, shape)| match shape {
            egui::Shape::Rect(shape) => {
                shape.rect == banner.inset && shape.fill == theme::color(themed, Token::DangerSoft)
            }
            _ => false,
        });
        assert!(inset, "the danger-soft inset");
        let texts = painted_texts(&shapes);
        let error =
            format!("failed to parse config {long}: invalid config: TOML parse error at line 14");
        assert_eq!(banner.error, error);
        let (_, font, color) = texts
            .iter()
            .find(|(text, _, _)| *text == error)
            .expect("the error was painted");
        assert_eq!(font.family, FontFamily::Monospace);
        assert_eq!(*color, theme::color(themed, Token::Danger));

        assert_ne!(banner.path, long);
        assert!(
            banner.path.contains(crate::window::layout::ELLIPSIS),
            "{}",
            banner.path
        );
        assert!(banner.path.ends_with("config.toml"), "{}", banner.path);
        assert_eq!(banner.path_tooltip.as_deref(), Some(long.as_str()));
        let (_, font, color) = texts
            .iter()
            .find(|(text, _, _)| *text == banner.path)
            .expect("the path was painted");
        assert_eq!(font.family, FontFamily::Monospace);
        assert_eq!(*color, theme::color(themed, Token::TextMuted));
        let width = measure(&ctx, font)(&banner.path);
        assert!(
            width <= banner.path_room + 0.01,
            "{width} > {}",
            banner.path_room
        );

        let reload = painted(en(Text::ConfigReload));
        assert_eq!(reload.rect, banner.reload);
        assert!(matches!(
            reload.look,
            widgets::Look::Button(look) if look == ButtonLook::of(ButtonKind::Secondary, ControlState::idle())
        ));
        // At the right of the card, inside its padding.
        assert!(
            rect.right() - banner.reload.right() <= 13.0,
            "{:?}",
            banner.reload
        );
    }
}

/// The note is a success card with its warn and danger lines as status
/// lines and Dismiss, a secondary button, at the bottom right; Dismiss
/// dismisses it.
#[test]
fn the_note_is_a_success_card_with_dismiss_at_the_bottom_right() {
    for theme in THEMES {
        let ctx = themed(theme);
        let mut host = FakeHost::of(config::DEFAULT_CONFIG);
        host.note = Some(PostInstallNote {
            enable_error: Some(read_only_config()),
            capture_denied: true,
        });
        let mut view = view(&host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        let shapes = painted_frame(&ctx, &mut view, &mut host, DEFAULT_SIZE);
        let (tone, rect) = card(en(Text::NoteName));
        assert_eq!(tone, CardTone::Success);
        assert_eq!(Some(rect), view.last_note_rect);
        assert_card_painted(&shapes, theme, rect, tone);
        assert_eq!(
            status_lines(),
            [
                (
                    en(Text::NoteMicAccessDenied).to_owned(),
                    status_line_look(LineKind::Warning)
                ),
                (
                    en(device_block::enable_failed_text(&read_only_config())).to_owned(),
                    status_line_look(LineKind::Problem)
                ),
            ]
        );
        let (_, dismiss) = view.last_note.clone().expect("the note was drawn");
        let record = painted(en(Text::Dismiss));
        assert_eq!(record.rect, dismiss);
        assert!(matches!(
            record.look,
            widgets::Look::Button(look) if look == ButtonLook::of(ButtonKind::Secondary, ControlState::idle())
        ));
        assert!(rect.contains_rect(dismiss));
        assert!(
            rect.right() - dismiss.right() <= 13.0,
            "{dismiss:?} in {rect:?}"
        );
        assert!(
            rect.bottom() - dismiss.bottom() <= 13.0,
            "{dismiss:?} in {rect:?}"
        );
        for (_, line) in widgets::records()
            .iter()
            .filter(|record| matches!(record.look, widgets::Look::StatusLine(_)))
            .map(|record| (record.label.clone(), record.rect))
        {
            assert!(line.bottom() <= dismiss.top(), "{line:?} above {dismiss:?}");
        }
        click_at(&ctx, &mut view, &mut host, dismiss.center());
        assert_eq!(host.dismissals, 1);
    }
}

/// The message bar spans the window's bottom edge on a danger-soft fill
/// with a danger hairline along its top; a short message takes one row,
/// without a tooltip, and the painted cross dismisses it.
#[test]
fn a_short_message_shows_in_the_bar_and_the_cross_dismisses_it() {
    for theme in THEMES {
        let ctx = themed(theme);
        let mut host = FakeHost::of(config::DEFAULT_CONFIG);
        let mut view = view(&host);
        view.message = Some("disk full".to_owned());
        frame(&ctx, &mut view, &mut host, Vec::new());
        let shapes = painted_frame(&ctx, &mut view, &mut host, DEFAULT_SIZE);
        let bar = view.last_message_bar.expect("the bar was drawn");
        assert_eq!(bar.left(), 0.0);
        assert_eq!(bar.right(), DEFAULT_SIZE.width);
        assert_eq!(bar.bottom(), DEFAULT_SIZE.height);
        let themed = theme::theme_of(theme);
        let fill = shapes.iter().any(|(_, shape)| match shape {
            egui::Shape::Rect(shape) => {
                shape.rect == bar && shape.fill == theme::color(themed, Token::DangerSoft)
            }
            _ => false,
        });
        let fills: Vec<_> = shapes
            .iter()
            .filter_map(|(_, shape)| match shape {
                egui::Shape::Rect(shape) => Some((shape.rect, shape.fill)),
                _ => None,
            })
            .collect();
        assert!(fill, "the danger-soft bar at {bar:?} in {fills:?}");
        let danger = Stroke::new(HAIRLINE, theme::color(themed, Token::Danger));
        let top = shapes.iter().any(|(_, shape)| match shape {
            egui::Shape::LineSegment { points, stroke } => {
                *stroke == danger && (points[0].y - bar.top()).abs() <= HAIRLINE
            }
            _ => false,
        });
        assert!(top, "the danger hairline along the top");
        assert_eq!(
            painted("disk full").look,
            widgets::Look::Message {
                elided: false,
                rows: 1
            }
        );
        let message = view.last_message.clone().expect("the message was drawn");
        assert_eq!(message.tooltip, None);
        assert!(bar.contains_rect(message.dismiss));
        click_at(&ctx, &mut view, &mut host, message.dismiss.center());
        assert_eq!(view.message, None);
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert_eq!(view.last_message_bar, None);
    }
}

/// A message of several kilobytes takes two rows, elided at the end, with
/// the full text as its tooltip, and the bar stays at its two-line height.
#[test]
fn a_long_message_is_cut_to_two_rows_with_its_full_text_as_the_tooltip() {
    let long = "could not decode the file ".repeat(200);
    assert!(long.len() > 4096);
    for size in [DEFAULT_SIZE, MIN_SIZE] {
        let ctx = themed(egui::Theme::Light);
        let mut host = FakeHost::of(config::DEFAULT_CONFIG);
        let mut view = view(&host);
        view.message = Some(long.clone());
        for _ in 0..2 {
            frame_sized(&ctx, &mut view, &mut host, size, Vec::new());
        }
        assert_eq!(
            painted(&long).look,
            widgets::Look::Message {
                elided: true,
                rows: 2
            }
        );
        let message = view.last_message.clone().expect("the message was drawn");
        assert_eq!(message.tooltip.as_deref(), Some(long.as_str()));
        let bar = view.last_message_bar.expect("the bar was drawn");
        let body = egui::TextStyle::Body.resolve(&ctx.global_style());
        let row = ctx.fonts_mut(|fonts| fonts.row_height(&body));
        let expected = crate::window::layout::message_bar_height(row);
        assert!(
            (bar.height() - expected).abs() < 1.0,
            "{} vs {expected}",
            bar.height()
        );
        assert!(bar.contains_rect(message.dismiss));
        assert_eq!(bar.right(), size.width);
    }
}

/// A view of `text` in `theme` switched to the settings page, laid out by
/// two frames at `size`.
fn settings_view(
    text: &str,
    theme: egui::Theme,
    size: Size,
) -> (egui::Context, WindowView<FakeSpawner>, FakeHost) {
    let ctx = themed(theme);
    let mut host = FakeHost::of(text);
    let mut view = view(&host);
    view.carry_out(Intent::SwitchPage, &mut host);
    for _ in 0..2 {
        frame_sized(&ctx, &mut view, &mut host, size, Vec::new());
    }
    (ctx, view, host)
}

/// The Stop all field as the last frame drew it: its text and look.
fn stop_all_field(view: &WindowView<FakeSpawner>) -> (String, HotkeyFieldLook) {
    let field = view.last_settings.as_ref().expect("settings drawn").field;
    widgets::records()
        .into_iter()
        .find_map(|record| match record.look {
            widgets::Look::Hotkey(look) if record.rect == field => Some((record.label, look)),
            _ => None,
        })
        .expect("the Stop all field was drawn")
}

/// The settings page: the muted "SETTINGS" caption, then one plain card
/// in a scroll area of its own, with "Minimize to tray" (the box, its
/// tooltip kept, its explanation as a muted line under the label), a
/// hairline across the card, and the Stop all row (the label, the muted
/// help line, the field at the right, centred on them).
#[test]
fn the_settings_page_is_one_card_with_two_rows() {
    for theme in THEMES {
        let (ctx, mut view, mut host) = settings_view(config::DEFAULT_CONFIG, theme, DEFAULT_SIZE);
        let shapes = painted_frame(&ctx, &mut view, &mut host, DEFAULT_SIZE);
        let themed = theme::theme_of(theme);
        let settings = view.last_settings.clone().expect("the settings were drawn");

        // The plain card, painted with the surface fill, the border and
        // radius 8, inside the scroll area's viewport.
        let card = widgets::records()
            .into_iter()
            .find(|record| record.look == widgets::Look::PlainCard)
            .expect("the settings card was drawn");
        assert_eq!(card.rect, settings.card);
        assert!(
            settings.viewport.contains_rect(settings.card),
            "{settings:?}"
        );
        let card_frame = shapes.iter().any(|(_, shape)| match shape {
            egui::Shape::Rect(shape) => {
                shape.rect == settings.card
                    && shape.fill == theme::color(themed, Token::Surface)
                    && shape.stroke == Stroke::new(HAIRLINE, theme::color(themed, Token::Border))
                    && shape.corner_radius == egui::CornerRadius::same(tokens::CARD_RADIUS)
            }
            _ => false,
        });
        assert!(card_frame, "{theme:?}: the card's frame");

        let texts = painted_texts(&shapes);
        let color_of = |wanted: &str| {
            texts
                .iter()
                .find(|(text, _, _)| text == wanted)
                .map(|(_, _, color)| *color)
                .unwrap_or_else(|| panic!("{wanted} was painted"))
        };
        let muted = theme::color(themed, Token::TextMuted);
        // The caption sits above the card.
        assert_eq!(color_of(&en(Text::Settings).to_uppercase()), muted);
        assert_eq!(color_of(en(Text::MinimizeTooltip)), muted);
        assert_eq!(color_of(en(Text::StopAllHelp)), muted);
        assert_eq!(
            color_of(en(Text::StopAllHotkey)),
            theme::color(themed, Token::Text)
        );

        // The box, with its explanation under the label.
        let minimize = painted(en(Text::MinimizeToTray));
        assert!(matches!(minimize.look, widgets::Look::Checkbox(_)));
        assert!(minimize.enabled);
        assert!(settings.card.contains_rect(minimize.rect));
        assert!(
            (settings.minimize_help.left()
                - (minimize.rect.left() + widgets::CHECKBOX_LABEL_INDENT))
                .abs()
                < 0.01,
            "{settings:?} {:?}",
            minimize.rect
        );
        assert!(settings.minimize_help.top() >= minimize.rect.bottom());

        // The hairline crosses the card between the two rows.
        assert!(settings.hairline.top() >= settings.minimize_help.bottom());
        assert!(settings.hairline.bottom() <= settings.stop_all_help.top());
        assert!(settings.card.contains_rect(settings.hairline));
        assert!(settings.card.width() - settings.hairline.width() <= 2.0 * HAIRLINE + 0.01);

        // The field at the card's right, inside its padding, centred on
        // the label and the help, which keep left of it.
        let field = settings.field;
        assert!(
            (settings.card.right() - widgets::CARD_PADDING - field.right()).abs()
                <= HAIRLINE + 0.01,
            "{field:?} in {:?}",
            settings.card
        );
        assert!(settings.stop_all_help.right() <= field.left());
        let text_top = settings.hairline.bottom() + widgets::CARD_PADDING;
        let text_centre = (text_top + settings.stop_all_help.bottom()) / 2.0;
        assert!((field.center().y - text_centre).abs() < 1.0, "{field:?}");
        assert!(settings.under.is_empty());
        let (text, look) = stop_all_field(&view);
        assert_eq!(text, hotkey_label("CmdOrCtrl+Shift+0", PLATFORM.style));
        assert_eq!(look, HotkeyFieldLook::Binding { faint: false });

        // The list page draws no settings.
        view.carry_out(Intent::SwitchPage, &mut host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert!(view.last_settings.is_none());
    }
}

/// The "Minimize to tray" box keeps its tooltip.
#[test]
fn the_minimize_box_keeps_its_tooltip() {
    let (ctx, mut view, mut host) =
        settings_view(config::DEFAULT_CONFIG, egui::Theme::Light, DEFAULT_SIZE);
    let minimize = painted(en(Text::MinimizeToTray));
    let hover = minimize.rect.center();
    // Hovered past the tooltip delay.
    let mut shapes = Vec::new();
    for (step, time) in [0.0, 0.1, 1.0, 1.5, 2.0, 2.5, 3.0].into_iter().enumerate() {
        let mut raw = input(Vec::new());
        raw.time = Some(time);
        if step == 1 {
            raw.events.push(Event::PointerMoved(hover));
        }
        let mut output = ctx.run_ui(raw, |ui| view.ui(ui, &mut host));
        shapes = flat_shapes(&std::mem::take(&mut output.shapes));
        output.drop_without_applying_deltas();
    }
    let texts = painted_texts(&shapes);
    assert_eq!(
        texts
            .iter()
            .filter(|(text, _, _)| text == en(Text::MinimizeTooltip))
            .count(),
        2,
        "the muted line and the tooltip"
    );
}

/// Clicking the box saves the flipped value.
#[test]
fn clicking_the_minimize_box_saves_it() {
    let (ctx, mut view, mut host) =
        settings_view(config::DEFAULT_CONFIG, egui::Theme::Dark, DEFAULT_SIZE);
    let minimize = painted(en(Text::MinimizeToTray));
    click_pos(&ctx, &mut view, &mut host, minimize.rect.center());
    assert_eq!(host.edits, vec![ConfigEdit::SetMinimizeToTray(false)]);
}

/// The Stop all field in its five states, and the precedence: armed and
/// requested beat a problem, a problem beats the binding; clicking the
/// field requests the capture.
#[test]
fn the_stop_all_field_shows_its_five_states() {
    const NONE: &str = "[[sound]]\nname = \"Free\"\npath = \"builtin:demo\"\n";
    const INVALID: &str = "stop_all_hotkey = \"Shift+Nope\"\n\
        [[sound]]\nname = \"Free\"\npath = \"builtin:demo\"\n";
    for theme in THEMES {
        let (_, view, _) = settings_view(config::DEFAULT_CONFIG, theme, DEFAULT_SIZE);
        assert_eq!(
            stop_all_field(&view).1,
            HotkeyFieldLook::Binding { faint: false }
        );

        let (_, view, _) = settings_view(NONE, theme, DEFAULT_SIZE);
        let (text, look) = stop_all_field(&view);
        assert_eq!(text, en(Text::HotkeyNone));
        assert_eq!(look, HotkeyFieldLook::Empty { faint: false });

        let (ctx, mut view, mut host) = settings_view(INVALID, theme, DEFAULT_SIZE);
        let (text, look) = stop_all_field(&view);
        assert_eq!(text, hotkey_label("Shift+Nope", PLATFORM.style));
        assert_eq!(look, HotkeyFieldLook::Problem);

        // A click on the field requests the capture: Requested beats the
        // problem, and so does Armed after the ack.
        let field = view.last_settings.as_ref().unwrap().field;
        click_pos(&ctx, &mut view, &mut host, field.center());
        assert_eq!(view.capture.target(), Some(CaptureTarget::StopAll));
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert_eq!(
            stop_all_field(&view),
            (
                en(Text::HotkeyWaiting).to_owned(),
                HotkeyFieldLook::Requested
            )
        );
        let id = *host.suspended.last().expect("the capture suspended");
        assert!(view.capture_ack(id));
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert_eq!(
            stop_all_field(&view),
            (en(Text::HotkeyPressAKey).to_owned(), HotkeyFieldLook::Armed)
        );
    }
}

/// A Stop all problem: the danger look, and the problem line under the
/// row with the danger dot, inside the card.
#[test]
fn a_stop_all_problem_shows_its_line_under_the_row() {
    const INVALID: &str = "stop_all_hotkey = \"Shift+Nope\"\n\
        [[sound]]\nname = \"Free\"\npath = \"builtin:demo\"\n";
    for theme in THEMES {
        let (_, view, _) = settings_view(INVALID, theme, DEFAULT_SIZE);
        assert_eq!(stop_all_field(&view).1, HotkeyFieldLook::Problem);
        let settings = view.last_settings.clone().unwrap();
        assert_eq!(settings.under.len(), 1, "{settings:?}");
        let (tone, text, rect) = &settings.under[0];
        assert_eq!(*tone, Token::Danger);
        assert!(text.starts_with("The hotkey is not valid"), "{text}");
        assert!(rect.top() >= settings.field.bottom());
        assert!(settings.card.contains_rect(*rect));
        let line = painted(text);
        assert_eq!(line.look, widgets::Look::DotLine(Token::Danger));
    }
}

/// A Stop all binding the OS refused looks like a binding, with the warn
/// note under the row.
#[test]
fn a_refused_stop_all_shows_the_warn_note() {
    for theme in THEMES {
        let (ctx, mut view, mut host) = settings_view(config::DEFAULT_CONFIG, theme, DEFAULT_SIZE);
        let hotkey = hotkeys::parse_hotkey("CmdOrCtrl+Shift+0").unwrap();
        host.refused.insert(hotkey.id());
        view.refresh(&mut host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert_eq!(
            stop_all_field(&view).1,
            HotkeyFieldLook::Binding { faint: false }
        );
        let settings = view.last_settings.clone().unwrap();
        assert_eq!(settings.under.len(), 1);
        let (tone, text, rect) = &settings.under[0];
        assert_eq!(
            (*tone, text.as_str()),
            (Token::Warn, en(Text::HotkeyRefused))
        );
        assert!(settings.card.contains_rect(*rect));
        assert_eq!(
            painted(en(Text::HotkeyRefused)).look,
            widgets::Look::DotLine(Token::Warn)
        );
    }
}

/// In a short window the settings scroll in their own area, which stays
/// inside the window.
#[test]
fn the_settings_scroll_in_a_short_window() {
    let short = Size {
        width: MIN_SIZE.width,
        height: 200.0,
    };
    for theme in THEMES {
        let (_, view, _) = settings_view(config::DEFAULT_CONFIG, theme, short);
        let settings = view.last_settings.clone().unwrap();
        assert!(settings.viewport.bottom() <= short.height, "{settings:?}");
        assert!(
            settings.content_height > settings.viewport.height(),
            "{settings:?}"
        );
    }
}

/// Which page an overloaded pass draws.
#[derive(Debug, Clone, Copy, PartialEq)]
enum PassPage {
    List,
    Settings,
}

/// A long configured binding: elided at its end in the hotkey column of
/// both languages.
const LONG_BINDING: &str = "Ctrl+Alt+Shift+Super+PageDown";

/// The volumes, and one row with [`LONG_BINDING`].
fn overloaded_config() -> String {
    format!(
        "{VOLUMES}\n[[sound]]\nname = \"Long\"\npath = \"builtin:demo\"\nhotkey = \"{LONG_BINDING}\"\n"
    )
}

/// A view of `size` in `lang` and `theme` on `page`, with everything at
/// once: the open report longer than its cap, the Wayland notice, the
/// missing-device block, the post-install note, a message of several
/// kilobytes and a row with a long binding.
fn overloaded_view(
    lang: Lang,
    theme: egui::Theme,
    page: PassPage,
    size: Size,
) -> (egui::Context, WindowView<FakeSpawner>, FakeHost) {
    let ctx = themed(theme);
    let mut host = FakeHost::of(&overloaded_config());
    host.presence = Presence::Absent;
    host.note = Some(PostInstallNote::default());
    let wayland = ViewPlatform {
        hotkeys_supported: false,
        lang,
        ..PLATFORM
    };
    let mut view = view_on(&host, wayland);
    frame_sized(&ctx, &mut view, &mut host, size, Vec::new());
    if page == PassPage::Settings {
        view.carry_out(Intent::SwitchPage, &mut host);
    }
    view.carry_out(Intent::ToggleReport, &mut host);
    frame_sized(&ctx, &mut view, &mut host, size, Vec::new());
    assert!(view.probe_finished(probe_result(0, 60), Instant::now()));
    view.message = Some("could not decode the file ".repeat(200));
    for _ in 0..3 {
        frame_sized(&ctx, &mut view, &mut host, size, Vec::new());
    }
    (ctx, view, host)
}

/// Scrolls the scroll area under `pos` down by `step` points per frame
/// for `frames` frames in a window of `size`, then lets it settle.
fn scroll_down_at(
    ctx: &egui::Context,
    view: &mut WindowView<FakeSpawner>,
    host: &mut FakeHost,
    size: Size,
    pos: egui::Pos2,
    step: f32,
    frames: usize,
) {
    for _ in 0..frames {
        let wheel = Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -step),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        };
        frame_sized(ctx, view, host, size, vec![Event::PointerMoved(pos), wheel]);
    }
    for _ in 0..3 {
        frame_sized(ctx, view, host, size, Vec::new());
    }
}

/// Which edges of an item a scroll showed inside its viewport, each in
/// some frame: that the item can be reached, not that it was ever wholly
/// visible (see [`wholly_inside`] for that).
#[derive(Debug, Default)]
struct EdgesSeen {
    top: bool,
    bottom: bool,
}

impl EdgesSeen {
    /// Notes the edges of `item` that lie in `viewport`.
    fn see(&mut self, item: egui::Rect, viewport: egui::Rect) {
        let range = viewport.y_range().expand(0.5);
        self.top |= range.contains(item.top());
        self.bottom |= range.contains(item.bottom());
    }

    fn both(&self) -> bool {
        self.top && self.bottom
    }
}

/// Whether `item` lies wholly inside `viewport` (to half a point) in one
/// frame.
fn wholly_inside(item: egui::Rect, viewport: egui::Rect) -> bool {
    viewport.expand(0.5).contains_rect(item)
}

/// An item taller than the viewport shows both its edges over two
/// frames, which only says it can be reached; it is never wholly inside.
#[test]
fn a_whole_item_must_fit_its_viewport_in_one_frame() {
    let viewport = egui::Rect::from_min_max(egui::pos2(0.0, 100.0), egui::pos2(200.0, 116.0));
    let at = |top: f32| egui::Rect::from_min_size(egui::pos2(10.0, top), Vec2::new(50.0, 22.0));
    let mut seen = EdgesSeen::default();
    for top in [110.0, 92.0] {
        seen.see(at(top), viewport);
        assert!(!wholly_inside(at(top), viewport), "{top}");
    }
    assert!(seen.both());
    let tall = egui::Rect::from_min_max(egui::pos2(0.0, 100.0), egui::pos2(200.0, 130.0));
    assert!(wholly_inside(at(104.0), tall));
    assert!(wholly_inside(at(100.4), tall));
    assert!(!wholly_inside(at(99.0), tall));
}

/// Scrolls the notices of a `size` window down, 1000 pt at most, until
/// `item` of the last frame lies wholly inside their viewport in one
/// frame; returns whether it did. Each step is at most 5 pt (under 8 pt,
/// so egui applies it unsmoothed) and never more than what brings the
/// item's bottom to the viewport's bottom, so an item that fits the
/// viewport cannot be scrolled past between two frames, and one taller
/// than it never counts as seen.
fn scroll_wholly_into_notices(
    ctx: &egui::Context,
    view: &mut WindowView<FakeSpawner>,
    host: &mut FakeHost,
    size: Size,
    item: impl Fn(&WindowView<FakeSpawner>) -> egui::Rect,
) -> bool {
    // An earlier scroll's large steps leave egui smoothing the rest of
    // their delta into whatever is hovered next; ending the gesture drops
    // it, and steps under 8 pt are applied at once, unsmoothed.
    let notices = view.last_notices_rect.expect("the notices");
    let end = Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: Vec2::ZERO,
        phase: egui::TouchPhase::End,
        source: egui::MouseWheelSource::Unknown,
        modifiers: egui::Modifiers::NONE,
    };
    frame_sized(
        ctx,
        view,
        host,
        size,
        vec![Event::PointerMoved(notices.center()), end],
    );
    let mut scrolled = 0.0;
    while scrolled < 1000.0 {
        let notices = view.last_notices_rect.expect("the notices");
        let rect = item(view);
        if wholly_inside(rect, notices) {
            return true;
        }
        let below = rect.bottom() - notices.bottom();
        if below <= 0.0 {
            return false;
        }
        let step = below.clamp(0.5, 5.0);
        scroll_down_at(ctx, view, host, size, notices.center(), step, 1);
        if item(view).top() == rect.top() {
            // The notices are at their end: the item cannot come closer.
            return false;
        }
        scrolled += step;
    }
    false
}

/// The fixed controls the last frame drew, checked: each one's text (and
/// its icon, dot or box) lies inside the control, and none is elided but
/// the long binding (which must be), the chip (whose tooltip then leads
/// with its full text) and the message bar's text. Nothing reaches past
/// the window's width. The long binding is labelled in the view's own
/// platform's hotkey style. Returns the hotkey fields' texts and whether
/// each was elided.
fn assert_fixed_controls(
    at: &str,
    view: &WindowView<FakeSpawner>,
    size: Size,
) -> Vec<(String, bool)> {
    let mut fields = Vec::new();
    for record in widgets::records() {
        let label = &record.label;
        assert!(
            record.rect.left() >= -0.5 && record.rect.right() <= size.width + 0.5,
            "{at}: {label:?} at {:?}",
            record.rect
        );
        if let Some(content) = record.content {
            assert!(
                record.rect.expand(0.5).contains_rect(content),
                "{at}: {label:?} lays out {content:?} in {:?}",
                record.rect
            );
        }
        match record.look {
            widgets::Look::Hotkey(_) => {
                fields.push((label.clone(), record.elided));
                if label == &hotkey_label(LONG_BINDING, view.platform.style) {
                    assert!(record.elided, "{at}: the long binding is elided");
                } else {
                    assert!(!record.elided, "{at}: {label:?} is elided");
                }
            }
            widgets::Look::Chip { elided, .. } => {
                assert_eq!(elided, record.elided, "{at}");
                assert_chip_paint(at, &record);
                if elided {
                    let tooltip = view.last_chip_tooltip.as_deref().unwrap_or_default();
                    assert!(
                        tooltip.starts_with(label.as_str()),
                        "{at}: the chip's tooltip {tooltip:?} for {label:?}"
                    );
                }
            }
            widgets::Look::Message { .. } => {}
            _ => assert!(!record.elided, "{at}: {label:?} is elided"),
        }
    }
    fields
}

/// The chip `record` painted, checked: its dot or ring and its chevron
/// lie whole inside the chip, and so does its painted text, which holds
/// at least one character of the status and, when cut, is a start of the
/// full text followed by the ellipsis.
fn assert_chip_paint(at: &str, record: &widgets::Record) {
    let label = &record.label;
    let chip = record.rect.expand(0.5);
    let paint = record.chip.as_ref().expect("the chip recorded its paint");
    assert!(
        chip.contains_rect(paint.dot),
        "{at}: {label:?}: the dot at {:?} in {:?}",
        paint.dot,
        record.rect
    );
    assert!(
        chip.contains_rect(paint.chevron),
        "{at}: {label:?}: the chevron at {:?} in {:?}",
        paint.chevron,
        record.rect
    );
    let Some((text, rect)) = &paint.text else {
        panic!(
            "{at}: {label:?}: the chip painted no text in {:?}",
            record.rect
        );
    };
    assert!(
        chip.contains_rect(*rect),
        "{at}: {label:?}: the text {text:?} at {rect:?} in {:?}",
        record.rect
    );
    let start = text.strip_suffix(ELLIPSIS).unwrap_or(text);
    assert!(
        !start.trim().is_empty(),
        "{at}: {label:?}: the chip painted {text:?}"
    );
    if record.elided {
        assert!(
            text.ends_with(ELLIPSIS) && label.starts_with(start),
            "{at}: {label:?}: the chip painted {text:?}"
        );
    } else {
        assert_eq!(text, label, "{at}");
    }
}

/// The chip's painted-content check refuses each wrong paint: a dot or a
/// chevron outside the chip, no text, the ellipsis alone, a cut text that
/// is not a start of the status, a text outside the chip and a whole text
/// that differs from the status; it accepts a right one.
#[test]
fn the_chip_paint_check_refuses_wrong_paints() {
    let rect = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), Vec2::new(120.0, 22.0));
    let inside = egui::Rect::from_min_size(egui::pos2(20.0, 16.0), Vec2::splat(9.0));
    let outside = inside.translate(Vec2::new(200.0, 0.0));
    let text_at = egui::Rect::from_min_size(egui::pos2(35.0, 13.0), Vec2::new(60.0, 16.0));
    let record = |elided: bool, text: Option<&str>, dot, chevron, text_rect| widgets::Record {
        label: "Mic not running".to_string(),
        id: egui::Id::unique("chip"),
        rect,
        enabled: true,
        look: widgets::Look::Chip {
            look: chip_look(IndicatorState::Problem, false),
            elided,
        },
        content: None,
        elided,
        chip: Some(widgets::ChipPaint {
            text: text.map(|text| (text.to_string(), text_rect)),
            dot,
            chevron,
        }),
    };
    let refused = |record: widgets::Record| {
        std::panic::catch_unwind(|| assert_chip_paint("wrong", &record)).is_err()
    };
    assert_chip_paint(
        "right",
        &record(false, Some("Mic not running"), inside, inside, text_at),
    );
    assert_chip_paint(
        "cut",
        &record(true, Some("Mic not…"), inside, inside, text_at),
    );
    for wrong in [
        record(false, Some("Mic not running"), outside, inside, text_at),
        record(false, Some("Mic not running"), inside, outside, text_at),
        record(true, None, inside, inside, text_at),
        record(true, Some("…"), inside, inside, text_at),
        record(true, Some("Mic off…"), inside, inside, text_at),
        record(true, Some("Mic not"), inside, inside, text_at),
        record(true, Some("Mic not…"), inside, inside, outside),
        record(false, Some("Mic not"), inside, inside, text_at),
    ] {
        assert!(refused(wrong.clone()), "{wrong:?} was accepted");
    }
}

/// Drives a capture of `target` through its two states and checks each
/// frame's fixed controls; the field shows "Waiting…", then "Press a
/// key…", never elided.
fn assert_capture_prompts(
    at: &str,
    ctx: &egui::Context,
    view: &mut WindowView<FakeSpawner>,
    host: &mut FakeHost,
    size: Size,
    target: CaptureTarget,
    lang: Lang,
) {
    view.carry_out(Intent::Capture(target), host);
    frame_sized(ctx, view, host, size, Vec::new());
    let waiting = Text::HotkeyWaiting.render(lang);
    let fields = assert_fixed_controls(at, view, size);
    assert!(
        fields.contains(&(waiting.clone(), false)),
        "{at}: {waiting:?} in {fields:?}"
    );
    let id = *host.suspended.last().expect("the capture suspended");
    assert!(view.capture_ack(id), "{at}");
    frame_sized(ctx, view, host, size, Vec::new());
    let press = Text::HotkeyPressAKey.render(lang);
    let fields = assert_fixed_controls(at, view, size);
    assert!(
        fields.contains(&(press.clone(), false)),
        "{at}: {press:?} in {fields:?}"
    );
}

/// The layout matrix for `lang` at `size`, in each theme, on the list
/// page and on the settings page, with the block, the note, a long
/// report, a long message and a long binding: the header, the volume
/// panel, the toolbar and the message bar lie wholly inside the window;
/// every scroll area's viewport does too; nothing reaches past the
/// window's width; every fixed control's text lies inside it and none is
/// elided; the list never scrolls horizontally; the sliders keep their
/// minimum width at the minimum size; the report, the notices, the list
/// and the settings each scroll to their last item; and both capture
/// prompts, on a row and on the Stop all field, show whole.
fn assert_layout_matrix(lang: Lang, size: Size) {
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(size.width, size.height));
    let inside = |rect: egui::Rect| window.expand(0.5).contains_rect(rect);
    for theme in THEMES {
        for page in [PassPage::List, PassPage::Settings] {
            let at = format!("{lang:?} {theme:?} {page:?} {}x{}", size.width, size.height);
            let (ctx, mut view, mut host) = overloaded_view(lang, theme, page, size);
            let shapes = painted_frame(&ctx, &mut view, &mut host, size);
            let fields = assert_fixed_controls(&at, &view, size);
            let rows = match lang {
                Lang::En => HeaderRows::One,
                Lang::Ru => HeaderRows::Two,
            };
            assert_eq!(view.last_header_rows, Some(rows), "{at}");
            if page == PassPage::List {
                let long = hotkey_label(LONG_BINDING, view.platform.style);
                assert!(fields.contains(&(long, true)), "{at}: {fields:?}");
                // The volume labels and the captions were recorded.
                let records = widgets::records();
                for control in CONTROLS {
                    let label = volume_texts(control).0.render(lang);
                    assert!(
                        records
                            .iter()
                            .any(|record| record.label == label
                                && record.look == widgets::Look::Label),
                        "{at}: {label}"
                    );
                }
                assert!(
                    records
                        .iter()
                        .any(|record| record.look == widgets::Look::Caption
                            && record.label == Text::ListCaption.render(lang)),
                    "{at}: the list caption"
                );
            }

            // The fixed parts.
            let header = view.last_header.expect("the header was drawn");
            assert!(inside(header), "{at}: header {header:?}");
            assert!(view.last_wayland.is_some(), "{at}");
            let bar = view.last_message_bar.expect("the message bar was drawn");
            assert!(inside(bar), "{at}: message bar {bar:?}");
            match page {
                PassPage::List => {
                    let volume = view.last_volume_rect.expect("the volumes were drawn");
                    assert!(inside(volume), "{at}: volumes {volume:?}");
                    assert!(volume.top() >= header.bottom() - 0.5, "{at}");
                    let (toolbar, _) = view.last_toolbar.clone().expect("the toolbar");
                    assert!(inside(toolbar), "{at}: toolbar {toolbar:?}");
                    assert!(toolbar.top() >= volume.bottom(), "{at}");
                    assert!(toolbar.bottom() <= bar.top(), "{at}");
                    assert_eq!(view.last_sliders.len(), 3, "{at}");
                    for record in &view.last_sliders {
                        assert!(volume.contains_rect(record.rect), "{at}: {record:?}");
                        assert!(
                            record.rect.width() >= MIN_SLIDER_WIDTH,
                            "{at}: {:?} is {} wide",
                            record.control,
                            record.rect.width()
                        );
                    }
                }
                PassPage::Settings => {
                    assert!(view.last_volume_rect.is_none(), "{at}");
                    assert!(view.last_toolbar.is_none(), "{at}");
                    assert!(view.last_sliders.is_empty(), "{at}");
                }
            }

            // Every scroll area's viewport, under the fixed parts.
            let report = view.last_report.clone().expect("the report was drawn");
            assert!(!report.checking, "{at}");
            assert!(report.content_height > report.cap, "{at}: {report:?}");
            let notices = view.last_notices_rect.expect("the notices were drawn");
            let page_rect = match page {
                PassPage::List => view.last_list_rect.expect("the list was drawn"),
                PassPage::Settings => view.last_settings.as_ref().expect("settings").viewport,
            };
            for (name, viewport) in [
                ("report", report.viewport),
                ("notices", notices),
                ("page", page_rect),
            ] {
                assert!(inside(viewport), "{at}: {name} at {viewport:?}");
                assert!(viewport.bottom() <= bar.top() + 0.5, "{at}: {name}");
            }
            // The notices and the page keep a viewport, however short.
            assert!(notices.height() > 0.0, "{at}: notices {notices:?}");
            assert!(page_rect.height() > 0.0, "{at}: page {page_rect:?}");
            assert!(header.contains_rect(report.viewport), "{at}");
            assert!(notices.top() >= header.bottom() - 0.5, "{at}");
            assert!(page_rect.top() >= notices.bottom() - 0.5, "{at}");

            // Nothing reaches past the window's width: no text either.
            for (clip, shape) in &shapes {
                if let egui::Shape::Text(text) = shape {
                    let rect = text.visual_bounding_rect().intersect(*clip);
                    if rect.is_positive() {
                        assert!(
                            rect.right() <= size.width + 0.5,
                            "{at}: {:?} at {rect:?}",
                            text.galley.text()
                        );
                    }
                    let unclipped = text.visual_bounding_rect();
                    assert!(
                        unclipped.right() <= size.width + 0.5,
                        "{at}: {:?} ends at {}",
                        text.galley.text(),
                        unclipped.right()
                    );
                }
            }

            // The list never scrolls horizontally: its columns fit its
            // width, and every row lies within the viewport's width.
            if page == PassPage::List {
                let columns = view.last_columns.expect("the columns");
                assert_eq!(columns.play, Widths::of(lang).play, "{at}");
                assert_eq!(columns.hotkey, Widths::of(lang).hotkey, "{at}");
                assert!(
                    columns.total() <= page_rect.width() + 0.5,
                    "{at}: {columns:?} in {page_rect:?}"
                );
                assert_eq!(view.last_rows.len(), view.model.rows().len(), "{at}");
                for row in &view.last_rows {
                    assert!(
                        row.line.left() >= page_rect.left() - 0.5
                            && row.line.right() <= page_rect.right() + 0.5,
                        "{at}: {row:?} in {page_rect:?}"
                    );
                }
            }

            // Every scrolled item is reachable: scrolled to its end, each
            // area shows its last item; an item taller than its viewport
            // shows its top and then its bottom edge.
            scroll_down_at(
                &ctx,
                &mut view,
                &mut host,
                size,
                report.viewport.center(),
                200.0,
                20,
            );
            let report = view.last_report.clone().expect("the report");
            let end = report.content_height - report.viewport.height();
            assert!(
                (report.offset - end).abs() < 1.0,
                "{at}: the report scrolled to {} of {end}",
                report.offset
            );

            // Reachable, not wholly visible: in this overloaded fixture at
            // the minimum size (the long report, the Wayland notice and
            // the message bar besides the block and the note) the notices'
            // viewport is shorter than a button, so each edge only has to
            // show at some point. The scroll steps by at most half the
            // viewport, so no edge passes between two steps; a 1000 pt
            // scroll in all. The tests that promise a whole button use
            // `scroll_wholly_into_notices`.
            let notices = view.last_notices_rect.expect("the notices");
            let step = (notices.height() / 2.0).min(5.0);
            let steps = (1000.0 / step).ceil() as usize;
            let mut button_seen = EdgesSeen::default();
            let mut dismiss_seen = EdgesSeen::default();
            for _ in 0..steps {
                let notices = view.last_notices_rect.expect("the notices");
                let (button, _) = view.last_install_button.expect("the button");
                let (_, dismiss) = view.last_note.clone().expect("the note");
                button_seen.see(button, notices);
                dismiss_seen.see(dismiss, notices);
                if button_seen.both() && dismiss_seen.both() {
                    break;
                }
                scroll_down_at(&ctx, &mut view, &mut host, size, notices.center(), step, 1);
            }
            assert!(
                button_seen.both(),
                "{at}: the install button can be reached"
            );
            assert!(
                dismiss_seen.both(),
                "{at}: the note's Dismiss can be reached"
            );

            match page {
                PassPage::List => {
                    let list = view.last_list_rect.expect("the list");
                    scroll_down_at(&ctx, &mut view, &mut host, size, list.center(), 200.0, 40);
                    let list = view.last_list_rect.expect("the list");
                    let last = view.last_rows.last().expect("rows").line;
                    assert!(
                        last.bottom() <= list.bottom() + HAIRLINE + 0.5
                            && last.bottom() >= list.top(),
                        "{at}: the last row at {last:?} in {list:?}"
                    );
                }
                PassPage::Settings => {
                    let viewport = view.last_settings.as_ref().expect("settings").viewport;
                    scroll_down_at(
                        &ctx,
                        &mut view,
                        &mut host,
                        size,
                        viewport.center(),
                        200.0,
                        40,
                    );
                    let settings = view.last_settings.clone().expect("settings");
                    assert!(
                        settings.card.bottom() <= settings.viewport.bottom() + 0.5,
                        "{at}: the card at {:?} in {:?}",
                        settings.card,
                        settings.viewport
                    );
                }
            }

            // Both capture prompts, on the long binding's row (the
            // narrowest field's text) and on the Stop all field.
            let target = match page {
                PassPage::List => CaptureTarget::Sound(row_id(&view, "Long")),
                PassPage::Settings => CaptureTarget::StopAll,
            };
            assert_capture_prompts(&at, &ctx, &mut view, &mut host, size, target, lang);
        }
    }
}

#[test]
fn the_layout_matrix_holds_in_english_at_the_minimum_size() {
    assert_layout_matrix(Lang::En, MIN_SIZE);
}

#[test]
fn the_layout_matrix_holds_in_english_at_the_default_size() {
    assert_layout_matrix(Lang::En, DEFAULT_SIZE);
}

#[test]
fn the_layout_matrix_holds_in_russian_at_the_minimum_size() {
    assert_layout_matrix(Lang::Ru, MIN_SIZE);
}

#[test]
fn the_layout_matrix_holds_in_russian_at_the_default_size() {
    assert_layout_matrix(Lang::Ru, DEFAULT_SIZE);
}

/// At the overloaded minimum size with a broken config and the macOS
/// driver block (the longest), the banner's Reload, the install button
/// and the note's Dismiss each come wholly into view as the notices
/// scroll.
#[test]
fn the_banner_and_the_driver_block_stay_reachable_at_the_minimum_size() {
    for theme in THEMES {
        let ctx = themed(theme);
        let mut host = FakeHost::of(VOLUMES);
        host.presence = Presence::Absent;
        host.note = Some(PostInstallNote::default());
        let platform = ViewPlatform {
            hotkeys_supported: false,
            ..DRIVER_PLATFORM
        };
        let mut view = view_on(&host, platform);
        frame_sized(&ctx, &mut view, &mut host, MIN_SIZE, Vec::new());
        host.next_reload = Some(Err(format!(
            "TOML parse error at line 3, column 7\n{}",
            "expected `=`, found a newline\n".repeat(6)
        )));
        view.carry_out(Intent::Reload, &mut host);
        view.message = Some("could not decode the file ".repeat(200));
        for _ in 0..3 {
            frame_sized(&ctx, &mut view, &mut host, MIN_SIZE, Vec::new());
        }
        assert!(view.last_banner.is_some(), "{theme:?}: the banner shows");
        assert_eq!(
            view.last_install_button_text,
            Some(en(Text::BlockInstallDriver).to_owned()),
            "{theme:?}"
        );

        let notices = view.last_notices_rect.expect("the notices");
        assert!(notices.height() > 0.0, "{theme:?}: {notices:?}");
        let reload =
            |view: &WindowView<FakeSpawner>| view.last_banner.as_ref().expect("the banner").reload;
        let button =
            |view: &WindowView<FakeSpawner>| view.last_install_button.expect("the button").0;
        let dismiss = |view: &WindowView<FakeSpawner>| view.last_note.clone().expect("the note").1;
        assert!(
            scroll_wholly_into_notices(&ctx, &mut view, &mut host, MIN_SIZE, reload),
            "{theme:?}: Reload came wholly into view"
        );
        assert!(
            scroll_wholly_into_notices(&ctx, &mut view, &mut host, MIN_SIZE, button),
            "{theme:?}: the install button came wholly into view"
        );
        assert!(
            scroll_wholly_into_notices(&ctx, &mut view, &mut host, MIN_SIZE, dismiss),
            "{theme:?}: Dismiss came wholly into view"
        );
    }
}

/// Scrolls the notices of a `size` window down until `item` of the last
/// frame lies wholly inside them in one frame (see
/// [`scroll_wholly_into_notices`]); returns whether it did.
fn scroll_notices_to(
    ctx: &egui::Context,
    view: &mut WindowView<FakeSpawner>,
    host: &mut FakeHost,
    size: Size,
    item: impl Fn(&WindowView<FakeSpawner>) -> egui::Rect,
) -> bool {
    let notices = view.last_notices_rect.expect("the notices");
    assert!(
        notices.height() > 0.0,
        "the notices keep a viewport: {notices:?}"
    );
    scroll_wholly_into_notices(ctx, view, host, size, item)
}

/// The editable window on the macOS driver platform, in each language,
/// theme and size: the long binding is labelled in that platform's own
/// hotkey style (not the Windows one) and elided, the driver block shows
/// its install button, the matrix's fixed-control checks pass (both
/// capture prompts on the long binding's row included) and the install
/// button scrolls wholly into view.
#[test]
fn the_driver_platform_window_keeps_its_layout() {
    let long = hotkey_label(LONG_BINDING, DRIVER_PLATFORM.style);
    assert_ne!(long, hotkey_label(LONG_BINDING, PLATFORM.style));
    for lang in Lang::ALL {
        for size in [MIN_SIZE, DEFAULT_SIZE] {
            for theme in THEMES {
                let at = format!("{lang:?} {theme:?} {}x{}", size.width, size.height);
                let ctx = themed(theme);
                let mut host = FakeHost::of(&overloaded_config());
                host.presence = Presence::Absent;
                let platform = ViewPlatform {
                    lang,
                    ..DRIVER_PLATFORM
                };
                let mut view = view_on(&host, platform);
                for _ in 0..3 {
                    frame_sized(&ctx, &mut view, &mut host, size, Vec::new());
                }
                assert!(matches!(host.state, ConfigState::Ok(_)), "{at}");
                let row = drawn_row(&view, row_id(&view, "Long"));
                assert!(
                    matches!(row.name_look, NameLook::Field { .. }),
                    "{at}: the row's name is editable"
                );

                let fields = assert_fixed_controls(&at, &view, size);
                assert!(fields.contains(&(long.clone(), true)), "{at}: {fields:?}");
                assert_eq!(
                    view.last_install_button_text,
                    Some(Text::BlockInstallDriver.render(lang)),
                    "{at}"
                );
                let (_, enabled) = view.last_install_button.expect("the button");
                assert!(enabled, "{at}: the install button takes a click");

                let button = |view: &WindowView<FakeSpawner>| {
                    view.last_install_button.expect("the button").0
                };
                assert!(
                    scroll_notices_to(&ctx, &mut view, &mut host, size, button),
                    "{at}: the install button came into view"
                );

                let target = CaptureTarget::Sound(row_id(&view, "Long"));
                assert_capture_prompts(&at, &ctx, &mut view, &mut host, size, target, lang);
            }
        }
    }
}

/// A broken config at a deliberately long path, in each language, theme
/// and size: the banner's path is elided in the middle (its start and its
/// file name kept) with the full path as its tooltip, the view's own, its
/// rect does not overlap Reload's, the fixed controls pass the matrix's
/// checks and Reload scrolls wholly into view.
#[test]
fn a_broken_config_with_a_long_path_keeps_its_layout() {
    let long = format!(
        "/Users/someone/{}config.toml",
        "a-long-folder-name/".repeat(10)
    );
    for lang in Lang::ALL {
        for size in [MIN_SIZE, DEFAULT_SIZE] {
            for theme in THEMES {
                let at = format!("{lang:?} {theme:?} {}x{}", size.width, size.height);
                let ctx = themed(theme);
                let mut host = FakeHost::of(config::DEFAULT_CONFIG);
                host.state = broken_state("TOML parse error at line 14", PathBuf::from(&long));
                let mut view = view_on(&host, ViewPlatform { lang, ..PLATFORM });
                for _ in 0..3 {
                    frame_sized(&ctx, &mut view, &mut host, size, Vec::new());
                }
                assert_fixed_controls(&at, &view, size);

                let banner = view.last_banner.clone().expect("the banner was drawn");
                let (start, end) = banner
                    .path
                    .split_once(ELLIPSIS)
                    .unwrap_or_else(|| panic!("{at}: {:?} is not elided", banner.path));
                assert!(
                    !start.is_empty() && long.starts_with(start),
                    "{at}: {:?}",
                    banner.path
                );
                assert!(
                    end.ends_with("config.toml") && long.ends_with(end),
                    "{at}: {:?}",
                    banner.path
                );
                assert_eq!(banner.path_tooltip.as_deref(), Some(long.as_str()), "{at}");
                assert!(
                    !banner.path_rect.intersect(banner.reload).is_positive(),
                    "{at}: the path at {:?}, Reload at {:?}",
                    banner.path_rect,
                    banner.reload
                );
                // The path scrolled into view shows the view's tooltip.
                let path = |view: &WindowView<FakeSpawner>| {
                    view.last_banner.as_ref().expect("banner").path_rect
                };
                assert!(
                    scroll_notices_to(&ctx, &mut view, &mut host, size, path),
                    "{at}: the path came into view"
                );
                let banner = view.last_banner.clone().expect("the banner");
                let hover = egui::pos2(banner.path_rect.left() + 8.0, banner.path_rect.center().y);
                let shapes = hovered_shapes(&ctx, &mut view, &mut host, size, hover);
                assert_one_view_tooltip(&shapes, theme, banner.path_rect, &long);

                let reload = |view: &WindowView<FakeSpawner>| {
                    view.last_banner.as_ref().expect("banner").reload
                };
                assert!(
                    scroll_notices_to(&ctx, &mut view, &mut host, size, reload),
                    "{at}: Reload came into view"
                );
            }
        }
    }
}

/// Tab moves the keyboard focus through a row in its drawing order: Play,
/// the name field, the hotkey field, then remove.
#[test]
fn tab_moves_through_a_row_play_name_hotkey_remove() {
    let (ctx, mut view, mut host) = list_view(WITH_MINE, egui::Theme::Light);
    let mine = row_id(&view, "Mine");
    let row = drawn_row(&view, mine);
    let id_at = |rect: egui::Rect| {
        widgets::records()
            .into_iter()
            .find(|record| rect.contains(record.rect.center()))
            .map(|record| record.id)
    };
    let play = id_at(row.play).expect("Play was drawn");
    let hotkey = id_at(row.hotkey).expect("the hotkey field was drawn");
    let remove = id_at(row.remove.expect("Mine is removable")).expect("remove was drawn");
    let name = egui::Id::unique(("sound-name", mine));

    ctx.memory_mut(|memory| memory.request_focus(play));
    frame(&ctx, &mut view, &mut host, Vec::new());
    assert_eq!(ctx.memory(|memory| memory.focused()), Some(play));
    for expected in [name, hotkey, remove] {
        frame(
            &ctx,
            &mut view,
            &mut host,
            vec![key(egui::Key::Tab, egui::Modifiers::NONE)],
        );
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert_eq!(ctx.memory(|memory| memory.focused()), Some(expected));
    }
}

/// Hovers `pos` in a `size` window past the tooltip delay (the stepped
/// time of `the_minimize_box_keeps_its_tooltip`, counted from the
/// context's time, which never goes back) and returns what the last frame
/// painted.
fn hovered_shapes(
    ctx: &egui::Context,
    view: &mut WindowView<FakeSpawner>,
    host: &mut FakeHost,
    size: Size,
    pos: egui::Pos2,
) -> Vec<(egui::Rect, egui::Shape)> {
    let start = ctx.input(|input| input.time);
    let mut shapes = Vec::new();
    for (step, time) in [0.0, 0.1, 1.0, 1.5, 2.0, 2.5, 3.0].into_iter().enumerate() {
        let mut raw = input_sized(size, Vec::new());
        raw.time = Some(start + time);
        if step == 1 {
            raw.events.push(Event::PointerMoved(pos));
        }
        let mut output = ctx.run_ui(raw, |ui| view.ui(ui, host));
        shapes = flat_shapes(&std::mem::take(&mut output.shapes));
        output.drop_without_applying_deltas();
    }
    shapes
}

/// Checks that exactly one text outside `label` (the hovered label's
/// rect: its own galley carries the full text even when elided) is `full`,
/// and that it is painted in the view's tooltip look, the `bg` token at
/// `SMALL_SIZE`, not in egui's own tooltip look.
fn assert_one_view_tooltip(
    shapes: &[(egui::Rect, egui::Shape)],
    theme: egui::Theme,
    label: egui::Rect,
    full: &str,
) {
    let outside: Vec<_> = shapes
        .iter()
        .filter(|(_, shape)| !label.intersects(shape.visual_bounding_rect()))
        .cloned()
        .collect();
    let tips: Vec<_> = painted_texts(&outside)
        .into_iter()
        .filter(|(text, _, _)| text == full)
        .collect();
    assert_eq!(
        tips.len(),
        1,
        "{theme:?}: one tooltip of {full:?}: {tips:?}"
    );
    let (_, font, color) = &tips[0];
    assert_eq!(
        *color,
        theme::color(theme::theme_of(theme), Token::Bg),
        "{theme:?}"
    );
    assert_eq!(font.size, tokens::SMALL_SIZE, "{theme:?}");
}

/// A window tall enough to show every row of the list under the banner.
const TALL: Size = Size {
    width: DEFAULT_SIZE.width,
    height: 1400.0,
};

/// Hovers the label row of a broken config named `name` in `theme` and
/// checks that it shows `name` once, in the view's tooltip look.
fn assert_name_tooltip(name: &str, theme: egui::Theme) {
    let text = format!(
        "[[sound]]\nname = {}\npath = \"builtin:demo\"\n",
        toml_edit::value(name)
    );
    let ctx = themed(theme);
    let mut host = FakeHost::of(&text);
    host.state = broken_state("TOML parse error", PathBuf::from("/cfg/config.toml"));
    let mut view = view(&host);
    for _ in 0..2 {
        frame_sized(&ctx, &mut view, &mut host, TALL, Vec::new());
    }
    // The entry that is not a built-in's canonical row comes last.
    let row = view.last_rows.last().expect("rows were drawn").clone();
    assert_eq!(row.name_look, NameLook::Label, "a broken config's row");
    let hover = egui::pos2(row.name.left() + 8.0, row.name.center().y);
    let shapes = hovered_shapes(&ctx, &mut view, &mut host, TALL, hover);
    assert_one_view_tooltip(&shapes, theme, row.name, name);
}

/// A row name the view shortens shows the full name once, in the view's
/// tooltip look, never in egui's own.
#[test]
fn a_name_the_view_shortens_shows_the_view_tooltip() {
    let long = format!("A very long sound name {}", "that goes on ".repeat(12));
    for theme in THEMES {
        assert_name_tooltip(&long, theme);
    }
}

/// A row name only egui cuts (a line break) shows the full name once, in
/// the view's tooltip look.
#[test]
fn a_name_only_egui_cuts_shows_the_view_tooltip() {
    let name = "Line one\nLine two";
    for theme in THEMES {
        assert_name_tooltip(name, theme);
    }
}

/// Hovers the banner's path of a broken config at `path` in `theme`,
/// checks that it shows `path` once, in the view's tooltip look, and
/// returns the banner as drawn.
fn assert_path_tooltip(path: &str, theme: egui::Theme) -> BannerRecord {
    let ctx = themed(theme);
    let mut host = FakeHost::of(config::DEFAULT_CONFIG);
    host.state = broken_state("TOML parse error at line 14", PathBuf::from(path));
    let mut view = view(&host);
    for _ in 0..2 {
        frame(&ctx, &mut view, &mut host, Vec::new());
    }
    let banner = view.last_banner.clone().expect("the banner was drawn");
    let hover = egui::pos2(banner.path_rect.left() + 8.0, banner.path_rect.center().y);
    let shapes = hovered_shapes(&ctx, &mut view, &mut host, DEFAULT_SIZE, hover);
    assert_one_view_tooltip(&shapes, theme, banner.path_rect, path);
    banner
}

/// A path the view shortens shows the full path once, in the view's
/// tooltip look.
#[test]
fn a_path_the_view_shortens_shows_the_view_tooltip() {
    let long = format!("/Users/someone/{}/config.toml", "deep/".repeat(40));
    for theme in THEMES {
        let banner = assert_path_tooltip(&long, theme);
        assert_ne!(banner.path, long, "{theme:?}: the view shortened it");
        assert_eq!(banner.path_tooltip.as_deref(), Some(long.as_str()));
    }
}

/// A path that fits shows no tooltip at all.
#[test]
fn a_path_that_fits_shows_no_tooltip() {
    let path = "/cfg/config.toml";
    for theme in THEMES {
        let ctx = themed(theme);
        let mut host = FakeHost::of(config::DEFAULT_CONFIG);
        host.state = broken_state("TOML parse error at line 14", PathBuf::from(path));
        let mut view = view(&host);
        for _ in 0..2 {
            frame(&ctx, &mut view, &mut host, Vec::new());
        }
        let banner = view.last_banner.clone().expect("the banner was drawn");
        assert_eq!(banner.path, path, "{theme:?}");
        assert_eq!(banner.path_tooltip, None, "{theme:?}");
        let hover = egui::pos2(banner.path_rect.left() + 8.0, banner.path_rect.center().y);
        let shapes = hovered_shapes(&ctx, &mut view, &mut host, DEFAULT_SIZE, hover);
        let bg = theme::color(theme::theme_of(theme), Token::Bg);
        let tips: Vec<_> = painted_texts(&shapes)
            .into_iter()
            .filter(|(_, font, color)| *color == bg && font.size == tokens::SMALL_SIZE)
            .collect();
        assert!(tips.is_empty(), "{theme:?}: {tips:?}");
    }
}

/// A path with a line break, which only egui cuts, shows the full path
/// once, in the view's tooltip look.
#[test]
fn a_path_only_egui_cuts_shows_the_view_tooltip() {
    let path = "/tmp/line\nbreak/config.toml";
    for theme in THEMES {
        let banner = assert_path_tooltip(path, theme);
        assert_eq!(banner.path, path, "{theme:?}: the view kept it whole");
        assert_eq!(banner.path_tooltip.as_deref(), Some(path));
    }
}

/// The chip and the refused mic box speak the view's language: in Russian
/// the chip's text, its tooltip and the box's refusal are Russian.
#[test]
fn the_chip_and_the_refusal_follow_the_views_language() {
    for (lang, chip, hint, refusal) in [
        (
            Lang::En,
            "Mic off",
            "Shows the full virtual mic report",
            "No virtual mic device: install it first",
        ),
        (
            Lang::Ru,
            "Микрофон выкл.",
            "Показывает полный отчёт о виртуальном микрофоне",
            "Нет виртуального микрофона: сначала установите его",
        ),
    ] {
        let theme = egui::Theme::Light;
        let ctx = themed(theme);
        let mut host = FakeHost::of(config::DEFAULT_CONFIG);
        host.presence = Presence::Absent;
        let mut view = view_on(&host, ViewPlatform { lang, ..PLATFORM });
        frame(&ctx, &mut view, &mut host, Vec::new());
        let record = widgets::records()
            .into_iter()
            .find(|record| matches!(record.look, widgets::Look::Chip { .. }))
            .expect("the chip was recorded");
        assert_eq!(record.label, chip, "{lang:?}");
        assert_eq!(view.last_chip_tooltip.as_deref(), Some(hint), "{lang:?}");
        let (rect, enabled) = view.last_mic_box.expect("the box was drawn");
        assert!(!enabled, "{lang:?}");
        let shapes = hovered_shapes(&ctx, &mut view, &mut host, DEFAULT_SIZE, rect.center());
        assert_one_view_tooltip(&shapes, theme, rect, refusal);
    }
}

/// A row whose path does not resolve: the disabled Play button's tooltip
/// is the reason in the view's language, the config value kept as written.
#[test]
fn an_unplayable_rows_tooltip_follows_the_views_language() {
    const GONE: &str = "[[sound]]\nname = \"Gone\"\npath = \"builtin:nope\"\n";
    let available = config::available_builtins();
    for (lang, expected) in [
        (
            Lang::En,
            format!("unknown built-in sound \"builtin:nope\"; available: {available}"),
        ),
        (
            Lang::Ru,
            format!("неизвестный встроенный звук \"builtin:nope\"; доступны: {available}"),
        ),
    ] {
        let theme = egui::Theme::Light;
        let ctx = themed(theme);
        let mut host = FakeHost::of(GONE);
        let mut view = view_on(&host, ViewPlatform { lang, ..PLATFORM });
        frame_sized(&ctx, &mut view, &mut host, TALL, Vec::new());
        let gone = view
            .model
            .rows()
            .into_iter()
            .find(|row| row.name == "Gone")
            .expect("the row is listed")
            .id;
        let play = drawn_row(&view, gone).play;
        let shapes = hovered_shapes(&ctx, &mut view, &mut host, TALL, play.center());
        assert_one_view_tooltip(&shapes, theme, play, &expected);
    }
}

/// A problem line under a row is in the view's language; the parser's
/// detail stays as it is.
#[test]
fn a_rows_problem_line_follows_the_views_language() {
    const CLASH: &str = "stop_all_hotkey = \"F5\"\n\
        [[sound]]\nname = \"Mine\"\npath = \"builtin:demo\"\nhotkey = \"F5\"\n";
    for (lang, expected) in [
        (Lang::En, "The hotkey is also used by \"Stop all\"."),
        (
            Lang::Ru,
            "Эта горячая клавиша уже занята: «Остановить все».",
        ),
    ] {
        let ctx = themed(egui::Theme::Light);
        let mut host = FakeHost::of(CLASH);
        let mut view = view_on(&host, ViewPlatform { lang, ..PLATFORM });
        frame_sized(&ctx, &mut view, &mut host, TALL, Vec::new());
        let mine = view
            .model
            .rows()
            .into_iter()
            .find(|row| row.name == "Mine")
            .expect("the row is listed")
            .id;
        let under: Vec<String> = drawn_row(&view, mine)
            .under
            .into_iter()
            .map(|(_, text, _)| text)
            .collect();
        assert_eq!(under, [expected], "{lang:?}");
    }
}

/// An audition that fails, and a picked path that is not UTF-8, show
/// their message in the view's language; the child's own message is
/// shown as it is.
#[test]
fn audition_and_picker_messages_follow_the_views_language() {
    for (lang, no_output, child) in [
        (
            Lang::En,
            "the sound did not play (exit status: 1)",
            "Error: no device",
        ),
        (
            Lang::Ru,
            "звук не воспроизвёлся (exit status: 1)",
            "Error: no device",
        ),
    ] {
        let mut host = FakeHost::of(config::DEFAULT_CONFIG);
        let mut view = view_on(&host, ViewPlatform { lang, ..PLATFORM });
        let rimshot = view.model.rows()[0].id;
        for (stderr, expected) in [("", no_output), ("Error: no device\n", child)] {
            view.carry_out(Intent::Audition(rimshot), &mut host);
            let id = host_last_spawn(&view);
            view.audition_exited(
                id,
                ExitReport {
                    success: false,
                    status: Ok("exit status: 1".to_owned()),
                    stderr: stderr.to_owned(),
                },
            );
            assert_eq!(view.message.as_deref(), Some(expected), "{lang:?}");
            assert_eq!(view.auditions.playing(), None);
        }
    }

    #[cfg(unix)]
    for (lang, expected) in [
        (Lang::En, "/tmp/\u{fffd}.wav is not a UTF-8 path"),
        (Lang::Ru, "путь /tmp/\u{fffd}.wav не в кодировке UTF-8"),
    ] {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let mut host = FakeHost::of(config::DEFAULT_CONFIG);
        let mut view = view_on(&host, ViewPlatform { lang, ..PLATFORM });
        view.carry_out(Intent::AddSound, &mut host);
        let path = PathBuf::from(OsStr::from_bytes(b"/tmp/\xff.wav"));
        view.picked(
            PickerResult {
                tag: 0,
                path: Some(path),
            },
            &mut host,
        );
        assert!(host.edits.is_empty());
        assert_eq!(view.message.as_deref(), Some(expected), "{lang:?}");
    }
}

/// The id of the audition the view's spawner started last.
fn host_last_spawn(view: &WindowView<FakeSpawner>) -> u64 {
    view.auditions
        .spawner()
        .spawned
        .last()
        .expect("an audition was spawned")
        .0
}

/// The string literals of `source` outside comments and outside the
/// arguments of `tracing` macros (the logs stay English), as written
/// between their quotes (escapes kept). Handles raw strings, character
/// literals and lifetimes.
fn ui_string_literals(source: &str) -> Vec<String> {
    let chars: Vec<char> = source.chars().collect();
    let text_at = |at: usize, needle: &str| {
        needle
            .chars()
            .enumerate()
            .all(|(offset, c)| chars.get(at + offset) == Some(&c))
    };
    let mut found = Vec::new();
    let mut log_pending = false;
    let mut log_depth = 0usize;
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        let after_ident = at > 0 && (chars[at - 1].is_alphanumeric() || chars[at - 1] == '_');
        if text_at(at, "//") {
            while at < chars.len() && chars[at] != '\n' {
                at += 1;
            }
        } else if text_at(at, "/*") {
            at += 2;
            while at < chars.len() && !text_at(at, "*/") {
                at += 1;
            }
            at += 2;
        } else if !after_ident && text_at(at, "tracing::") {
            log_pending = true;
            at += "tracing::".len();
        } else if c == '(' {
            if log_pending {
                log_pending = false;
                log_depth = 1;
            } else if log_depth > 0 {
                log_depth += 1;
            }
            at += 1;
        } else if c == ')' {
            log_depth = log_depth.saturating_sub(1);
            at += 1;
        } else if c == 'r' && !after_ident && matches!(chars.get(at + 1), Some('"' | '#')) {
            let mut quote = at + 1;
            while chars.get(quote) == Some(&'#') {
                quote += 1;
            }
            let hashes = quote - at - 1;
            if chars.get(quote) != Some(&'"') {
                at += 1;
                continue;
            }
            let close: String = std::iter::once('"')
                .chain(std::iter::repeat_n('#', hashes))
                .collect();
            let mut end = quote + 1;
            while end < chars.len() && !text_at(end, &close) {
                end += 1;
            }
            if log_depth == 0 {
                found.push(chars[quote + 1..end].iter().collect());
            }
            at = end + close.chars().count();
        } else if c == '"' {
            let mut end = at + 1;
            while end < chars.len() && chars[end] != '"' {
                end += if chars[end] == '\\' { 2 } else { 1 };
            }
            if log_depth == 0 {
                found.push(chars[at + 1..end].iter().collect());
            }
            at = end + 1;
        } else if c == '\'' {
            if chars.get(at + 1) == Some(&'\\') {
                at += 2;
                while at < chars.len() && chars[at] != '\'' {
                    at += 1;
                }
                at += 1;
            } else if chars.get(at + 2) == Some(&'\'') {
                at += 3;
            } else {
                // A lifetime.
                at += 1;
            }
        } else {
            at += 1;
        }
    }
    found
}

/// The literals of `source` that hold a letter: text a user could read.
fn worded_literals(source: &str) -> Vec<String> {
    ui_string_literals(source)
        .into_iter()
        .filter(|literal| literal.chars().any(char::is_alphabetic))
        .collect()
}

/// The source of `path` (under `src/`) without its test module.
fn shipped_code(path: &str) -> String {
    let full = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(path);
    let text = std::fs::read_to_string(&full).unwrap();
    match text.find("#[cfg(test)]\nmod tests") {
        Some(at) => text[..at].to_owned(),
        None => text,
    }
}

/// The files whose texts all come from the catalogue.
const CATALOGUED_FILES: &[&str] = &[
    "window/view/mod.rs",
    "window/view/widgets.rs",
    "window/view/theme.rs",
    "window/model.rs",
    "window/device_block.rs",
    "window/report.rs",
    "window/audition.rs",
    "tray.rs",
    "mic_report.rs",
    "actions.rs",
    "presence.rs",
    "controller.rs",
];

/// The worded literals those files may keep, per file: egui ids and style
/// names, thread names, menu ids, the picker's file extensions, a URL, the
/// `play` CLI arguments, the markers read from a child's stderr, `anyhow`
/// contexts that only reach the log and a debug comparison. None of them is
/// shown as a sentence in the window or the tray.
const WORDED_LITERALS_ALLOWED: &[(&str, &str)] = &[
    // egui ids.
    ("window/view/mod.rs", "header"),
    ("window/view/mod.rs", "volume"),
    ("window/view/mod.rs", "message"),
    ("window/view/mod.rs", "notices"),
    ("window/view/mod.rs", "report"),
    ("window/view/mod.rs", "play"),
    ("window/view/mod.rs", "sound-name"),
    ("window/view/mod.rs", "name"),
    ("window/view/mod.rs", "hotkey"),
    ("window/view/mod.rs", "remove"),
    ("window/view/mod.rs", "settings"),
    ("window/view/mod.rs", "stop-all-text"),
    ("window/view/mod.rs", "stop-all-field"),
    // The picker's thread.
    ("window/view/mod.rs", "file-picker"),
    // egui style names.
    ("window/view/theme.rs", "block"),
    ("window/view/theme.rs", "caption"),
    // The file extensions the picker offers.
    ("window/model.rs", "wav"),
    ("window/model.rs", "flac"),
    ("window/model.rs", "ogg"),
    ("window/model.rs", "mp3"),
    ("window/device_block.rs", "https://www.vb-cable.com"),
    // The audition's `play` command line and waiter thread.
    ("window/audition.rs", "play"),
    ("window/audition.rs", "--output-only"),
    ("window/audition.rs", "--master-gain"),
    ("window/audition.rs", "--gain"),
    ("window/audition.rs", "audition-waiter"),
    // What the audition looks for in the child's stderr: its `Error:` line
    // and the panic's backtrace hint, which it skips.
    ("window/audition.rs", "Error:"),
    ("window/audition.rs", "note: run with `RUST_BACKTRACE"),
    // The probe and presence threads.
    ("mic_report.rs", "mic-report-probe"),
    ("presence.rs", "presence"),
    // The tray's menu ids.
    ("actions.rs", "stop-all"),
    ("actions.rs", "toggle-mic"),
    ("actions.rs", "reload"),
    ("actions.rs", "open-config"),
    ("actions.rs", "quit"),
    ("actions.rs", "open"),
    ("actions.rs", "sound-{id}"),
    // `anyhow` contexts that only reach the log.
    ("actions.rs", "failed to start the mic path"),
    ("actions.rs", "built-in default config is invalid"),
    // `same_config`'s debug-text comparison.
    ("controller.rs", "{a:?}"),
    ("controller.rs", "{b:?}"),
];

#[test]
fn the_literal_scan_finds_ui_texts_and_skips_the_rest() {
    let source = r##"
        // "a comment"
        /* "a block comment" */
        const A: &str = "Play";
        let b = r#"raw "text""#;
        let c = '"';
        let d = '\'';
        fn e<'a>(x: &'a str) -> &'a str { x }
        tracing::warn!("{err:#}; keeping {}", format!("nested {x}"));
        let f = format!("{} ok", "Stop");
        let g = "with \"escaped\" quotes";
        let h = "7 %";
    "##;
    assert_eq!(
        worded_literals(source),
        [
            "Play",
            "raw \"text\"",
            "{} ok",
            "Stop",
            "with \\\"escaped\\\" quotes",
        ]
    );
    assert_eq!(
        ui_string_literals(source).last().map(String::as_str),
        Some("7 %")
    );
}

/// The window's and the tray's texts all come from the catalogue: no
/// worded string literal is left in their non-test code but the short
/// allowlist, and every allowlisted literal is still there.
#[test]
fn no_ui_text_is_written_outside_the_catalogue() {
    let mut found = Vec::new();
    let mut used = HashSet::new();
    for file in CATALOGUED_FILES {
        for literal in worded_literals(&shipped_code(file)) {
            let entry = (*file, literal.as_str());
            if WORDED_LITERALS_ALLOWED.contains(&entry) {
                used.insert(entry.1.to_owned() + "@" + file);
            } else {
                found.push(format!("{file}: {literal:?}"));
            }
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
    for (file, literal) in WORDED_LITERALS_ALLOWED {
        assert!(
            used.contains(&(literal.to_string() + "@" + file)),
            "{file} no longer holds {literal:?}"
        );
    }
}

/// The words one language shows, written out independently of the
/// catalogue.
struct Words {
    lang: Lang,
    title: &'static str,
    mic_box: &'static str,
    settings: &'static str,
    wayland: &'static str,
    checking: &'static str,
    volumes: [&'static str; 3],
    mic_caption: &'static str,
    off: &'static str,
    list_caption: &'static str,
    add_sound: &'static str,
    play: &'static str,
    stop: &'static str,
    none: &'static str,
    waiting: &'static str,
    press: &'static str,
    remove: &'static str,
    settings_caption: &'static str,
    minimize: &'static str,
    minimize_help: &'static str,
    stop_all: &'static str,
    stop_all_help: &'static str,
    broken: &'static str,
    reload: &'static str,
    dismiss: &'static str,
    banner: &'static str,
    block: &'static str,
    note: &'static str,
}

const ENGLISH: Words = Words {
    lang: Lang::En,
    title: "Sound-Babound",
    mic_box: "Mic to call",
    settings: "Settings",
    wayland: "Global hotkeys are not available in this Wayland session. \
              Play sounds from the tray menu or with the Play buttons.",
    checking: "Checking…",
    volumes: ["Sounds", "Sounds in call", "My mic in call"],
    mic_caption: "MIC TO CALL",
    off: "off",
    list_caption: "SOUNDS",
    add_sound: "Add sound…",
    play: "Play",
    stop: "Stop",
    none: "None",
    waiting: "Waiting…",
    press: "Press a key…",
    remove: "Remove",
    settings_caption: "SETTINGS",
    minimize: "Minimize to tray",
    minimize_help: "On: closing the window keeps the app running in the tray. \
                    Off: closing the window quits.",
    stop_all: "Stop all hotkey",
    stop_all_help: "Stops every sound that is playing. \
                    Click the field, then press the hotkey; Escape clears it.",
    broken: "The config file could not be loaded. Nothing can be changed until it loads.",
    reload: "Reload",
    dismiss: "Dismiss",
    banner: "Config error",
    block: "Virtual audio cable",
    note: "Installed",
};

const RUSSIAN: Words = Words {
    lang: Lang::Ru,
    title: "Sound-Babound",
    mic_box: "Микрофон в звонок",
    settings: "Настройки",
    wayland: "Глобальные горячие клавиши недоступны в этом сеансе Wayland. \
              Запускайте звуки из меню в трее или кнопками воспроизведения.",
    checking: "Проверка…",
    volumes: ["Звуки", "Звуки в звонке", "Мой микрофон в звонке"],
    mic_caption: "МИКРОФОН В ЗВОНОК",
    off: "выкл.",
    list_caption: "ЗВУКИ",
    add_sound: "Добавить звук…",
    play: "Играть",
    stop: "Стоп",
    none: "Нет",
    waiting: "Ожидание…",
    press: "Нажмите клавишу…",
    remove: "Удалить",
    settings_caption: "НАСТРОЙКИ",
    minimize: "Сворачивать в трей",
    minimize_help: "Вкл.: после закрытия окна приложение продолжает работать в трее. \
                    Выкл.: закрытие окна завершает приложение.",
    stop_all: "Горячая клавиша «Остановить все»",
    stop_all_help: "Останавливает все звучащие звуки. \
                    Щёлкните поле, затем нажмите горячую клавишу; Escape её очищает.",
    broken: "Не удалось загрузить файл конфигурации. Пока он не загрузится, \
             ничего изменить нельзя.",
    reload: "Перечитать",
    dismiss: "Закрыть",
    banner: "Ошибка конфигурации",
    block: "Виртуальный аудиокабель",
    note: "Установлено",
};

/// The texts the last frame painted.
fn texts_of(shapes: &[(egui::Rect, egui::Shape)]) -> Vec<String> {
    painted_texts(shapes)
        .into_iter()
        .map(|(text, _, _)| text)
        .collect()
}

/// Whether the last frame recorded a widget labelled `label` with a look
/// `look` accepts.
fn recorded(label: &str, look: impl Fn(&widgets::Look) -> bool) -> bool {
    widgets::records()
        .iter()
        .any(|record| record.label == label && look(&record.look))
}

fn is_button(look: &widgets::Look) -> bool {
    matches!(look, widgets::Look::Button(_))
}

/// The label of the hotkey field the last frame drew in `look`.
fn hotkey_in(look: HotkeyFieldLook) -> Option<String> {
    widgets::records()
        .into_iter()
        .find_map(|record| match record.look {
            widgets::Look::Hotkey(drawn) if drawn == look => Some(record.label),
            _ => None,
        })
}

/// The header, the volume panel, the toolbar, a row's Play and Stop, its
/// hotkey field's states, the remove cross's name, the report's first
/// line, the settings page with the Stop all field's states, the banner,
/// the message bar's dismiss, the block and the note, with the notice
/// cards' accessibility names: each in the view's language.
#[test]
fn the_window_speaks_the_views_language() {
    for words in [ENGLISH, RUSSIAN] {
        let lang = words.lang;
        let platform = ViewPlatform {
            lang,
            hotkeys_supported: false,
            ..PLATFORM
        };
        let ctx = themed(egui::Theme::Light);
        let mut host = FakeHost::of(WITH_MINE);
        let mut view = view_on(&host, platform);
        let mine = view
            .model
            .rows()
            .into_iter()
            .find(|row| row.removable)
            .expect("Mine's row")
            .id;

        // The list page: the header, the volume panel, the toolbar, the
        // rows.
        frame(&ctx, &mut view, &mut host, Vec::new());
        let texts = texts_of(&painted_frame(&ctx, &mut view, &mut host, DEFAULT_SIZE));
        let has = |text: &str| texts.iter().any(|painted| painted == text);
        assert!(has(words.title), "{lang:?}: {texts:?}");
        assert!(has(words.wayland), "{lang:?}: {texts:?}");
        for label in words.volumes {
            assert!(has(label), "{lang:?}: {label}: {texts:?}");
        }
        let caption = format!("{} {}", words.mic_caption, words.off);
        assert!(
            texts
                .iter()
                .any(|text| text.starts_with(words.mic_caption) && text.ends_with(words.off)),
            "{lang:?}: {caption}: {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|text| text.starts_with(words.list_caption)),
            "{lang:?}: {texts:?}"
        );
        assert!(recorded(words.mic_box, |look| matches!(
            look,
            widgets::Look::Checkbox(_)
        )));
        assert!(recorded(words.settings, is_button), "{lang:?}");
        assert!(recorded(words.add_sound, is_button), "{lang:?}");
        assert!(recorded(words.play, is_button), "{lang:?}");
        assert!(recorded(words.remove, is_button), "{lang:?}");
        assert_eq!(
            hotkey_in(HotkeyFieldLook::Empty { faint: false }).as_deref(),
            Some(words.none),
            "{lang:?}"
        );

        // A row's audition and its hotkey capture.
        view.carry_out(Intent::Audition(mine), &mut host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert!(recorded(words.stop, is_button), "{lang:?}");
        view.carry_out(Intent::Capture(CaptureTarget::Sound(mine)), &mut host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert_eq!(
            hotkey_in(HotkeyFieldLook::Requested).as_deref(),
            Some(words.waiting),
            "{lang:?}"
        );
        let id = *host.suspended.last().expect("the capture suspended");
        assert!(view.capture_ack(id));
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert_eq!(
            hotkey_in(HotkeyFieldLook::Armed).as_deref(),
            Some(words.press),
            "{lang:?}"
        );
        view.carry_out(Intent::Capture(CaptureTarget::Sound(mine)), &mut host);

        // The report before its first result.
        view.carry_out(Intent::ToggleReport, &mut host);
        // (A new scroll area's first frame only measures.)
        frame(&ctx, &mut view, &mut host, Vec::new());
        let texts = texts_of(&painted_frame(&ctx, &mut view, &mut host, DEFAULT_SIZE));
        assert!(
            texts.iter().any(|text| text == words.checking),
            "{lang:?}: {texts:?}"
        );
        view.carry_out(Intent::ToggleReport, &mut host);

        // The settings page, with the Stop all field's states.
        view.carry_out(Intent::SwitchPage, &mut host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        let texts = texts_of(&painted_frame(&ctx, &mut view, &mut host, DEFAULT_SIZE));
        for text in [
            words.settings_caption,
            words.minimize_help,
            words.stop_all,
            words.stop_all_help,
        ] {
            assert!(
                texts.iter().any(|t| t == text),
                "{lang:?}: {text}: {texts:?}"
            );
        }
        assert!(recorded(words.minimize, |look| matches!(
            look,
            widgets::Look::Checkbox(_)
        )));
        view.carry_out(Intent::Capture(CaptureTarget::StopAll), &mut host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert_eq!(
            hotkey_in(HotkeyFieldLook::Requested).as_deref(),
            Some(words.waiting),
            "{lang:?}"
        );
        let id = *host.suspended.last().expect("the capture suspended");
        assert!(view.capture_ack(id));
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert_eq!(
            hotkey_in(HotkeyFieldLook::Armed).as_deref(),
            Some(words.press),
            "{lang:?}"
        );
        view.carry_out(Intent::Capture(CaptureTarget::StopAll), &mut host);
        view.carry_out(Intent::SwitchPage, &mut host);

        // The block and the note, by their accessibility names.
        host.presence = Presence::Absent;
        host.note = Some(PostInstallNote::default());
        frame(&ctx, &mut view, &mut host, Vec::new());
        assert_eq!(card(words.block).0, CardTone::Accent, "{lang:?}");
        assert_eq!(card(words.note).0, CardTone::Success, "{lang:?}");
        assert!(recorded(words.dismiss, is_button), "{lang:?}");
        host.presence = Presence::Present;
        host.note = None;

        // A failed reload: the banner, its Reload, and the message bar's
        // dismiss cross.
        host.next_reload = Some(Err("bad toml".to_owned()));
        view.carry_out(Intent::Reload, &mut host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        let texts = texts_of(&painted_frame(&ctx, &mut view, &mut host, DEFAULT_SIZE));
        assert!(texts.iter().any(|text| text == words.broken), "{lang:?}");
        assert_eq!(card(words.banner).0, CardTone::Danger, "{lang:?}");
        assert!(recorded(words.reload, is_button), "{lang:?}");
        assert!(view.message.is_some(), "{lang:?}");
        assert!(
            widgets::records().iter().any(|record| record.label == words.dismiss
                && matches!(record.look, widgets::Look::Button(look) if look == ButtonLook::of(ButtonKind::Bare, ControlState::idle()))),
            "{lang:?}: the message bar's cross"
        );
    }
}

/// The picker's title and filter name in each language.
#[test]
fn the_picker_speaks_the_views_language() {
    assert_eq!(
        picker_texts(Lang::En),
        ("Add sound".to_owned(), "Audio".to_owned())
    );
    assert_eq!(
        picker_texts(Lang::Ru),
        ("Добавить звук".to_owned(), "Аудио".to_owned())
    );
}
