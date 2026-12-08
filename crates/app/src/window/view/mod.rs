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

use anyhow::Result;
use babound_engine::MicStatus;
use egui::{
    Align, Atom, Button, CentralPanel, Checkbox, Color32, Event, FontId, Frame, Layout, Panel,
    RichText, ScrollArea, Slider, SliderClamping, TextEdit, TextStyle, ThemePreference, Ui, Vec2,
    Visuals,
};

use crate::config_edit::ConfigEdit;
use crate::controller::Invalidated;
use crate::hotkey_capture::HotkeyCapture;
use crate::hotkey_capture::{CaptureEffect, CaptureEnd, CaptureId, CaptureState, CaptureTarget};
use crate::install;
use crate::install::flow::InstallView;
use crate::mic_report::ProbeResult;
use crate::platform::{self, DeviceSetup, HotkeyKeys, HotkeyStyle};
use crate::presence::{MicToggle, Presence};
use crate::sound_list::SoundId;
use crate::tray::{Indicator, IndicatorState, mic_indicator};
use crate::window::audition::{AuditionSpawner, AuditionVolume, Auditions, ExitReport};
use crate::window::device_block::{
    self, BlockView, DOWNLOAD_LINK_TEXT, Line, MIC_ACCESS_DENIED_NOTE, Offer, PostInstallNote,
    VB_CABLE_URL,
};
use crate::window::keys::{self, KeyCapture, Mods};
use crate::window::layout::{
    COLUMN_GAP, Columns, MARGIN, ROW_HEIGHT, SCROLL_BAR_WIDTH, VolumeColumns, columns, elide_end,
    elide_middle, volume_columns,
};
use crate::window::model::{
    AUDIO_EXTENSIONS, Problem, REFUSED_TEXT, RowView, SLIDER_MAX, Snapshot, VolumeControl,
    WindowModel, percent_text,
};
use crate::window::report::{ReportPanel, ReportText};

/// The window's title, also its heading.
pub const TITLE: &str = "Sound-Babound";

/// The notice shown where global hotkeys cannot work.
pub const WAYLAND_NOTICE: &str = "Global hotkeys are not available in this Wayland session. \
     Play sounds from the tray menu or with the Play buttons.";

/// The volume panel's "Sounds" row.
const SOUNDS_LABEL: &str = "Sounds";

/// The "Sounds" row's tooltip.
const SOUNDS_TOOLTIP: &str = "The volume of every sound, on this computer and in the call, \
     the Play buttons included; your microphone does not change.";

/// The volume panel's "Sounds in call" row.
const CALL_SOUNDS_LABEL: &str = "Sounds in call";

/// The "Sounds in call" row's tooltip.
const CALL_SOUNDS_TOOLTIP: &str = "How loud the sounds are in the call, on top of Sounds; \
     what you hear on this computer does not change.";

/// The volume panel's "My mic in call" row.
const CALL_MIC_LABEL: &str = "My mic in call";

/// The "My mic in call" row's tooltip.
const CALL_MIC_TOOLTIP: &str = "How loud your microphone is in the call; \
     the sounds and what you hear on this computer do not change.";

/// The hotkey field's tooltip.
const HOTKEY_TOOLTIP: &str = "Click, then press the hotkey. Escape clears it; \
     clicking the field again or elsewhere cancels.";

/// The room the banner keeps for its Reload button, beside the path.
const RELOAD_WIDTH: f32 = 72.0;

/// The height the list (or the settings page) keeps under the banner, the
/// block and the note when they do not fit: about four rows.
const NOTICES_PAGE_RESERVE: f32 = 4.0 * ROW_HEIGHT;

/// The Play button's tooltip.
const PLAY_TOOLTIP: &str = "Plays the sound on this computer's default output only, \
     never into the call, at the Sounds volume.";

/// The "Mic to call" box.
const MIC_BOX_LABEL: &str = "Mic to call";

/// The "Mic to call" box's tooltip.
const MIC_BOX_TOOLTIP: &str = "Sends the sounds, and your microphone, into the call";

