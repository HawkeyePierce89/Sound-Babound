//! The main window's egui view.
//!
//! Only this module (the `view/` directory) and the painter know egui;
//! its tests live in `view/tests.rs`. The view draws the
//! [`WindowModel`] and turns clicks and keys into calls on the pure parts:
//! edits come from the model as `ConfigEdit`s and go to the shell through
//! [`WindowHost::edit`]; the hotkey field drives [`HotkeyCapture`]; the
//! Play buttons drive [`Auditions`]; the indicator chip opens the
//! [`ReportPanel`].
//!
//! Every change is written through at once: there is no Save or Cancel.
//! After each edit (successful or not) the model is read again from the
//! shell's committed state, so the window always shows what is on disk.
//!
//! The file picker runs asynchronously: the shell creates the
//! [`audio_file_dialog`]'s future on the loop thread with the window as
//! parent and hands it to [`spawn_blocking_on`]; the result comes back as a
//! [`PickerResult`] tagged with the window generation it was asked for, and
//! a result for an older window is dropped.

use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::Instant;

use babound_engine::MicStatus;
use egui::{
    Align, CentralPanel, Color32, Event, FontSelection, Frame, Label, Layout, Margin, Panel, Rect,
    Response, RichText, ScrollArea, Sense, Shape, Stroke, TextEdit, TextStyle, TextWrapMode, Ui,
    UiBuilder, Vec2, WidgetText,
};

use crate::config_edit::{ConfigEdit, EditFailure};
use crate::controller::Invalidated;
use crate::hotkey_capture::HotkeyCapture;
use crate::hotkey_capture::{CaptureEffect, CaptureEnd, CaptureId, CaptureState, CaptureTarget};
use crate::install;
use crate::install::flow::InstallView;
use crate::lang::Lang;
use crate::mic_report::ProbeResult;
use crate::platform::{self, DeviceSetup, HotkeyKeys, HotkeyStyle};
use crate::presence::{MicToggle, Presence};
use crate::sound_list::SoundId;
use crate::text::Text;
use crate::tray::{Indicator, mic_indicator};
use crate::window::audition::{AuditionSpawner, AuditionVolume, Auditions, ExitReport};
use crate::window::device_block::{
    self, BlockView, Line, LineKind, Offer, PostInstallNote, VB_CABLE_URL,
};
use crate::window::keys::{self, KeyCapture, Mods};
use crate::window::layout::{
    COLUMN_GAP, CONTROL_HEIGHT, Columns, HAIRLINE, HeaderRows, ITEM_GAP, MARGIN,
    MESSAGE_BAR_PADDING, PANEL_PADDING, REMOVE_WIDTH, ROW_PITCH, SCROLL_GUTTER, VOLUME_ROW_GAP,
    VolumeColumns, Widths, columns, elide_end, elide_middle, header_rows, message_bar_height,
    notices_cap, report_cap, volume_columns,
};
use crate::window::model::{
    AUDIO_EXTENSIONS, Problem, RowView, SLIDER_MAX, Snapshot, VolumeControl, WindowModel,
    percent_text,
};
use crate::window::report::{ReportPanel, ReportText};
use crate::window::style::{
    ButtonKind, CardTone, FieldCapture, HotkeyFieldLook, NameLook, SliderLook, UnderRow, chip_look,
    chip_tooltip, hotkey_field_look, name_field_look, problem_dot, row_background,
    status_line_look,
};
use crate::window::tokens::{self, Token};
use theme::Tips as _;
use widgets::Icon;

/// The padding of the banner's error inset, on each side.
const INSET_PADDING: f32 = 8.0;

/// The gap between a settings row's label and its muted line.
const LABEL_GAP: f32 = 4.0;

/// The report inset's padding, on each side.
const REPORT_PADDING: f32 = 8.0;

/// The name field's horizontal padding, in points.
const NAME_PADDING: i8 = 6;

/// What the view needs from the shell: the committed state and the calls
/// that change it.
pub trait WindowHost {
    /// The controller's committed state.
    fn snapshot(&self) -> Snapshot<'_>;
    /// Saves and applies an edit (`Controller::edit`, plus whatever the
    /// shell refreshes after it, such as the tray menu).
    fn edit(&mut self, edit: ConfigEdit) -> Result<(), EditFailure>;
    /// Re-reads the config file (`Controller::reload`).
    fn reload(&mut self) -> Result<Invalidated, EditFailure>;
    /// Suspends the hotkeys (`Controller::suspend`), then posts the
    /// capture's ack through the loop, which comes back as
    /// [`WindowView::capture_ack`].
    fn suspend_hotkeys(&mut self, id: CaptureId);
    /// Registers the latest committed bindings again (`Controller::resume`).
    fn resume_hotkeys(&mut self);
    /// The live mic status (`tray::tray_mic_status`).
    fn mic_status(&self) -> MicStatus;
    /// Whether the virtual device is there; turning the mic on is refused
    /// while it is absent.
    fn presence(&self) -> Presence;
    /// Opens the file picker with the window as parent; its result comes
    /// back as [`WindowView::picked`] with `tag`.
    fn open_picker(&mut self, tag: u64);
    /// Queues the report probe `id` on the probe worker; its result comes
    /// back as [`WindowView::probe_finished`].
    fn request_probe(&mut self, id: u64);
    /// Opens `url` in the browser (the missing-device block's links).
    fn open_url(&mut self, url: &str);
    /// Where the VB-CABLE install from the window stands.
    fn install_state(&self) -> InstallView;
    /// The install button: starts an attempt (refused while one runs).
    fn start_install(&mut self);
    /// The post-install note, while it shows.
    fn note(&self) -> Option<PostInstallNote>;
    /// Dismisses the post-install note for good.
    fn dismiss_note(&mut self);
}

/// What the view takes from the platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewPlatform {
    /// How hotkeys are spelled.
    pub style: HotkeyStyle,
    /// Which of egui's two key names the hotkey field records.
    pub keys: HotkeyKeys,
    /// Whether global hotkeys work (false on Wayland: a notice says so).
    pub hotkeys_supported: bool,
    /// The report's advice for a virtual device that is not found.
    pub missing_hint: Text,
    /// How the user gets the virtual device (the missing-device block).
    pub setup: DeviceSetup,
    /// What the missing-device block offers on a platform that installs
    /// its device (VB-CABLE or the driver).
    pub offer: Offer,
    /// The UI language, chosen at startup.
    pub lang: Lang,
}

impl ViewPlatform {
    /// The running platform's. `driver_payload` says whether the bundled
    /// driver matched its manifest at startup (macOS); `lang` is the
    /// language the shell chose at startup.
    pub fn current(driver_payload: bool, lang: Lang) -> ViewPlatform {
        let setup = platform::virtual_device_setup();
        ViewPlatform {
            lang,
            style: platform::hotkey_style(),
            keys: platform::hotkey_keys(),
            hotkeys_supported: platform::global_hotkeys_supported(),
            missing_hint: platform::virtual_device_missing_hint(),
            offer: platform_offer(
                &setup,
                Installable {
                    pack_embedded: install::embedded_pack().is_some(),
                    one_click_supported: platform::one_click_install_supported(),
                    driver_payload,
                    driver_backend: platform::driver_backend(lang).is_some(),
                },
            ),
            setup,
        }
    }
}

/// What the platform can install from the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Installable {
    /// The build embeds the VB-CABLE pack.
    pub pack_embedded: bool,
    /// The machine can run the pack's setup.
    pub one_click_supported: bool,
    /// The bundled driver matched its manifest at startup.
    pub driver_payload: bool,
    /// The platform has a driver install backend.
    pub driver_backend: bool,
}

/// The missing-device block's offer for `setup`: the driver's button needs
/// a matching payload and a backend, VB-CABLE's an embedded pack and a
/// machine that runs its setup. Pure.
pub fn platform_offer(setup: &DeviceSetup, can: Installable) -> Offer {
    match setup {
        DeviceSetup::Driver { .. } => device_block::offer(can.driver_payload, can.driver_backend),
        DeviceSetup::VbCable | DeviceSetup::Hint(_) => {
            device_block::offer(can.pack_embedded, can.one_click_supported)
        }
    }
}

/// A file picker's result, tagged with the window generation it was asked
/// for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerResult {
    pub tag: u64,
    /// `None` when the picker was cancelled.
    pub path: Option<PathBuf>,
}

/// The two views of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    /// The sound list.
    List,
    /// The settings: minimize to tray and the Stop all hotkey.
    Settings,
}

/// Something the user did while a frame was drawn, carried out once it is.
#[derive(Debug, Clone, PartialEq)]
enum Intent {
    Edit(ConfigEdit),
    SetName(SoundId, String),
    CommitName(SoundId),
    /// The row's remove button. The edit is made when the intent is
    /// carried out, after the earlier intents of the frame (a name the
    /// click committed), so it targets the entry as they left it.
    Remove(SoundId),
    Capture(CaptureTarget),
    Audition(SoundId),
    AddSound,
    Reload,
    ToggleReport,
    SwitchPage,
    /// A volume slider moved (its position while dragged).
    VolumeDraft(VolumeControl, f32),
    /// A volume slider was released or changed by the keyboard.
    VolumeCommit(VolumeControl, f32),
    DismissMessage,
    /// A link of the missing-device block.
    OpenUrl(&'static str),
    /// The missing-device block's install button.
    StartInstall,
    /// The post-install note's Dismiss button.
    DismissNote,
}

/// The main window's view state; see the module docs.
pub struct WindowView<S> {
    model: WindowModel,
    capture: HotkeyCapture,
    auditions: Auditions<S>,
    report: ReportPanel,
    platform: ViewPlatform,
    page: Page,
    /// The last failed edit, audition or pick.
    message: Option<String>,
    /// The volume slider being dragged, with its position.
    volume_draft: Option<(VolumeControl, f32)>,
    /// The window generation: async results tagged with an older one land
    /// on no window and are dropped. Bumped by
    /// [`forget_async_tags`](WindowView::forget_async_tags).
    generation: u64,
    /// Whether a picker of this generation is open.
    picker_open: bool,
    /// The list's columns in the last frame.
    last_columns: Option<Columns>,
    /// The volume panel's height in the last frame that drew it, for the
    /// report's height cap (the report is drawn above it).
    volume_height: Option<f32>,
    /// The chip's tooltip in the last frame.
    #[cfg(test)]
    last_chip_tooltip: Option<String>,
    /// The Wayland notice where the last frame drew it.
    #[cfg(test)]
    last_wayland: Option<egui::Rect>,
    /// The report panel the last frame drew.
    #[cfg(test)]
    last_report: Option<ReportRecord>,
    /// The "Mic to call" box in the last frame: where it was and whether it
    /// was enabled, so tests can click it.
    #[cfg(test)]
    last_mic_box: Option<(egui::Rect, bool)>,
    /// Where the last frame drew the indicator chip.
    #[cfg(test)]
    last_chip: Option<egui::Rect>,
    /// Where the last frame put the chip: on the first header row or on
    /// a second one.
    #[cfg(test)]
    last_header_rows: Option<HeaderRows>,
    /// The room the last frame's first header row left the chip.
    #[cfg(test)]
    last_chip_room: Option<f32>,
    /// The missing-device block the last frame drew.
    #[cfg(test)]
    last_block: Option<BlockView>,
    /// Where the last frame drew the block's links, with their urls, and
    /// its install button, with whether it was enabled.
    #[cfg(test)]
    last_block_links: Vec<(&'static str, egui::Rect)>,
    #[cfg(test)]
    last_install_button: Option<(egui::Rect, bool)>,
    /// The install button's text the last frame drew.
    #[cfg(test)]
    last_install_button_text: Option<String>,
    /// The install's lines the last frame drew in the block.
    #[cfg(test)]
    last_install_lines: Vec<String>,
    /// The post-install note's lines the last frame drew, with its Dismiss
    /// button.
    #[cfg(test)]
    last_note: Option<(Vec<String>, egui::Rect)>,
    /// The header panel, the missing-device block and the post-install
    /// note where the last frame drew them.
    #[cfg(test)]
    last_header: Option<egui::Rect>,
    #[cfg(test)]
    last_block_rect: Option<egui::Rect>,
    #[cfg(test)]
    last_note_rect: Option<egui::Rect>,
    /// The scroll area of the banner, the block and the note in the last
    /// frame (its viewport), when any of them showed.
    #[cfg(test)]
    last_notices_rect: Option<egui::Rect>,
    /// The list's scroll area (its viewport) in the last frame.
    #[cfg(test)]
    last_list_rect: Option<egui::Rect>,
    /// The volume panel where the last frame drew it (the list page only).
    #[cfg(test)]
    last_volume_rect: Option<egui::Rect>,
    /// The volume sliders the last frame drew, in order.
    #[cfg(test)]
    last_sliders: Vec<SliderRecord>,
    /// The volume readouts the last frame drew, in order, with their
    /// cells.
    #[cfg(test)]
    last_readouts: Vec<(VolumeControl, String, egui::Rect)>,
    /// The list's vertical scroll offset in the last frame.
    #[cfg(test)]
    last_list_offset: f32,
    /// The list's toolbar in the last frame, with the count it showed.
    #[cfg(test)]
    last_toolbar: Option<(egui::Rect, String)>,
    /// The list's rows the last frame drew, in order.
    #[cfg(test)]
    last_rows: Vec<RowRecord>,
    /// The broken-config banner the last frame drew.
    #[cfg(test)]
    last_banner: Option<BannerRecord>,
    /// The message bar the last frame drew: the panel and its content.
    #[cfg(test)]
    last_message_bar: Option<egui::Rect>,
    #[cfg(test)]
    last_message: Option<MessageRecord>,
    /// The settings page the last frame drew.
    #[cfg(test)]
    last_settings: Option<SettingsRecord>,
}

/// What the Stop all row drew: the field, the help line and the lines
/// under the row (their tone, text and rect).
type StopAllDrawn = (Rect, Rect, Vec<(Token, String, Rect)>);

/// The settings page as a frame drew it, for the tests.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
struct SettingsRecord {
    /// The scroll area's viewport and its content's height.
    viewport: egui::Rect,
    content_height: f32,
    card: egui::Rect,
    /// The muted explanation under "Minimize to tray".
    minimize_help: egui::Rect,
    /// The hairline between the two rows.
    hairline: egui::Rect,
    /// The muted help under "Stop all hotkey", and the field.
    stop_all_help: egui::Rect,
    field: egui::Rect,
    /// The lines under the Stop all row: their tone, text and rect.
    under: Vec<(Token, String, egui::Rect)>,
}

/// The broken-config banner as a frame drew it, for the tests.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
struct BannerRecord {
    card: egui::Rect,
    /// The error as the inset shows it.
    error: String,
    /// The error's danger-soft inset.
    inset: egui::Rect,
    /// The path as shown, its tooltip (the full path when the view or
    /// egui cut it), its label's rect and the room it was elided to.
    path: String,
    path_tooltip: Option<String>,
    path_rect: egui::Rect,
    path_room: f32,
    reload: egui::Rect,
}

/// The message bar's content as a frame drew it, for the tests.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
struct MessageRecord {
    /// The tooltip: the full text when it was elided.
    tooltip: Option<String>,
    /// The dismiss cross.
    dismiss: egui::Rect,
}

/// A list row as a frame drew it, for the tests.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
struct RowRecord {
    id: SoundId,
    /// The row's line (its pitch without the hairline).
    line: egui::Rect,
    /// The background painted behind the row, if any.
    background: Option<Token>,
    /// The cells.
    play: egui::Rect,
    name: egui::Rect,
    name_look: NameLook,
    hotkey: egui::Rect,
    remove: Option<egui::Rect>,
    /// The lines under the row: their tone, text and rect.
    under: Vec<(Token, String, egui::Rect)>,
}

/// The report panel as a frame drew it, for the tests.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
struct ReportRecord {
    /// The inset's frame.
    inset: egui::Rect,
    /// The scroll area's viewport and its content's height.
    viewport: egui::Rect,
    content_height: f32,
    /// The height cap the frame computed.
    cap: f32,
    /// The scroll offset.
    offset: f32,
    /// Whether it showed "Checking…" rather than a report.
    checking: bool,
    /// What the report's text took inside the scroll area.
    content: egui::Rect,
}

/// A volume slider as a frame drew it, for the tests.
#[cfg(test)]
#[derive(Debug, Clone, Copy)]
struct SliderRecord {
    control: VolumeControl,
    rect: egui::Rect,
    enabled: bool,
    id: egui::Id,
    look: SliderLook,
}

impl<S: AuditionSpawner> WindowView<S> {
    /// The view of `host`'s committed state. Only reads.
    pub fn new(host: &impl WindowHost, auditions: Auditions<S>, platform: ViewPlatform) -> Self {
        WindowView {
            model: WindowModel::new(host.snapshot(), platform.style),
            capture: HotkeyCapture::new(),
            auditions,
            report: ReportPanel::new(platform.missing_hint.clone(), platform.lang),
            platform,
            page: Page::List,
            message: None,
            volume_draft: None,
            generation: 0,
            picker_open: false,
            last_columns: None,
            volume_height: None,
            #[cfg(test)]
            last_chip_tooltip: None,
            #[cfg(test)]
            last_wayland: None,
            #[cfg(test)]
            last_report: None,
            #[cfg(test)]
            last_mic_box: None,
            #[cfg(test)]
            last_chip: None,
            #[cfg(test)]
            last_header_rows: None,
            #[cfg(test)]
            last_chip_room: None,
            #[cfg(test)]
            last_block: None,
            #[cfg(test)]
            last_block_links: Vec::new(),
            #[cfg(test)]
            last_install_button: None,
            #[cfg(test)]
            last_install_button_text: None,
            #[cfg(test)]
            last_install_lines: Vec::new(),
            #[cfg(test)]
            last_note: None,
            #[cfg(test)]
            last_header: None,
            #[cfg(test)]
            last_block_rect: None,
            #[cfg(test)]
            last_note_rect: None,
            #[cfg(test)]
            last_notices_rect: None,
            #[cfg(test)]
            last_list_rect: None,
            #[cfg(test)]
            last_volume_rect: None,
            #[cfg(test)]
            last_sliders: Vec::new(),
            #[cfg(test)]
            last_readouts: Vec::new(),
            #[cfg(test)]
            last_list_offset: 0.0,
            #[cfg(test)]
            last_toolbar: None,
            #[cfg(test)]
            last_rows: Vec::new(),
            #[cfg(test)]
            last_banner: None,
            #[cfg(test)]
            last_message_bar: None,
            #[cfg(test)]
            last_message: None,
            #[cfg(test)]
            last_settings: None,
        }
    }