/// The indicator chip's tooltip.
const CHIP_TOOLTIP: &str = "Shows the full virtual mic report";

/// The settings view's heading, also the header's switch to it.
const SETTINGS: &str = "Settings";

/// The settings switch's tooltip.
const SETTINGS_TOOLTIP: &str = "Shows the settings; click again for the sound list";

/// The report panel before its first result.
const CHECKING: &str = "Checking…";

/// The broken-config banner's text.
const BROKEN_TEXT: &str =
    "The config file could not be loaded. Nothing can be changed until it loads.";

/// The banner's Reload button.
const RELOAD: &str = "Reload";

/// The message line's dismiss button.
const DISMISS_MARK: &str = "×";

/// The dismiss button's tooltip.
const DISMISS: &str = "Dismiss";

/// The "Add sound…" button.
const ADD_SOUND: &str = "Add sound…";

/// The "Add sound…" button's tooltip.
const ADD_SOUND_TOOLTIP: &str = "Adds an audio file (WAV, FLAC, OGG or MP3) as a new sound";

/// A row's Play button.
const PLAY: &str = "Play";

/// A row's Play button while it plays.
const STOP: &str = "Stop";

/// A row's remove button.
const REMOVE_MARK: &str = "×";

/// The remove button's tooltip.
const REMOVE_TOOLTIP: &str = "Removes this sound from the list";

/// The settings view's "Minimize to tray" box.
const MINIMIZE_LABEL: &str = "Minimize to tray";

/// The "Minimize to tray" box's tooltip.
const MINIMIZE_TOOLTIP: &str =
    "On: closing the window keeps the app running in the tray. Off: closing the window quits.";

/// The label of the Stop all hotkey field.
const STOP_ALL_LABEL: &str = "Stop all hotkey";

/// A hotkey field until its capture is armed.
const WAITING: &str = "Waiting…";

/// A hotkey field while its capture is armed.
const PRESS_A_KEY: &str = "Press a key…";

/// A hotkey field without a binding.
const NO_HOTKEY: &str = "None";