    /// Reads the committed state again (after an edit made elsewhere, such
    /// as the tray's mic toggle). Stops an audition and ends a capture
    /// aimed at a row that is gone.
    pub fn refresh(&mut self, host: &mut impl WindowHost) {
        let removed = self.model.refresh(host.snapshot());
        for id in removed {
            self.auditions.sound_removed(id);
            if self
                .capture
                .target_removed(CaptureTarget::Sound(id))
                .is_some()
            {
                host.resume_hotkeys();
            }
        }
        if !self.model.editable() {
            self.finish_capture(CaptureEnd::Reload, host);
        }
    }

    /// The config was reloaded (from the tray or the banner), `ok` if it
    /// loaded: every draft is dropped, and after a successful reload every
    /// sound id is stale, so the audition stops and a capture ends.
    pub fn config_reloaded(&mut self, host: &mut impl WindowHost, ok: bool) {
        self.model.reload(host.snapshot());
        self.report.invalidate();
        self.volume_draft = None;
        if ok {
            self.auditions.invalidate();
            self.finish_capture(CaptureEnd::Reload, host);
        } else if !self.model.editable() {
            self.finish_capture(CaptureEnd::Reload, host);
        }
    }

    /// The capture's ack came back through the loop: arms the field if it
    /// is the pending request.
    pub fn capture_ack(&mut self, id: CaptureId) -> bool {
        self.capture.ack(id)
    }

    /// An audition's child exited; a failure's message is shown.
    pub fn audition_exited(&mut self, id: u64, report: ExitReport) {
        if let Some(failure) = self.auditions.exited(id, report) {
            self.message = Some(failure.render(self.platform.lang));
        }
    }

    /// Stop all (from the tray or its hotkey) stops the audition too.
    pub fn stop_all(&mut self) {
        self.auditions.stop_all();
    }

    /// A file picker came back. A result for an older window is dropped;
    /// a picked file is added as a new entry.
    pub fn picked(&mut self, result: PickerResult, host: &mut impl WindowHost) {
        if result.tag != self.generation {
            tracing::debug!(tag = result.tag, "stale file picker result dropped");
            return;
        }
        self.picker_open = false;
        let Some(path) = result.path else {
            return;
        };
        match self.model.add_file(&path) {
            Ok(Some(edit)) => self.apply(edit, host),
            Ok(None) => {}
            Err(err) => self.message = Some(err.text().render(self.platform.lang)),
        }
    }

    /// A report probe came back.
    pub fn probe_finished(&mut self, result: ProbeResult, now: Instant) -> bool {
        self.report.finished(result, now)
    }

    /// Requests a report probe if one is due. The shell calls it when the
    /// loop wakes for [`next_due`](WindowView::next_due); every frame does
    /// too.
    pub fn tick(&mut self, host: &mut impl WindowHost, now: Instant) {
        if let Some(id) = self.report.poll(now) {
            host.request_probe(id);
        }
    }

    /// When the view next needs the loop to wake (a report probe).
    pub fn next_due(&self, now: Instant) -> Option<Instant> {
        self.report.next_due(now)
    }

    /// Hiding, step 1: stops the audition and reaps its child.
    pub fn stop_audition(&mut self) {
        self.auditions.stop();
    }

    /// Ends the capture, if any, for `reason`; returns whether the hotkeys
    /// must be resumed.
    pub fn end_capture(&mut self, reason: CaptureEnd) -> bool {
        self.capture.end(reason).is_some()
    }

    /// Hiding: drops every draft (names, hotkeys and the volume).
    pub fn drop_drafts(&mut self) {
        self.model.drop_drafts();
        self.volume_draft = None;
    }

    /// Hiding: forgets the window's async work. A picker or probe result
    /// asked for before now is dropped, and the report panel collapses.
    /// The view returns to the sound list and its message is cleared, so
    /// the next window starts fresh.
    pub fn forget_async_tags(&mut self) {
        self.generation += 1;
        self.picker_open = false;
        self.report.close();
        self.page = Page::List;
        self.message = None;
    }

    /// The shutdown: cancels the capture without a resume and refuses later
    /// requests.
    pub fn shutdown_capture(&mut self) {
        self.capture.shutdown();
    }

    /// Draws one frame into `ui` (the root of the pass).
    pub fn ui(&mut self, ui: &mut Ui, host: &mut impl WindowHost) {
        self.tick(host, Instant::now());
        if !ui.input(|input| input.focused) {
            self.finish_capture(CaptureEnd::FocusLost, host);
        }
        self.capture_keys(ui.ctx(), host);

        #[cfg(test)]
        widgets::clear_records();
        let mut intents = Vec::new();
        let status = host.mic_status();
        let presence = host.presence();
        let toggle = self.model.mic_toggle(presence);
        let install = host.install_state();
        let block = device_block::block(
            &host.snapshot().map.mic().target(),
            presence,
            &self.platform.setup,
            self.platform.offer,
            device_block::activity(&install.state),
            self.platform.lang,
        );
        let note = host.note();
        let window_height = ui.max_rect().height();
        let list_page = self.page == Page::List;
        // The height the parts outside the header panel take, for the
        // report's cap: the volume panel (as the last frame drew it), the
        // list's toolbar, the message bar and the central panel's margins.
        let volume_height = if list_page {
            self.volume_height.unwrap_or(0.0)
        } else {
            0.0
        };
        // The list's toolbar, with the item spacing under it.
        let toolbar_height = if list_page {
            CONTROL_HEIGHT + ITEM_GAP
        } else {
            0.0
        };
        let message_height = if self.message.is_some() {
            let font = TextStyle::Body.resolve(ui.style());
            message_bar_height(ui.fonts_mut(|fonts| fonts.row_height(&font)))
        } else {
            0.0
        };
        let outside = volume_height + toolbar_height + message_height + 2.0 * MARGIN;
        // The header and, on the list page, the volume panel are one
        // surface block; each draws a hairline under itself.
        let surface = token_color(ui, Token::Surface);
        let surface_frame = Frame::new().fill(surface).inner_margin(PANEL_PADDING);
        let _header = Panel::top("header").frame(surface_frame).show(ui, |ui| {
            self.header(ui, &status, toggle, outside, window_height, &mut intents)
        });
        #[cfg(test)]
        {
            self.last_header = Some(_header.response.rect);
            self.last_volume_rect = None;
            self.last_sliders.clear();
            self.last_readouts.clear();
        }
        // The volumes sit under the header, above the central panel, so
        // they never scroll and never overlap the block, the note or the
        // list.
        if list_page {
            let volume = Panel::top("volume")
                .frame(surface_frame)
                .show(ui, |ui| self.volumes(ui, &mut intents));
            self.volume_height = Some(volume.response.rect.height());
            #[cfg(test)]
            {
                self.last_volume_rect = Some(volume.response.rect);
            }
        }
        #[cfg(test)]
        {
            self.last_message = None;
            self.last_message_bar = None;
            self.last_settings = None;
            self.last_toolbar = None;
        }
        if self.message.is_some() {
            // Full width, danger-soft, with a danger hairline along its top.
            let padding = MESSAGE_BAR_PADDING as i8;
            let margin = Margin {
                left: MARGIN as i8,
                right: MARGIN as i8,
                top: padding + HAIRLINE as i8,
                bottom: padding,
            };
            let bar = Panel::bottom("message")
                .resizable(false)
                .show_separator_line(false)
                .frame(
                    Frame::new()
                        .fill(token_color(ui, Token::DangerSoft))
                        .inner_margin(margin),
                )
                .show(ui, |ui| self.message_line(ui, &mut intents));
            let rect = bar.response.rect;
            let y = rect.top() + HAIRLINE / 2.0;
            ui.painter().hline(
                rect.x_range(),
                y,
                Stroke::new(HAIRLINE, token_color(ui, Token::Danger)),
            );
            #[cfg(test)]
            {
                self.last_message_bar = Some(rect);
            }
        }
        CentralPanel::default()
            .frame(Frame::central_panel(ui.style()).inner_margin(MARGIN))
            .show(ui, |ui| {
                // The banner, the block and the note scroll in an area of
                // their own, capped by `layout::notices_cap` so the page
                // under them keeps about four rows (or half the height): in a short
                // window the install button, the note's Dismiss and the
                // list all stay reachable under the volume panel.
                #[cfg(test)]
                self.forget_notice_records();
                if self.model.banner().is_some() || block.is_some() || note.is_some() {
                    let height = ui.available_height();
                    // The item spacing under the notices, and the toolbar.
                    let below = ui.spacing().item_spacing.y + toolbar_height;
                    let cap = notices_cap(height, below);
                    // No minimum height: in an overloaded window the
                    // notices take only what is left, rather than push the
                    // page out of the window.
                    let _notices = ScrollArea::vertical()
                        .id_salt("notices")
                        .max_height(cap)
                        .min_scrolled_height(0.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            self.banner(ui, &mut intents);
                            self.device_block(ui, block, &install, presence, &mut intents);
                            self.install_note(ui, note, &mut intents);
                        });
                    #[cfg(test)]
                    {
                        self.last_notices_rect = Some(_notices.inner_rect);
                    }
                }
                match self.page {
                    Page::List => {
                        // "Add sound…" sits in the toolbar above the list,
                        // but its intent goes after every row's, as it did
                        // when it sat under them.
                        let add = self.toolbar(ui);
                        self.list(ui, &mut intents);
                        intents.extend(add);
                    }
                    Page::Settings => self.settings(ui, &mut intents),
                }
            });

        // A click anywhere but on a hotkey field cancels the capture.
        let field_clicked = intents
            .iter()
            .any(|intent| matches!(intent, Intent::Capture(_)));
        if !field_clicked && ui.input(|input| input.pointer.any_click()) {
            self.finish_capture(CaptureEnd::Cancel, host);
        }
        for intent in intents {
            self.carry_out(intent, host);
        }
    }

    /// Carries out one intent of the frame.
    fn carry_out(&mut self, intent: Intent, host: &mut impl WindowHost) {
        match intent {
            Intent::Edit(edit) => self.apply(edit, host),
            Intent::SetName(id, text) => self.model.set_name(id, &text),
            Intent::CommitName(id) => {
                if let Some(edit) = self.model.commit_name(id) {
                    self.apply(edit, host);
                }
            }
            Intent::Remove(id) => {
                if let Some(edit) = self.model.remove(id) {
                    self.apply(edit, host);
                }
            }
            Intent::Capture(target) => {
                for effect in self.capture.request(target) {
                    match effect {
                        CaptureEffect::Suspend(id) => host.suspend_hotkeys(id),
                        CaptureEffect::Resume => host.resume_hotkeys(),
                    }
                }
            }
            Intent::Audition(id) => {
                let name = self.model.row(id).map(|row| row.name).unwrap_or_default();
                let (Some(source), Some(gain)) = (self.model.source(id), self.model.sound_gain(id))
                else {
                    return;
                };
                let volume = AuditionVolume {
                    master: self.model.volume(VolumeControl::Sounds).gain,
                    gain,
                };
                match self.auditions.toggle(id, &name, source, volume) {
                    Ok(()) if self.auditions.playing().is_some() => self.message = None,
                    Ok(()) => {}
                    Err(err) => self.message = Some(err.text().render(self.platform.lang)),
                }
            }
            Intent::AddSound => {
                if !self.picker_open {
                    self.picker_open = true;
                    host.open_picker(self.generation);
                }
            }
            Intent::Reload => {
                let ok = match host.reload() {
                    Ok(Invalidated) => {
                        self.message = None;
                        true
                    }
                    Err(err) => {
                        self.message = Some(err.text().render(self.platform.lang));
                        false
                    }
                };
                self.config_reloaded(host, ok);
            }
            Intent::ToggleReport => self.report.toggle(),
            Intent::SwitchPage => {
                self.finish_capture(CaptureEnd::ViewSwitch, host);
                self.volume_draft = None;
                self.page = match self.page {
                    Page::List => Page::Settings,
                    Page::Settings => Page::List,
                };
            }
            Intent::VolumeDraft(control, position) => {
                self.volume_draft = Some((control, position));
            }
            Intent::VolumeCommit(control, position) => {
                self.volume_draft = None;
                if let Some(edit) = self.model.set_volume(control, position) {
                    self.apply(edit, host);
                }
            }
            Intent::DismissMessage => self.message = None,
            Intent::OpenUrl(url) => host.open_url(url),
            Intent::StartInstall => host.start_install(),
            Intent::DismissNote => host.dismiss_note(),
        }
    }

    /// Saves `edit` and reads the committed state again.
    fn apply(&mut self, edit: ConfigEdit, host: &mut impl WindowHost) {
        match host.edit(edit) {
            Ok(()) => self.message = None,
            Err(err) => self.message = Some(err.text().render(self.platform.lang)),
        }
        self.report.invalidate();
        self.refresh(host);
    }

    /// Ends the capture for `reason`, resuming the hotkeys if it ended one.
    fn finish_capture(&mut self, reason: CaptureEnd, host: &mut impl WindowHost) {
        if self.end_capture(reason) {
            host.resume_hotkeys();
        }
    }

    /// While a field captures, takes every key event (and the clipboard
    /// events egui makes of some shortcuts) away from the other widgets;
    /// once the field is armed, the first press that sets or clears it ends
    /// the capture.
    fn capture_keys(&mut self, ctx: &egui::Context, host: &mut impl WindowHost) {
        if self.capture.target().is_none() {
            return;
        }
        let armed = self.capture.is_armed();
        let keys = self.platform.keys;
        let mut pressed = None;
        ctx.input_mut(|input| {
            input.events.retain(|event| match event {
                Event::Key {
                    key,
                    physical_key,
                    pressed: down,
                    repeat,
                    modifiers,
                } => {
                    if armed && *down && !*repeat && pressed.is_none() {
                        let mods = Mods::from_ui(
                            modifiers.command,
                            modifiers.ctrl,
                            modifiers.mac_cmd,
                            modifiers.alt,
                            modifiers.shift,
                        );
                        match keys::capture_text(
                            keys,
                            mods,
                            key.name(),
                            physical_key.map(|key| key.name()),
                        ) {
                            KeyCapture::Ignore => {}
                            capture => pressed = Some(capture),
                        }
                    }
                    false
                }
                // egui-winit turns the clipboard shortcuts (CmdOrCtrl+C, X
                // and V, and Shift+Delete, Ctrl+Insert and Shift+Insert on
                // Windows) into these instead of key events. They stay out
                // of the field on purpose, since a global hotkey on them
                // would take copy and paste from every app.
                Event::Text(_)
                | Event::Copy
                | Event::Cut
                | Event::Paste(_)
                | Event::PasteImage(_) => false,
                _ => true,
            });
        });
        let Some(key) = pressed else {
            return;
        };
        let Some(captured) = self.capture.key(key) else {
            return;
        };
        if let Some(edit) = self.model.captured(captured.target, captured.hotkey) {
            self.apply(edit, host);
        }
        if captured.resume.is_some() {
            host.resume_hotkeys();
        }
    }