/// What the view needs from the shell: the committed state and the calls
/// that change it.
pub trait WindowHost {
    /// The controller's committed state.
    fn snapshot(&self) -> Snapshot<'_>;
    /// Saves and applies an edit (`Controller::edit`, plus whatever the
    /// shell refreshes after it, such as the tray menu).
    fn edit(&mut self, edit: ConfigEdit) -> Result<()>;
    /// Re-reads the config file (`Controller::reload`).
    fn reload(&mut self) -> Result<Invalidated>;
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewPlatform {
    /// How hotkeys are spelled.
    pub style: HotkeyStyle,
    /// Which of egui's two key names the hotkey field records.
    pub keys: HotkeyKeys,
    /// Whether global hotkeys work (false on Wayland: a notice says so).
    pub hotkeys_supported: bool,
    /// The report's advice for a virtual device that is not found.
    pub missing_hint: &'static str,
    /// How the user gets the virtual device (the missing-device block).
    pub setup: DeviceSetup,
    /// What the missing-device block offers on a platform that installs
    /// its device (VB-CABLE or the driver).
    pub offer: Offer,
}

impl ViewPlatform {
    /// The running platform's. `driver_payload` says whether the bundled
    /// driver matched its manifest at startup (macOS).
    pub fn current(driver_payload: bool) -> ViewPlatform {
        let setup = platform::virtual_device_setup();
        ViewPlatform {
            style: platform::hotkey_style(),
            keys: platform::hotkey_keys(),
            hotkeys_supported: platform::global_hotkeys_supported(),
            missing_hint: platform::virtual_device_missing_hint(),
            setup,
            offer: platform_offer(
                setup,
                Installable {
                    pack_embedded: install::embedded_pack().is_some(),
                    one_click_supported: platform::one_click_install_supported(),
                    driver_payload,
                    driver_backend: platform::driver_backend().is_some(),
                },
            ),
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
pub fn platform_offer(setup: DeviceSetup, can: Installable) -> Offer {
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
    /// The "Mic to call" box in the last frame: where it was and whether it
    /// was enabled, so tests can click it.
    #[cfg(test)]
    last_mic_box: Option<(egui::Rect, bool)>,
    /// Where the last frame drew the indicator chip.
    #[cfg(test)]
    last_chip: Option<egui::Rect>,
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
    last_install_button_text: Option<&'static str>,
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
}

/// A volume slider as a frame drew it, for the tests.
#[cfg(test)]
#[derive(Debug, Clone, Copy)]
struct SliderRecord {
    control: VolumeControl,
    rect: egui::Rect,
    enabled: bool,
    id: egui::Id,
}

impl<S: AuditionSpawner> WindowView<S> {
    /// The view of `host`'s committed state. Only reads.
    pub fn new(host: &impl WindowHost, auditions: Auditions<S>, platform: ViewPlatform) -> Self {
        WindowView {
            model: WindowModel::new(host.snapshot(), platform.style),
            capture: HotkeyCapture::new(),
            auditions,
            report: ReportPanel::new(platform.missing_hint),
            platform,
            page: Page::List,
            message: None,
            volume_draft: None,
            generation: 0,
            picker_open: false,
            last_columns: None,
            #[cfg(test)]
            last_mic_box: None,
            #[cfg(test)]
            last_chip: None,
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
            last_sliders: Vec::new(),
            #[cfg(test)]
            last_readouts: Vec::new(),
            #[cfg(test)]
            last_list_offset: 0.0,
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
        if let Some(message) = self.auditions.exited(id, report) {
            self.message = Some(message);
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
            Err(message) => self.message = Some(message),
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

        let mut intents = Vec::new();
        let status = host.mic_status();
        let presence = host.presence();
        let toggle = self.model.mic_toggle(presence);
        let install = host.install_state();
        let block = device_block::block(
            &host.snapshot().map.mic().target(),
            presence,
            self.platform.setup,
            self.platform.offer,
            device_block::activity(&install.state),
        );
        let note = host.note();
        let _header = Panel::top("header")
            .frame(Frame::side_top_panel(ui.style()).inner_margin(MARGIN))
            .show(ui, |ui| self.header(ui, &status, toggle, &mut intents));
        #[cfg(test)]
        {
            self.last_header = Some(_header.response.rect);
            self.last_sliders.clear();
            self.last_readouts.clear();
        }
        // The volumes sit under the header, above the central panel, so
        // they never scroll and never overlap the block, the note or the
        // list.
        if self.page == Page::List {
            Panel::top("volume")
                .frame(
                    Frame::side_top_panel(ui.style())
                        .inner_margin(egui::Margin::symmetric(MARGIN as i8, (MARGIN / 2.0) as i8)),
                )
                .show(ui, |ui| self.volumes(ui, &mut intents));
        }
        if self.message.is_some() {
            Panel::bottom("message")
                .frame(Frame::side_top_panel(ui.style()).inner_margin(MARGIN))
                .show(ui, |ui| self.message_line(ui, &mut intents));
        }
        CentralPanel::default()
            .frame(Frame::central_panel(ui.style()).inner_margin(MARGIN))
            .show(ui, |ui| {
                // The banner, the block and the note scroll in an area of
                // their own, capped so the page under them keeps at least
                // `NOTICES_PAGE_RESERVE` (or half the height): in a short
                // window the install button, the note's Dismiss and the
                // list all stay reachable under the volume panel.
                #[cfg(test)]
                {
                    self.last_notices_rect = None;
                }
                if self.model.banner().is_some() || block.is_some() || note.is_some() {
                    let height = ui.available_height();
                    let cap = (height - NOTICES_PAGE_RESERVE).max(height / 2.0);
                    let _notices = ScrollArea::vertical()
                        .id_salt("notices")
                        .max_height(cap)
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
                } else {
                    self.device_block(ui, None, &install, presence, &mut intents);
                    self.install_note(ui, None, &mut intents);
                }
                match self.page {
                    Page::List => self.list(ui, &mut intents),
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
                    Err(message) => self.message = Some(message),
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
                        self.message = Some(format!("{err:#}"));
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
            Err(err) => self.message = Some(format!("{err:#}")),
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
    /// The chip's status dot is painted as a circle, not drawn as a glyph:
    /// the shipped fonts have no "●".
    ///
    /// The mic box is disabled while the config is broken, and while it is
    /// unticked and `toggle` refuses turning the mic on (the virtual device
    /// is absent), with the reason on hover. A ticked box can always be
    /// unticked.
    fn header(
        &mut self,
        ui: &mut Ui,
        status: &MicStatus,
        toggle: MicToggle,
        intents: &mut Vec<Intent>,
    ) {
        let enabled = self.model.mic_enabled();
        let indicator = mic_indicator(enabled, status);
        ui.horizontal(|ui| {
            ui.heading(TITLE);
            ui.add_space(COLUMN_GAP);
            let mut on = enabled;
            let box_enabled = self.model.editable() && toggle.allowed;
            let mut mic_box = ui
                .add_enabled(box_enabled, Checkbox::new(&mut on, MIC_BOX_LABEL))
                .on_hover_text(MIC_BOX_TOOLTIP);
            if let Some(reason) = toggle.refusal {
                mic_box = mic_box.on_disabled_hover_text(reason);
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
            let color = indicator_color(ui.visuals(), indicator.state);
            // The dot is a painted circle, not a glyph: no shipped font is
            // needed for it.
            let dot = Atom::paint(Vec2::splat(CHIP_DOT_SIZE), move |ui, args| {
                ui.painter()
                    .circle_filled(args.rect.center(), CHIP_DOT_SIZE / 2.0, color);
            });
            let text = RichText::new(chip_text(&indicator)).color(color);
            let chip = ui
                .add(Button::selectable(self.report.is_open(), (dot, text)))
                .on_hover_text(CHIP_TOOLTIP);
            #[cfg(test)]
            {
                self.last_chip = Some(chip.rect);
            }
            if chip.clicked() {
                intents.push(Intent::ToggleReport);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .selectable_label(self.page == Page::Settings, SETTINGS)
                    .on_hover_text(SETTINGS_TOOLTIP)
                    .clicked()
                {
                    intents.push(Intent::SwitchPage);
                }
            });
        });
        if !self.platform.hotkeys_supported {
            ui.add_space(4.0);
            ui.colored_label(ui.visuals().warn_fg_color, WAYLAND_NOTICE);
        }
        if self.report.is_open() {
            ui.add_space(4.0);
            Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                match self.report.text() {
                    ReportText::Checking => {
                        ui.weak(CHECKING);
                    }
                    ReportText::Report(report) => {
                        ui.monospace(report.text.trim_end());
                    }
                }
            });
        }
    }

    /// The banner of a config file that did not load, with Reload.
    fn banner(&self, ui: &mut Ui, intents: &mut Vec<Intent>) {
        let Some(banner) = self.model.banner() else {
            return;
        };
        let error = ui.visuals().error_fg_color;
        Frame::group(ui.style())
            .stroke((1.0, error))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.colored_label(error, BROKEN_TEXT);
                ui.label(banner.error);
                ui.horizontal(|ui| {
                    // The path's start and its file name stay; the full
                    // path is the tooltip when it is cut.
                    let font = TextStyle::Body.resolve(ui.style());
                    let width = ui.available_width() - RELOAD_WIDTH - COLUMN_GAP;
                    let path = banner.path.display().to_string();
                    let elided = elide_middle(&path, width.max(0.0), measure(ui.ctx(), &font));
                    let label = ui.weak(elided.text);
                    if let Some(full) = elided.tooltip {
                        label.on_hover_text(full);
                    }
                    if ui.button(RELOAD).clicked() {
                        intents.push(Intent::Reload);
                    }
                });
            });
        ui.add_space(COLUMN_GAP);
    }

    /// The missing-device block, above the list and the settings page: what
    /// is missing and why, and the platform's way to get it, with where an
    /// install from the window stands above its button.
    fn device_block(
        &mut self,
        ui: &mut Ui,
        block: Option<BlockView>,
        install: &InstallView,
        presence: Presence,
        intents: &mut Vec<Intent>,
    ) {
        #[cfg(test)]
        {
            self.last_block_rect = None;
            self.last_block = None;
            self.last_block_links.clear();
            self.last_install_button = None;
            self.last_install_button_text = None;
            self.last_install_lines.clear();
        }
        let Some(block) = block else {
            return;
        };
        #[cfg(test)]
        {
            self.last_block = Some(block.clone());
        }
        let warn = ui.visuals().warn_fg_color;
        let _frame = Frame::group(ui.style()).stroke((1.0, warn)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            for (index, line) in block.lines().iter().enumerate() {
                match line {
                    // The first line says what is missing.
                    Line::Text(text) if index == 0 => {
                        ui.colored_label(warn, text);
                    }
                    Line::Text(text) => {
                        ui.label(text);
                    }
                    // The link on its own line, so it never wraps.
                    Line::TextWithLink { text, link, url } => {
                        ui.label(*text);
                        let response = ui.link(*link).on_hover_text(*url);
                        #[cfg(test)]
                        self.last_block_links.push((*url, response.rect));
                        if response.clicked() {
                            intents.push(Intent::OpenUrl(url));
                        }
                    }
                }
            }
            // An install's status shows in any block: the target may have
            // changed while its setup still runs.
            let lines = device_block::install_lines(install);
            for line in &lines.lines {
                if line.problem {
                    ui.colored_label(ui.visuals().error_fg_color, &line.text);
                } else {
                    ui.label(&line.text);
                }
                #[cfg(test)]
                self.last_install_lines.push(line.text.clone());
            }
            match block.offer() {
                Some(Offer::Button) => {
                    let text = device_block::install_button_text(self.platform.setup);
                    let enabled = lines.button_enabled
                        && device_block::startable(self.platform.setup, presence);
                    let response = ui.add_enabled(enabled, Button::new(text));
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
                    let response = ui.link(DOWNLOAD_LINK_TEXT).on_hover_text(VB_CABLE_URL);
                    #[cfg(test)]
                    self.last_block_links.push((VB_CABLE_URL, response.rect));
                    if response.clicked() {
                        intents.push(Intent::OpenUrl(VB_CABLE_URL));
                    }
                }
                None => {}
            }
        });
        #[cfg(test)]
        {
            self.last_block_rect = Some(_frame.response.rect);
        }
        ui.add_space(COLUMN_GAP);
    }

    /// The post-install note: how to use the installed device, with a
    /// Dismiss button, a denied microphone access and a failed auto-enable
    /// each on its own line under it.
    fn install_note(
        &mut self,
        ui: &mut Ui,
        note: Option<PostInstallNote>,
        intents: &mut Vec<Intent>,
    ) {
        #[cfg(test)]
        {
            self.last_note = None;
            self.last_note_rect = None;
        }
        let Some(note) = note else {
            return;
        };
        let _frame = Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let text = device_block::note_text(self.platform.setup);
            ui.label(text);
            let denied = note.capture_denied.then_some(MIC_ACCESS_DENIED_NOTE);
            if let Some(denied) = denied {
                ui.colored_label(ui.visuals().warn_fg_color, denied);
            }
            let failed = note
                .enable_error
                .as_deref()
                .map(device_block::enable_failed_text);
            if let Some(text) = &failed {
                ui.colored_label(ui.visuals().error_fg_color, text);
            }
            let response = ui.button(DISMISS);
            #[cfg(test)]
            {
                let lines = std::iter::once(text.to_owned())
                    .chain(denied.map(str::to_owned))
                    .chain(failed)
                    .collect();
                self.last_note = Some((lines, response.rect));
            }
            if response.clicked() {
                intents.push(Intent::DismissNote);
            }
        });
        #[cfg(test)]
        {
            self.last_note_rect = Some(_frame.response.rect);
        }
        ui.add_space(COLUMN_GAP);
    }

    /// The last error, with a button to dismiss it.
    fn message_line(&self, ui: &mut Ui, intents: &mut Vec<Intent>) {
        let Some(message) = &self.message else {
            return;
        };
        ui.horizontal(|ui| {
            if ui
                .small_button(DISMISS_MARK)
                .on_hover_text(DISMISS)
                .clicked()
            {
                intents.push(Intent::DismissMessage);
            }
            ui.colored_label(ui.visuals().error_fg_color, message);
        });
    }

    /// The sound list and "Add sound…".
    fn list(&mut self, ui: &mut Ui, intents: &mut Vec<Intent>) {
        let width = (ui.available_width() - SCROLL_BAR_WIDTH).max(0.0);
        let columns = columns(width);
        self.last_columns = Some(columns);
        let rows = self.model.rows();
        let _output = ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = COLUMN_GAP;
                for row in &rows {
                    self.row(ui, row, columns, intents);
                }
                ui.add_space(COLUMN_GAP);
                if ui
                    .add_enabled(
                        self.model.editable() && !self.picker_open,
                        Button::new(ADD_SOUND),
                    )
                    .on_hover_text(ADD_SOUND_TOOLTIP)
                    .clicked()
                {
                    intents.push(Intent::AddSound);
                }
            });
        #[cfg(test)]
        {
            self.last_list_offset = _output.state.clamped_offset().y;
            self.last_list_rect = Some(_output.inner_rect);
        }
    }

    /// One row: name, Play/Stop, the hotkey field and remove, then its
    /// problems.
    fn row(&self, ui: &mut Ui, row: &RowView, columns: Columns, intents: &mut Vec<Intent>) {
        ui.horizontal(|ui| {
            cell(ui, columns.name, |ui| {
                if row.name_editable {
                    let mut text = row.name.clone();
                    let response =
                        ui.add(TextEdit::singleline(&mut text).desired_width(columns.name));
                    if response.changed() {
                        intents.push(Intent::SetName(row.id, text));
                    }
                    if response.lost_focus() {
                        intents.push(Intent::CommitName(row.id));
                    }
                } else {
                    let font = TextStyle::Body.resolve(ui.style());
                    let elided = elide_end(&row.name, columns.name, measure(ui.ctx(), &font));
                    let response = ui.label(elided.text);
                    if let Some(full) = elided.tooltip {
                        response.on_hover_text(full);
                    }
                }
            });
            cell(ui, columns.play, |ui| {
                let playing = self.auditions.playing() == Some(row.id);
                let button = Button::new(if playing { STOP } else { PLAY })
                    .min_size(Vec2::new(columns.play, 0.0));
                let response = ui.add_enabled(row.playable.is_ok(), button);
                let response = match &row.playable {
                    Ok(()) => response.on_hover_text(PLAY_TOOLTIP),
                    Err(reason) => response.on_disabled_hover_text(reason),
                };
                if response.clicked() {
                    intents.push(Intent::Audition(row.id));
                }
            });
            cell(ui, columns.hotkey, |ui| {
                let target = CaptureTarget::Sound(row.id);
                if self.hotkey_field(
                    ui,
                    target,
                    &row.hotkey_label,
                    row.hotkey_draft,
                    columns.hotkey,
                ) {
                    intents.push(Intent::Capture(target));
                }
            });
            cell(ui, columns.remove, |ui| {
                if row.removable
                    && ui
                        .add(Button::new(REMOVE_MARK).min_size(Vec2::new(columns.remove, 0.0)))
                        .on_hover_text(REMOVE_TOOLTIP)
                        .clicked()
                {
                    intents.push(Intent::Remove(row.id));
                }
            });
        });
        for problem in &row.problems {
            ui.colored_label(ui.visuals().error_fg_color, self.model.describe(problem));
        }
        if row.refused {
            ui.colored_label(ui.visuals().warn_fg_color, REFUSED_TEXT);
        }
    }