    /// The title, the mic toggle, the indicator chip, the settings switch,
    /// the Wayland notice and, when open, the full report.
    ///
    /// The chip gets the width the settings switch leaves, so a long
    /// status is elided (its full text then leads the tooltip) and never
    /// pushes the switch out of the window. When that width is less than
    /// the language's [`Widths::chip_room`] ([`header_rows`]), the chip goes
    /// alone onto a second row, left-aligned, with the panel's width as its
    /// room; English never does from the minimum size up. Its dot and chevron are
    /// painted, not glyphs: the shipped fonts have no "●".
    ///
    /// The mic box is disabled while the config is broken, and while it is
    /// unticked and `toggle` refuses turning the mic on (the virtual device
    /// is absent), with the reason on hover. A ticked box can always be
    /// unticked.
    ///
    /// The report scrolls in an inset capped by [`report_cap`] of the
    /// window's height, given what this panel's other parts take and the
    /// `outside` height the rest of the window keeps.
    fn header(
        &mut self,
        ui: &mut Ui,
        status: &MicStatus,
        toggle: MicToggle,
        outside: f32,
        window_height: f32,
        intents: &mut Vec<Intent>,
    ) {
        let enabled = self.model.mic_enabled();
        let indicator = mic_indicator(enabled, status);
        let mic_box_label = Text::MicBox.render(self.platform.lang);
        let settings = Text::Settings.render(self.platform.lang);
        // The panel's width, before a first row too wide for a tiny
        // window widens the panel's region.
        let panel_width = ui.available_width();
        let rows = ui.horizontal(|ui| {
            ui.heading(Text::WindowTitle.render(self.platform.lang));
            ui.add_space(COLUMN_GAP);
            let mut on = enabled;
            let box_enabled = self.model.editable() && toggle.allowed;
            let mut mic_box = ui
                .add_enabled(box_enabled, widgets::checkbox(&mut on, &mic_box_label))
                .tip(&Text::MicBoxTooltip.render(self.platform.lang));
            if let Some(reason) = toggle.refusal {
                mic_box = mic_box.disabled_tip(&reason.text().render(self.platform.lang));
            }
            #[cfg(test)]
            {
                self.last_mic_box = Some((mic_box.rect, box_enabled));
            }
            if mic_box.changed()
                && let Some(edit) = self.model.set_mic_enabled(on)
            {
                intents.push(Intent::Edit(edit));
            }
            let active = self.page == Page::Settings;
            let switch = widgets::button(ButtonKind::SettingsSwitch { active }, None, &settings);
            let room = ui.available_width() - switch.width(ui) - ui.spacing().item_spacing.x;
            let lang = self.platform.lang;
            let rows = header_rows(room, Widths::of(lang).chip_room);
            #[cfg(test)]
            {
                self.last_chip_room = Some(room);
            }
            if rows == HeaderRows::One {
                self.chip(ui, &indicator, room.max(0.0), intents);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(switch)
                    .tip(&Text::SettingsTooltip.render(lang))
                    .clicked()
                {
                    intents.push(Intent::SwitchPage);
                }
            });
            rows
        });
        let rows = rows.inner;
        if rows == HeaderRows::Two {
            ui.horizontal(|ui| {
                self.chip(ui, &indicator, panel_width.max(0.0), intents);
            });
        }
        #[cfg(test)]
        {
            self.last_header_rows = Some(rows);
        }
        #[cfg(test)]
        {
            self.last_wayland = None;
            self.last_report = None;
        }
        if !self.platform.hotkeys_supported {
            let muted = token_color(ui, Token::TextMuted);
            let _notice = ui.add(
                Label::new(
                    RichText::new(Text::WaylandNotice.render(self.platform.lang)).color(muted),
                )
                .wrap(),
            );
            #[cfg(test)]
            {
                self.last_wayland = Some(_notice.rect);
            }
        }
        if !self.report.is_open() {
            return;
        }
        // What this panel takes besides the report: its padding, the
        // header row and the notice as drawn above, the gap before the
        // report, the inset's padding and stroke, and the hairline under
        // the panel.
        let above = ui.min_rect().height() + ui.spacing().item_spacing.y;
        let inset = 2.0 * (REPORT_PADDING + HAIRLINE);
        let inside = 2.0 * PANEL_PADDING + above + inset + HAIRLINE;
        let mono = TextStyle::Monospace.resolve(ui.style());
        let line = ui.fonts_mut(|fonts| fonts.row_height(&mono));
        let cap = report_cap(window_height, inside + outside, line);
        let _inset = Frame::new()
            .fill(token_color(ui, Token::Surface2))
            .stroke(Stroke::new(HAIRLINE, token_color(ui, Token::Border)))
            .corner_radius(tokens::CARD_RADIUS)
            .inner_margin(REPORT_PADDING)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ScrollArea::vertical()
                    .id_salt("report")
                    .max_height(cap)
                    .min_scrolled_height(cap)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        // The thumb floats over the viewport's right edge,
                        // so the text keeps the scroll gutter free, as the
                        // list and the settings page do.
                        let width = (ui.available_width() - SCROLL_GUTTER).max(0.0);
                        ui.set_max_width(width);
                        let checking = match self.report.text() {
                            ReportText::Checking => {
                                let muted = token_color(ui, Token::TextMuted);
                                ui.horizontal(|ui| {
                                    widgets::spinner(ui, Token::Accent);
                                    ui.label(
                                        RichText::new(
                                            Text::ReportChecking.render(self.platform.lang),
                                        )
                                        .color(muted),
                                    );
                                });
                                true
                            }
                            ReportText::Report(report) => {
                                let text = RichText::new(report.text.trim_end()).monospace();
                                ui.add(Label::new(text).wrap());
                                false
                            }
                        };
                        (checking, ui.min_rect())
                    })
            });
        #[cfg(test)]
        {
            let output = &_inset.inner;
            self.last_report = Some(ReportRecord {
                inset: _inset.response.rect,
                viewport: output.inner_rect,
                content_height: output.content_size.y,
                cap,
                offset: output.state.clamped_offset().y,
                checking: output.inner.0,
                content: output.inner.1,
            });
        }
    }

    /// The indicator chip, given `room`: its look, its text elided to the
    /// room, its tooltip (the full text first when elided) and its click,
    /// which toggles the report.
    fn chip(&mut self, ui: &mut Ui, indicator: &Indicator, room: f32, intents: &mut Vec<Intent>) {
        let look = chip_look(indicator.state, self.report.is_open());
        let lang = self.platform.lang;
        let text = chip_text(indicator, lang);
        let (chip, elided) = widgets::chip(ui, look, &text, room);
        let tooltip = chip_tooltip(&text, &Text::ChipTooltip.render(lang), elided);
        let chip = chip.tip(&tooltip);
        #[cfg(test)]
        {
            self.last_chip = Some(chip.rect);
            self.last_chip_tooltip = Some(tooltip);
        }
        if chip.clicked() {
            intents.push(Intent::ToggleReport);
        }
    }

    /// Forgets what the last frame recorded of the notices, before this
    /// frame draws the ones it shows.
    #[cfg(test)]
    fn forget_notice_records(&mut self) {
        self.last_notices_rect = None;
        self.last_banner = None;
        self.last_block_rect = None;
        self.last_block = None;
        self.last_block_links.clear();
        self.last_install_button = None;
        self.last_install_button_text = None;
        self.last_install_lines.clear();
        self.last_note = None;
        self.last_note_rect = None;
    }

    /// The banner of a config file that did not load (a danger card): the
    /// broken-config text, the error in monospace on a danger-soft inset,
    /// then the path in muted monospace, elided in the middle, with Reload
    /// at the right.
    fn banner(&mut self, ui: &mut Ui, intents: &mut Vec<Intent>) {
        let Some(banner) = self.model.banner() else {
            return;
        };
        let text = token_color(ui, Token::Text);
        let error = banner.error.text().render(self.platform.lang);
        let path = banner.path.display().to_string();
        let lang = self.platform.lang;
        let reload_text = Text::ConfigReload.render(lang);
        let _card =
            widgets::notice_card(ui, &Text::BannerName.render(lang), CardTone::Danger, |ui| {
                ui.label(RichText::new(Text::ConfigBroken.render(lang)).color(text));
                let mono = TextStyle::Monospace.resolve(ui.style());
                let _inset = Frame::new()
                    .fill(token_color(ui, Token::DangerSoft))
                    .corner_radius(tokens::FIELD_RADIUS)
                    .inner_margin(INSET_PADDING)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let error = RichText::new(&error)
                            .font(mono.clone())
                            .color(token_color(ui, Token::Danger));
                        ui.add(Label::new(error).wrap());
                    });
                let row = ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), CONTROL_HEIGHT),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        // The path's start and its file name stay; the full
                        // path is the tooltip when it is cut.
                        let reload = widgets::button(ButtonKind::Secondary, None, &reload_text);
                        let room = ui.available_width() - reload.width(ui) - COLUMN_GAP;
                        let elided =
                            elide_middle(&path, room.max(0.0), widgets::measure(ui, &mono));
                        let muted = token_color(ui, Token::TextMuted);
                        let shown = RichText::new(&elided.text).font(mono.clone()).color(muted);
                        let (label, cut) = short_label(ui, shown, &path, elided.tooltip.is_some());
                        let clicked = ui
                            .with_layout(Layout::right_to_left(Align::Center), |ui| ui.add(reload))
                            .inner;
                        if clicked.clicked() {
                            intents.push(Intent::Reload);
                        }
                        (elided.text, cut, label.rect, room, clicked.rect)
                    },
                );
                (_inset.response.rect, row.inner)
            });
        #[cfg(test)]
        {
            let (inset, (shown, cut, path_rect, room, reload)) = _card.inner;
            self.last_banner = Some(BannerRecord {
                card: _card.response.rect,
                error,
                inset,
                path: shown,
                path_tooltip: cut.then(|| path.clone()),
                path_rect,
                path_room: room,
                reload,
            });
        }
        ui.add_space(COLUMN_GAP);
    }

    /// The missing-device block, above the list and the settings page (a
    /// card toned by the install's lines): what is missing and why, and the
    /// platform's way to get it, with where an install from the window
    /// stands above its button.
    fn device_block(
        &mut self,
        ui: &mut Ui,
        block: Option<BlockView>,
        install: &InstallView,
        presence: Presence,
        intents: &mut Vec<Intent>,
    ) {
        let Some(block) = block else {
            return;
        };
        #[cfg(test)]
        {
            self.last_block = Some(block.clone());
        }
        // An install's status shows in any block: the target may have
        // changed while its setup still runs.
        let lines = device_block::install_lines(install, self.platform.lang);
        let block_style = TextStyle::Name(theme::BLOCK_STYLE.into());
        let _frame = widgets::notice_card(
            ui,
            &Text::BlockName.render(self.platform.lang),
            lines.tone(),
            |ui| {
                let text = token_color(ui, Token::Text);
                let muted = token_color(ui, Token::TextMuted);
                for (index, line) in block.lines().iter().enumerate() {
                    match line {
                        // The first line says what is missing.
                        Line::Text(line) if index == 0 => {
                            ui.label(RichText::new(line.as_str()).color(text));
                        }
                        Line::Text(line) => {
                            let line = RichText::new(line.as_str()).color(muted);
                            ui.label(line.text_style(block_style.clone()));
                        }
                        // The link on its own line, so it never wraps.
                        Line::TextWithLink { text, link, url } => {
                            let line = RichText::new(text.as_str()).color(muted);
                            ui.label(line.text_style(block_style.clone()));
                            let link = widgets::link(link);
                            let response = ui.add(link).tip(url);
                            #[cfg(test)]
                            self.last_block_links.push((*url, response.rect));
                            if response.clicked() {
                                intents.push(Intent::OpenUrl(url));
                            }
                        }
                    }
                }
                for line in &lines.lines {
                    let look = status_line_look(line.kind);
                    widgets::status_line(ui, look, &line.text, ui.available_width());
                    #[cfg(test)]
                    self.last_install_lines.push(line.text.clone());
                }
                match block.offer() {
                    Some(Offer::Button) => {
                        let text = device_block::install_button_text(&self.platform.setup)
                            .render(self.platform.lang);
                        let enabled = lines.button_enabled
                            && device_block::startable(&self.platform.setup, presence);
                        let button = widgets::button(ButtonKind::Primary, None, &text);
                        let response = ui.add_enabled(enabled, button);
                        #[cfg(test)]
                        {
                            self.last_install_button = Some((response.rect, enabled));
                            self.last_install_button_text = Some(text);
                        }
                        if response.clicked() {
                            intents.push(Intent::StartInstall);
                        }
                    }
                    Some(Offer::Link) => {
                        let text = Text::BlockDownloadVbCable.render(self.platform.lang);
                        let link = widgets::link(&text);
                        let response = ui.add(link).tip(VB_CABLE_URL);
                        #[cfg(test)]
                        self.last_block_links.push((VB_CABLE_URL, response.rect));
                        if response.clicked() {
                            intents.push(Intent::OpenUrl(VB_CABLE_URL));
                        }
                    }
                    None => {}
                }
            },
        );
        #[cfg(test)]
        {
            self.last_block_rect = Some(_frame.response.rect);
        }
        ui.add_space(COLUMN_GAP);
    }

    /// The post-install note (a success card): how to use the installed
    /// device, a denied microphone access (a warning) and a failed
    /// auto-enable (a problem) each on its own line under it, and Dismiss
    /// at the bottom right.
    fn install_note(
        &mut self,
        ui: &mut Ui,
        note: Option<PostInstallNote>,
        intents: &mut Vec<Intent>,
    ) {
        let Some(note) = note else {
            return;
        };
        let dismiss = Text::Dismiss.render(self.platform.lang);
        let _frame = widgets::notice_card(
            ui,
            &Text::NoteName.render(self.platform.lang),
            CardTone::Success,
            |ui| {
                let lines = note.lines(&self.platform.setup, self.platform.lang);
                ui.label(RichText::new(&lines.text).color(token_color(ui, Token::Text)));
                if let Some(denied) = &lines.denied {
                    let look = status_line_look(LineKind::Warning);
                    widgets::status_line(ui, look, denied, ui.available_width());
                }
                if let Some(text) = &lines.failed {
                    let look = status_line_look(LineKind::Problem);
                    widgets::status_line(ui, look, text, ui.available_width());
                }
                let response = ui
                    .allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), CONTROL_HEIGHT),
                        Layout::right_to_left(Align::Center),
                        |ui| ui.add(widgets::button(ButtonKind::Secondary, None, &dismiss)),
                    )
                    .inner;
                #[cfg(test)]
                {
                    let lines = std::iter::once(lines.text)
                        .chain(lines.denied)
                        .chain(lines.failed)
                        .collect();
                    self.last_note = Some((lines, response.rect));
                }
                if response.clicked() {
                    intents.push(Intent::DismissNote);
                }
            },
        );
        #[cfg(test)]
        {
            self.last_note_rect = Some(_frame.response.rect);
        }
        ui.add_space(COLUMN_GAP);
    }

    /// The message bar's content: the painted `!` circle, the last error
    /// (at most two rows, elided at the end, the full text as its tooltip
    /// when cut) and the painted cross that dismisses it.
    fn message_line(&mut self, ui: &mut Ui, intents: &mut Vec<Intent>) {
        let Some(message) = self.message.clone() else {
            return;
        };
        let dismiss_text = Text::Dismiss.render(self.platform.lang);
        let _row = ui.horizontal(|ui| {
            widgets::icon(ui, Icon::Alert, Token::Danger);
            let dismiss = widgets::cross_button(&dismiss_text).min_width(REMOVE_WIDTH);
            let gaps = 2.0 * ui.spacing().item_spacing.x;
            let room = ui.available_width() - dismiss.width(ui) - gaps;
            let (text, elided) = widgets::message_text(ui, &message, room);
            if elided {
                text.tip(&message);
            }
            let dismiss = ui.add(dismiss).tip(&dismiss_text);
            if dismiss.clicked() {
                intents.push(Intent::DismissMessage);
            }
            (elided, dismiss.rect)
        });
        #[cfg(test)]
        {
            let (elided, dismiss) = _row.inner;
            self.last_message = Some(MessageRecord {
                tooltip: elided.then_some(message),
                dismiss,
            });
        }
    }

    /// The list's toolbar, above the list's scroll area: the "Sounds"
    /// caption with the row count (muted) at the left, "Add sound…" at the
    /// right, enabled exactly when the config can be edited and no picker
    /// is open. Returns the button's intent, which the caller pushes after
    /// every row's, so a frame's intents keep the order they had when the
    /// button sat under the rows.
    fn toolbar(&mut self, ui: &mut Ui) -> Option<Intent> {
        // The whole width: "Add sound…" reaches the window margin, while
        // the rows under it stop at the scroll gutter.
        let width = ui.available_width().max(0.0);
        let count = self.model.rows().len().to_string();
        let lang = self.platform.lang;
        let add_text = Text::AddSound.render(lang);
        let mut add = None;
        let _bar = ui.allocate_ui_with_layout(
            Vec2::new(width, CONTROL_HEIGHT),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_width(width);
                widgets::caption(ui, &Text::ListCaption.render(lang), Some(&count), false);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let button =
                        widgets::button(ButtonKind::Secondary, Some(Icon::Plus), &add_text);
                    if ui
                        .add_enabled(self.model.editable() && !self.picker_open, button)
                        .tip(&Text::AddSoundTooltip.render(lang))
                        .clicked()
                    {
                        add = Some(Intent::AddSound);
                    }
                });
            },
        );
        #[cfg(test)]
        {
            self.last_toolbar = Some((_bar.response.rect, count));
        }
        add
    }

    /// The sound list, in a vertical scroll area with the scroll gutter on
    /// its right; it never scrolls horizontally.
    fn list(&mut self, ui: &mut Ui, intents: &mut Vec<Intent>) {
        let width = (ui.available_width() - SCROLL_GUTTER).max(0.0);
        let columns = columns(width, self.platform.lang);
        self.last_columns = Some(columns);
        let rows = self.model.rows();
        #[cfg(test)]
        self.last_rows.clear();
        // No minimum height: in an overloaded window the list takes only
        // what is left, and still scrolls.
        let _output = ScrollArea::vertical()
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(COLUMN_GAP, 0.0);
                for row in &rows {
                    self.row(ui, row, width, columns, intents);
                }
            });
        #[cfg(test)]
        {
            self.last_list_offset = _output.state.clamped_offset().y;
            self.last_list_rect = Some(_output.inner_rect);
        }
    }

    /// One row, `width` points wide: Play, the name, the hotkey field and
    /// remove (only where the row is removable), each at the control
    /// height in a row pitch; then the row's problems and the "saved but
    /// unavailable" note, from the name column to the row's right edge;
    /// then a hairline. The playing row has an accent-soft background.
    ///
    /// The cells are drawn left to right (so the keyboard focus moves
    /// that way), but the row's intents are pushed in the order they had
    /// when the name came first: the name's, Play's, the hotkey field's,
    /// remove's. So a click on Play or remove that takes the focus from an
    /// edited name commits the rename first.
    fn row(
        &mut self,
        ui: &mut Ui,
        row: &RowView,
        width: f32,
        columns: Columns,
        intents: &mut Vec<Intent>,
    ) {
        let playing = self.auditions.playing() == Some(row.id);
        let background = ui.painter().add(Shape::Noop);
        let (line, _) =
            ui.allocate_exact_size(Vec2::new(width, ROW_PITCH - HAIRLINE), Sense::hover());
        let left = line.left();
        let offsets = columns.offsets();
        let cell_rect = |offset: f32, cell: f32| {
            Rect::from_min_size(
                egui::pos2(left + offset, line.top()),
                Vec2::new(cell, line.height()),
            )
        };
        let in_cell = |ui: &mut Ui, salt: &str, rect: Rect, add: &mut dyn FnMut(&mut Ui)| {
            let mut child = ui.new_child(
                UiBuilder::new()
                    .id_salt((row.id, salt))
                    .max_rect(rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            add(&mut child);
        };

        let mut play = None;
        let play_rect = cell_rect(offsets.play, columns.play);
        in_cell(ui, "play", play_rect, &mut |ui| {
            let text = if playing { Text::Stop } else { Text::Play }.render(self.platform.lang);
            let button = widgets::play_button(playing, &text).exact_width(columns.play);
            let response = ui.add_enabled(row.playable.is_ok(), button);
            let response = match &row.playable {
                Ok(()) => response.tip(&Text::PlayTooltip.render(self.platform.lang)),
                Err(reason) => response.disabled_tip(&reason.text().render(self.platform.lang)),
            };
            if response.clicked() {
                play = Some(Intent::Audition(row.id));
            }
        });

        let mut named = Vec::new();
        let name_rect = cell_rect(offsets.name, columns.name);
        let blank = row
            .problems
            .iter()
            .any(|problem| matches!(problem, Problem::BlankName));
        let name_id = egui::Id::unique(("sound-name", row.id));
        let focused = ui.memory(|memory| memory.has_focus(name_id));
        let name_look = name_field_look(row.name_editable, blank, focused);
        in_cell(ui, "name", name_rect, &mut |ui| match name_look {
            NameLook::Field { fill, stroke } => {
                let frame = Frame::new()
                    .fill(token_color(ui, fill))
                    .stroke(Stroke::new(stroke.width, token_color(ui, stroke.color)))
                    .corner_radius(tokens::FIELD_RADIUS)
                    .inner_margin(Margin::symmetric(NAME_PADDING, 0));
                let mut text = row.name.clone();
                let response = ui.add(
                    TextEdit::singleline(&mut text)
                        .id(name_id)
                        .frame(frame)
                        .text_color(token_color(ui, Token::Text))
                        .desired_width(columns.name)
                        .min_size(Vec2::new(columns.name, CONTROL_HEIGHT))
                        .align(egui::Align2::LEFT_CENTER),
                );
                if response.changed() {
                    named.push(Intent::SetName(row.id, text));
                }
                if response.lost_focus() {
                    named.push(Intent::CommitName(row.id));
                }
            }
            NameLook::Label => {
                let font = TextStyle::Body.resolve(ui.style());
                let elided = elide_end(&row.name, columns.name, widgets::measure(ui, &font));
                let ink = token_color(ui, Token::Text);
                let shown = RichText::new(elided.text).color(ink);
                short_label(ui, shown, &row.name, elided.tooltip.is_some());
            }
        });

        let mut capture = None;
        let hotkey_rect = cell_rect(offsets.hotkey, columns.hotkey);
        in_cell(ui, "hotkey", hotkey_rect, &mut |ui| {
            let target = CaptureTarget::Sound(row.id);
            let has_problem = row.hotkey_draft
                || row
                    .problems
                    .iter()
                    .any(|problem| matches!(problem, Problem::Hotkey(_)));
            if self.hotkey_field(ui, target, &row.hotkey_label, has_problem, columns.hotkey) {
                capture = Some(Intent::Capture(target));
            }
        });

        let mut remove = None;
        let remove_rect = cell_rect(offsets.remove, columns.remove);
        if row.removable {
            in_cell(ui, "remove", remove_rect, &mut |ui| {
                if ui
                    .add(
                        widgets::cross_button(&Text::Remove.render(self.platform.lang))
                            .min_width(columns.remove),
                    )
                    .tip(&Text::RemoveTooltip.render(self.platform.lang))
                    .clicked()
                {
                    remove = Some(Intent::Remove(row.id));
                }
            });
        }

        intents.extend(named);
        intents.extend(play);
        intents.extend(capture);
        intents.extend(remove);

        let indent = offsets.name;
        let mut _under = Vec::new();
        for problem in &row.problems {
            let text = self.model.describe(problem, self.platform.lang);
            _under.push(under_row(ui, indent, width, UnderRow::Problem, &text));
        }
        if row.refused {
            _under.push(under_row(
                ui,
                indent,
                width,
                UnderRow::Refused,
                &Text::HotkeyRefused.render(self.platform.lang),
            ));
        }

        let bottom = ui.cursor().top();
        let back = row_background(playing);
        if let Some(token) = back {
            let rect = Rect::from_min_max(line.min, egui::pos2(line.right(), bottom));
            let fill = Shape::rect_filled(rect, 0, token_color(ui, token));
            ui.painter().set(background, fill);
        }
        let (hairline, _) = ui.allocate_exact_size(Vec2::new(width, HAIRLINE), Sense::hover());
        ui.painter().hline(
            hairline.x_range(),
            hairline.center().y,
            Stroke::new(HAIRLINE, token_color(ui, Token::Border)),
        );
        #[cfg(test)]
        self.last_rows.push(RowRecord {
            id: row.id,
            line,
            background: back,
            play: play_rect,
            name: name_rect,
            name_look,
            hotkey: hotkey_rect,
            remove: row.removable.then_some(remove_rect),
            under: _under,
        });
    }

    /// The settings view, in a vertical scroll area of its own: the
    /// "SETTINGS" caption, then one card with two rows split by a
    /// hairline: "Minimize to tray" (the box, with its explanation as a
    /// muted line under the label) and the Stop all hotkey (the label and
    /// its muted help at the left, the field at the right, then its
    /// problem line and the "saved but unavailable" note with the list's
    /// dots).
    fn settings(&mut self, ui: &mut Ui, intents: &mut Vec<Intent>) {
        let settings = Text::Settings.render(self.platform.lang);
        let _scroll = ScrollArea::vertical()
            .id_salt("settings")
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .show(ui, |ui| {
                let width = (ui.available_width() - SCROLL_GUTTER).max(0.0);
                ui.set_width(width);
                widgets::caption(ui, &settings, None, false);
                ui.add_space(ITEM_GAP);
                widgets::card(ui, &settings, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let padding = Margin::same(widgets::CARD_PADDING as i8);
                    let minimize = Frame::new()
                        .inner_margin(padding)
                        .show(ui, |ui| self.minimize_row(ui, intents));
                    let (line, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), HAIRLINE),
                        Sense::hover(),
                    );
                    ui.painter().hline(
                        line.x_range(),
                        line.center().y,
                        Stroke::new(HAIRLINE, token_color(ui, Token::Border)),
                    );
                    let stop_all = Frame::new()
                        .inner_margin(padding)
                        .show(ui, |ui| self.stop_all_row(ui, intents));
                    (minimize.inner, line, stop_all.inner)
                })
            });
        #[cfg(test)]
        {
            let card = _scroll.inner;
            let (minimize_help, hairline, (field, stop_all_help, under)) = card.inner;
            self.last_settings = Some(SettingsRecord {
                viewport: _scroll.inner_rect,
                content_height: _scroll.content_size.y,
                card: card.response.rect,
                minimize_help,
                hairline,
                stop_all_help,
                field,
                under,
            });
        }
    }

    /// The "Minimize to tray" row: the box, with its tooltip, and the
    /// tooltip's text as a muted line aligned under the label. Returns the
    /// muted line's rect.
    fn minimize_row(&self, ui: &mut Ui, intents: &mut Vec<Intent>) -> Rect {
        ui.spacing_mut().item_spacing.y = LABEL_GAP;
        let mut minimize = self.model.minimize_to_tray();
        if ui
            .add_enabled(
                self.model.editable(),
                widgets::checkbox(
                    &mut minimize,
                    &Text::MinimizeToTray.render(self.platform.lang),
                ),
            )
            .tip(&Text::MinimizeTooltip.render(self.platform.lang))
            .changed()
            && let Some(edit) = self.model.set_minimize_to_tray(minimize)
        {
            intents.push(Intent::Edit(edit));
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(widgets::CHECKBOX_LABEL_INDENT);
            muted_lines(ui, &Text::MinimizeTooltip.render(self.platform.lang))
        })
        .inner
    }

    /// The Stop all row: the label and its muted help at the left, the
    /// hotkey field at the right, centred on them; then its problem line
    /// and the refused note, from the row's left edge. Returns the field's
    /// and the help's rects and the lines under the row.
    fn stop_all_row(&self, ui: &mut Ui, intents: &mut Vec<Intent>) -> StopAllDrawn {
        let stop_all = self.model.stop_all();
        let width = ui.available_width();
        let top = ui.cursor().min;
        let field_width = Widths::of(self.platform.lang).hotkey;
        let text_width = (width - field_width - COLUMN_GAP).max(0.0);
        let text_rect = Rect::from_min_size(
            top,
            Vec2::new(text_width, ui.available_height().max(CONTROL_HEIGHT)),
        );
        let mut text_ui = ui.new_child(
            UiBuilder::new()
                .id_salt("stop-all-text")
                .max_rect(text_rect)
                .layout(Layout::top_down(Align::Min)),
        );
        text_ui.spacing_mut().item_spacing.y = LABEL_GAP;
        text_ui.label(
            RichText::new(Text::StopAllHotkey.render(self.platform.lang))
                .color(token_color(ui, Token::Text)),
        );
        let help = muted_lines(&mut text_ui, &Text::StopAllHelp.render(self.platform.lang));
        let height = text_ui.min_rect().height().max(CONTROL_HEIGHT);
        let field_rect = Rect::from_min_size(
            egui::pos2(
                top.x + width - field_width,
                top.y + (height - CONTROL_HEIGHT) / 2.0,
            ),
            Vec2::new(field_width, CONTROL_HEIGHT),
        );
        let mut field_ui = ui.new_child(
            UiBuilder::new()
                .id_salt("stop-all-field")
                .max_rect(field_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        if self.hotkey_field(
            &mut field_ui,
            CaptureTarget::StopAll,
            &stop_all.hotkey_label,
            stop_all.hotkey_draft || stop_all.problem.is_some(),
            field_width,
        ) {
            intents.push(Intent::Capture(CaptureTarget::StopAll));
        }
        ui.advance_cursor_after_rect(Rect::from_min_size(top, Vec2::new(width, height)));

        let mut under = Vec::new();
        if let Some(problem) = stop_all.problem {
            let text = self
                .model
                .describe(&Problem::Hotkey(problem), self.platform.lang);
            under.push(under_row(ui, 0.0, width, UnderRow::Problem, &text));
        }
        if stop_all.refused {
            under.push(under_row(
                ui,
                0.0,
                width,
                UnderRow::Refused,
                &Text::HotkeyRefused.render(self.platform.lang),
            ));
        }
        (field_rect, help, under)
    }

    /// The volume panel: the Sounds row, the "Mic to call" caption (with
    /// "off" while the mic is off) and its hairline, then the two call
    /// rows. While the mic is off the call rows are dimmed, but their
    /// sliders stay enabled; every slider is disabled while the config is
    /// broken.
    fn volumes(&mut self, ui: &mut Ui, intents: &mut Vec<Intent>) {
        ui.set_width(ui.available_width());
        let columns = volume_columns(ui.available_width(), self.platform.lang);
        ui.spacing_mut().item_spacing = Vec2::new(COLUMN_GAP, VOLUME_ROW_GAP);
        self.volume_row(ui, VolumeControl::Sounds, columns, false, intents);
        let off = !self.model.mic_enabled();
        let lang = self.platform.lang;
        let suffix = off.then(|| Text::MicOffSuffix.render(lang));
        widgets::caption(ui, &Text::MicBox.render(lang), suffix.as_deref(), true);
        for control in [VolumeControl::CallSounds, VolumeControl::CallMic] {
            self.volume_row(ui, control, columns, off, intents);
        }
    }

    /// One volume row: the label, the slider and the right-aligned
    /// monospace readout (the committed gain, or the draft while the
    /// slider is dragged), all in the row's [`SliderLook`].
    fn volume_row(
        &mut self,
        ui: &mut Ui,
        control: VolumeControl,
        columns: VolumeColumns,
        dimmed: bool,
        intents: &mut Vec<Intent>,
    ) {
        let (label, tooltip) = volume_texts(control);
        let (label, tooltip) = (
            label.render(self.platform.lang),
            tooltip.render(self.platform.lang),
        );
        let volume = self.model.volume(control);
        let draft = self
            .volume_draft
            .filter(|(drafted, _)| *drafted == control)
            .map(|(_, position)| position);
        let readout = match draft {
            Some(position) => percent_text(position),
            None => volume.text,
        };
        let editable = self.model.editable();
        let look = SliderLook::of(editable, dimmed);
        let label_ink = token_color(ui, look.label());
        let readout_ink = token_color(ui, look.readout());
        ui.horizontal(|ui| {
            sized_cell(ui, columns.label, CONTROL_HEIGHT, |ui| {
                // The cell, before a label wider than it could grow it.
                #[cfg(test)]
                let cell = ui.max_rect();
                let _response = ui
                    .label(RichText::new(&label).color(label_ink))
                    .tip(&tooltip);
                #[cfg(test)]
                widgets::record_label(&label, &_response, cell);
            });
            sized_cell(ui, columns.slider, CONTROL_HEIGHT, |ui| {
                ui.spacing_mut().slider_width = columns.slider;
                let mut position = draft.unwrap_or(volume.position);
                let response =
                    widgets::volume_slider(ui, &mut position, SLIDER_MAX, editable, look)
                        .tip(&tooltip);
                #[cfg(test)]
                self.last_sliders.push(SliderRecord {
                    control,
                    rect: response.rect,
                    enabled: response.enabled(),
                    id: response.id,
                    look,
                });
                if response.changed() {
                    intents.push(Intent::VolumeDraft(control, position));
                }
                // Committed on release; a keyboard change has no drag.
                if response.drag_stopped() || (response.changed() && !response.dragged()) {
                    intents.push(Intent::VolumeCommit(control, position));
                }
            });
            let _cell = ui.allocate_ui_with_layout(
                Vec2::new(columns.percent, CONTROL_HEIGHT),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.set_width(columns.percent);
                    ui.label(RichText::new(&readout).monospace().color(readout_ink));
                },
            );
            #[cfg(test)]
            self.last_readouts
                .push((control, readout.clone(), _cell.response.rect));
        });
    }

    /// A hotkey field: the binding's label, "Waiting…" until the capture's
    /// ack, then "Press a key…". Returns whether it was clicked.
    fn hotkey_field(
        &self,
        ui: &mut Ui,
        target: CaptureTarget,
        label: &str,
        has_problem: bool,
        width: f32,
    ) -> bool {
        let capture = match self.capture.state() {
            CaptureState::Requested { target: t, .. } if t == target => FieldCapture::Requested,
            CaptureState::Armed { target: t } if t == target => FieldCapture::Armed,
            _ => FieldCapture::None,
        };
        // While the config is broken nothing can be saved, so nothing is
        // captured either.
        let enabled = self.model.editable();
        let look = hotkey_field_look(capture, has_problem, label.is_empty(), enabled);
        let text = match look {
            HotkeyFieldLook::Armed => Text::HotkeyPressAKey.render(self.platform.lang),
            HotkeyFieldLook::Requested => Text::HotkeyWaiting.render(self.platform.lang),
            HotkeyFieldLook::Empty { .. } => Text::HotkeyNone.render(self.platform.lang),
            HotkeyFieldLook::Problem | HotkeyFieldLook::Binding { .. } => label.to_owned(),
        };
        ui.add_enabled(enabled, widgets::hotkey_field(look, &text, width))
            .tip(&Text::HotkeyTooltip.render(self.platform.lang))
            .clicked()
    }
}