    /// The settings view.
    fn settings(&self, ui: &mut Ui, intents: &mut Vec<Intent>) {
        let editable = self.model.editable();
        ui.spacing_mut().item_spacing.y = 10.0;
        ui.heading(SETTINGS);

        let mut minimize = self.model.minimize_to_tray();
        if ui
            .add_enabled(editable, Checkbox::new(&mut minimize, MINIMIZE_LABEL))
            .on_hover_text(MINIMIZE_TOOLTIP)
            .changed()
            && let Some(edit) = self.model.set_minimize_to_tray(minimize)
        {
            intents.push(Intent::Edit(edit));
        }

        let stop_all = self.model.stop_all();
        ui.horizontal(|ui| {
            ui.label(STOP_ALL_LABEL);
            if self.hotkey_field(
                ui,
                CaptureTarget::StopAll,
                &stop_all.hotkey_label,
                stop_all.hotkey_draft,
                crate::window::layout::HOTKEY_WIDTH,
            ) {
                intents.push(Intent::Capture(CaptureTarget::StopAll));
            }
        });
        if let Some(problem) = stop_all.problem {
            let text = self.model.describe(&Problem::Hotkey(problem));
            ui.colored_label(ui.visuals().error_fg_color, text);
        }
        if stop_all.refused {
            ui.colored_label(ui.visuals().warn_fg_color, REFUSED_TEXT);
        }
    }