/// Sets up the context's look: the system theme, the visuals of both
/// themes from the design tokens, and the spacing and type sizes the
/// layout assumes. Call once per context.
pub fn setup_context(ctx: &egui::Context) {
    theme::setup(ctx);
}

/// The label and the tooltip of `control`'s row. Pure.
fn volume_texts(control: VolumeControl) -> (Text, Text) {
    match control {
        VolumeControl::Sounds => (Text::VolumeSounds, Text::VolumeSoundsTooltip),
        VolumeControl::CallSounds => (Text::VolumeCallSounds, Text::VolumeCallSoundsTooltip),
        VolumeControl::CallMic => (Text::VolumeCallMic, Text::VolumeCallMicTooltip),
    }
}

/// The indicator chip's text in `lang`, beside its painted dot. Pure.
pub fn chip_text(indicator: &Indicator, lang: Lang) -> String {
    indicator.text.render(lang)
}

/// A line under a list row (or the Stop all field): `indent` points in
/// from the row's left edge to its right edge (`width` from the left), a
/// dot in the line's tone, then `text` in that tone, wrapped. Returns the
/// tone, the text and where it was drawn.
fn under_row(
    ui: &mut Ui,
    indent: f32,
    width: f32,
    line: UnderRow,
    text: &str,
) -> (Token, String, Rect) {
    let tone = problem_dot(line);
    let drawn = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(indent);
        widgets::dot_line(ui, tone, text, (width - indent).max(0.0))
    });
    (tone, text.to_owned(), drawn.inner.rect)
}

/// `text` as muted lines in the block font, wrapped to the room left.
/// Returns where they were drawn.
fn muted_lines(ui: &mut Ui, text: &str) -> Rect {
    let muted = RichText::new(text)
        .text_style(TextStyle::Name(theme::BLOCK_STYLE.into()))
        .color(token_color(ui, Token::TextMuted));
    ui.add(Label::new(muted).wrap()).rect
}

/// A cell `width` by `height` points, its content centered vertically.
fn sized_cell(ui: &mut Ui, width: f32, height: f32, add: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, height),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_width(width);
            add(ui);
        },
    );
}

/// A label shortened to one line, with the view's tooltip in place of
/// egui's: `shown` is laid out truncated to the room left, as a
/// truncating label lays it out, and `full` is the tooltip whenever the
/// drawn text is not the full text, because the view shortened it
/// (`view_cut`) or egui cut it (a line break, or a text still too wide).
/// Returns the label's response and whether it shows the tooltip.
fn short_label(ui: &mut Ui, shown: RichText, full: &str, view_cut: bool) -> (Response, bool) {
    let room = ui.available_width();
    let galley = WidgetText::from(shown).into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        room,
        FontSelection::Default,
    );
    let cut = view_cut || galley.elided;
    let response = ui.add(Label::new(galley).show_tooltip_when_elided(false));
    let response = if cut { response.tip(full) } else { response };
    (response, cut)
}