    /// The volume panel: the Sounds row, a separator, the weak "Mic to
    /// call" caption, then the two call rows. While the mic is off the call
    /// rows' labels and readouts are weak, but their sliders stay enabled;
    /// every slider is disabled while the config is broken.
    fn volumes(&mut self, ui: &mut Ui, intents: &mut Vec<Intent>) {
        Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let columns = volume_columns(ui.available_width());
            ui.spacing_mut().item_spacing.x = COLUMN_GAP;
            self.volume_row(ui, VolumeControl::Sounds, columns, false, intents);
            ui.separator();
            ui.label(RichText::new(MIC_BOX_LABEL).small().weak());
            let weak = !self.model.mic_enabled();
            for control in [VolumeControl::CallSounds, VolumeControl::CallMic] {
                self.volume_row(ui, control, columns, weak, intents);
            }
        });
    }

    /// One volume row: the label, the slider and the percent readout (the
    /// committed gain, or the draft while the slider is dragged).
    fn volume_row(
        &mut self,
        ui: &mut Ui,
        control: VolumeControl,
        columns: VolumeColumns,
        weak: bool,
        intents: &mut Vec<Intent>,
    ) {
        let (label, tooltip) = volume_texts(control);
        let volume = self.model.volume(control);
        let draft = self
            .volume_draft
            .filter(|(drafted, _)| *drafted == control)
            .map(|(_, position)| position);
        let readout = match draft {
            Some(position) => percent_text(position),
            None => volume.text,
        };
        let styled = |text: &str| {
            let text = RichText::new(text);
            if weak { text.weak() } else { text }
        };
        let editable = self.model.editable();
        ui.horizontal(|ui| {
            cell(ui, columns.label, |ui| {
                ui.label(styled(label)).on_hover_text(tooltip);
            });
            cell(ui, columns.slider, |ui| {
                ui.spacing_mut().slider_width = columns.slider;
                let mut position = draft.unwrap_or(volume.position);
                // `Edits`: egui's default re-stores the value snapped to
                // the step on every frame, which reports a change for a
                // committed gain off the 0.01 grid (0.105) with no input.
                let slider = Slider::new(&mut position, 0.0..=SLIDER_MAX)
                    .step_by(0.01)
                    .clamping(SliderClamping::Edits)
                    .show_value(false);
                let response = ui.add_enabled(editable, slider).on_hover_text(tooltip);
                #[cfg(test)]
                self.last_sliders.push(SliderRecord {
                    control,
                    rect: response.rect,
                    enabled: response.enabled(),
                    id: response.id,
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
                Vec2::new(columns.percent, ROW_HEIGHT),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.set_width(columns.percent);
                    ui.label(styled(&readout));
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
        draft: bool,
        width: f32,
    ) -> bool {
        let state = self.capture.state();
        let text = match state {
            CaptureState::Requested { target: t, .. } if t == target => {
                RichText::new(WAITING).weak()
            }
            CaptureState::Armed { target: t } if t == target => RichText::new(PRESS_A_KEY),
            _ if label.is_empty() => RichText::new(NO_HOTKEY).weak(),
            _ => {
                let font = TextStyle::Button.resolve(ui.style());
                let inner = width - 2.0 * ui.spacing().button_padding.x;
                let elided = elide_end(label, inner, measure(ui.ctx(), &font));
                let text = RichText::new(elided.text);
                if draft {
                    text.italics().color(ui.visuals().error_fg_color)
                } else {
                    text
                }
            }
        };
        let capturing = self.capture.target() == Some(target);
        // While the config is broken nothing can be saved, so nothing is
        // captured either.
        ui.add_enabled(
            self.model.editable(),
            Button::new(text)
                .selected(capturing)
                .min_size(Vec2::new(width, 0.0)),
        )
        .on_hover_text(HOTKEY_TOOLTIP)
        .clicked()
    }
}

/// Sets up the context's look: the system theme, and the spacing and type
/// sizes the layout assumes. Call once per context.
pub fn setup_context(ctx: &egui::Context) {
    ctx.set_theme(ThemePreference::System);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = Vec2::new(COLUMN_GAP, 6.0);
        style.spacing.button_padding = Vec2::new(8.0, 4.0);
        style.spacing.interact_size.y = ROW_HEIGHT - 6.0;
        let sizes = [
            (TextStyle::Heading, FontId::proportional(20.0)),
            (TextStyle::Body, FontId::proportional(14.0)),
            (TextStyle::Button, FontId::proportional(14.0)),
            (TextStyle::Monospace, FontId::monospace(12.5)),
            (TextStyle::Small, FontId::proportional(11.0)),
        ];
        for (style_name, font) in sizes {
            style.text_styles.insert(style_name, font);
        }
    });
}

/// The label and the tooltip of `control`'s row. Pure.
fn volume_texts(control: VolumeControl) -> (&'static str, &'static str) {
    match control {
        VolumeControl::Sounds => (SOUNDS_LABEL, SOUNDS_TOOLTIP),
        VolumeControl::CallSounds => (CALL_SOUNDS_LABEL, CALL_SOUNDS_TOOLTIP),
        VolumeControl::CallMic => (CALL_MIC_LABEL, CALL_MIC_TOOLTIP),
    }
}

/// The diameter of the indicator chip's status dot, in points.
const CHIP_DOT_SIZE: f32 = 9.0;

/// The indicator chip's text, beside its painted dot. Pure.
pub fn chip_text(indicator: &Indicator) -> &str {
    &indicator.text
}

/// The indicator chip's color (its dot and its text) for `state`.
fn indicator_color(visuals: &Visuals, state: IndicatorState) -> Color32 {
    match state {
        IndicatorState::Off => visuals.weak_text_color(),
        IndicatorState::Starting => visuals.warn_fg_color,
        IndicatorState::On => Color32::from_rgb(0x2e, 0xa0, 0x43),
        IndicatorState::Problem => visuals.error_fg_color,
    }
}

/// A fixed-width cell of a row, its content centered vertically.
fn cell(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, ROW_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_width(width);
            add(ui);
        },
    );
}

/// Measures text in `font`, for the elision helpers.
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

/// The "Add sound…" picker: one audio file. The shell sets the window as
/// its parent and creates its future on the loop thread.
pub fn audio_file_dialog() -> rfd::AsyncFileDialog {
    rfd::AsyncFileDialog::new()
        .set_title("Add sound")
        .add_filter("Audio", AUDIO_EXTENSIONS)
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

#[cfg(test)]
mod tests;