/// `token` in the theme `ui` shows.
fn token_color(ui: &Ui, token: Token) -> Color32 {
    theme::color(theme::active_theme(ui.ctx()), token)
}

/// The "Add sound…" picker: one audio file. The shell sets the window as
/// its parent and creates its future on the loop thread.
pub fn audio_file_dialog(lang: Lang) -> rfd::AsyncFileDialog {
    let (title, filter) = picker_texts(lang);
    rfd::AsyncFileDialog::new()
        .set_title(title)
        .add_filter(filter, AUDIO_EXTENSIONS)
}

/// The picker's title and its filter's name in `lang`. Pure.
pub fn picker_texts(lang: Lang) -> (String, String) {
    (
        Text::PickerTitle.render(lang),
        Text::PickerFilter.render(lang),
    )
}

/// Wakes the thread blocked in [`block_on`].
struct ThreadWaker(Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

/// Runs `future` to completion on this thread, parking it between polls.
pub fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
    let mut cx = TaskContext::from_waker(&waker);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
        thread::park();
    }
}

/// Blocks on `future` on a helper thread and hands its output to
/// `deliver` there (in the app, a loop event through the proxy).
pub fn spawn_blocking_on<F>(
    future: F,
    deliver: impl FnOnce(F::Output) + Send + 'static,
) -> io::Result<()>
where
    F: Future + Send + 'static,
{
    thread::Builder::new()
        .name("file-picker".to_string())
        .spawn(move || deliver(block_on(future)))
        .map(|_| ())
}

pub mod theme;
pub mod widgets;

#[cfg(test)]
mod tests;
