//! The main window's egui view.
//!
//! Only this file (and the painter) knows egui. The view draws the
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
mod tests {
    use std::collections::HashSet;
    use std::ffi::OsStr;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    use babound_engine::{BuildErrorKind, CaptureStatus};
    use egui::FontFamily;

    use super::*;
    use crate::actions::Soundboard;
    use crate::config::{self, BUILTIN_SOUNDS};
    use crate::config_edit::EntryTarget;
    use crate::controller::{ConfigState, Revision};
    use crate::hotkey_capture::{hotkey_label, hotkey_label_of};
    use crate::hotkeys;
    use crate::install::driver_flow::{
        Cleanup, DriverEvent, DriverFlow, DriverStep, RestartRequest,
    };
    use crate::install::flow::{
        InstallFlow, InstallState, OfferNote, SETUP_SLOW_AFTER, Unconfirmed,
    };
    use crate::install::runner::{InstallEvent, Step};
    use crate::presence::MIC_ON_REFUSAL;
    use crate::sound_list::ListChange;
    use crate::window::audition::RunningAudition;
    use crate::window::device_block::{
        DRIVER_INSTALL_BUTTON, DRIVER_NOTE_TEXT, INSTALL_BUTTON, InstallActivity, NOTE_TEXT,
    };
    use crate::window::keys::{UNSUPPORTED_UI_KEYS, config_key_name};
    use crate::window::layout::{
        DEFAULT_SIZE, MIN_SIZE, PERCENT_WIDTH, Size, VOLUME_LABEL_WIDTH, list_width,
    };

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

    /// Records the auditions it starts; nothing is played.
    #[derive(Default)]
    struct FakeSpawner {
        spawned: Vec<(u64, String)>,
        /// The volume of every spawn, in order.
        volumes: Vec<AuditionVolume>,
    }

    impl AuditionSpawner for FakeSpawner {
        fn spawn(
            &mut self,
            id: u64,
            target: &OsStr,
            volume: AuditionVolume,
        ) -> Result<Box<dyn RunningAudition>> {
            self.spawned
                .push((id, target.to_string_lossy().into_owned()));
            self.volumes.push(volume);
            Ok(Box::new(Killed))
        }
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
        /// What the next `edit` does: fail with this text, or commit this
        /// config text with this list change. `None`: commit nothing new.
        next_edit: Option<Result<(String, ListChange), String>>,
        /// What the next `reload` does: install this config text with fresh
        /// ids, or fail and leave the config broken with this error.
        /// `None`: succeed without a change.
        next_reload: Option<Result<String, String>>,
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

        fn edit(&mut self, edit: ConfigEdit) -> Result<()> {
            self.edits.push(edit);
            match self.next_edit.take() {
                None => Ok(()),
                Some(Err(error)) => Err(anyhow::anyhow!(error)),
                Some(Ok((text, change))) => {
                    let raw = config::parse(&text).unwrap();
                    self.board.rebuild(&raw, Path::new("/cfg"), change);
                    self.state = ConfigState::Ok(Revision { number: 2, raw });
                    Ok(())
                }
            }
        }

        fn reload(&mut self) -> Result<Invalidated> {
            match self.next_reload.take() {
                None => Ok(Invalidated),
                Some(Err(error)) => {
                    self.state = ConfigState::Broken {
                        error: error.clone(),
                        path: PathBuf::from("/cfg/config.toml"),
                    };
                    Err(anyhow::anyhow!(error))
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
        missing_hint: "install the cable",
        setup: DeviceSetup::VbCable,
        offer: Offer::Button,
    };

    /// The macOS platform with an installable driver.
    const DRIVER_PLATFORM: ViewPlatform = ViewPlatform {
        style: HotkeyStyle::Symbols,
        keys: HotkeyKeys::Position,
        hotkeys_supported: true,
        missing_hint: "install the driver",
        setup: DeviceSetup::Driver {
            hint: "install the Sound-Babound Mic driver",
        },
        offer: Offer::Button,
    };

    fn view(host: &FakeHost) -> WindowView<FakeSpawner> {
        view_on(host, PLATFORM)
    }

    #[test]
    fn the_driver_button_needs_a_payload_and_a_backend() {
        let driver = DeviceSetup::Driver { hint: "hint" };
        let all = Installable {
            pack_embedded: true,
            one_click_supported: true,
            driver_payload: true,
            driver_backend: true,
        };
        assert_eq!(platform_offer(driver, all), Offer::Button);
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
            assert_eq!(platform_offer(driver, can), Offer::Link, "{can:?}");
        }
        // The VB-CABLE pack and setup do not make a driver installable.
        let vbcable_only = Installable {
            pack_embedded: true,
            one_click_supported: true,
            ..Installable::default()
        };
        assert_eq!(platform_offer(driver, vbcable_only), Offer::Link);
    }

    #[test]
    fn the_vbcable_button_ignores_the_driver() {
        let all = Installable {
            pack_embedded: true,
            one_click_supported: true,
            driver_payload: true,
            driver_backend: true,
        };
        assert_eq!(platform_offer(DeviceSetup::VbCable, all), Offer::Button);
        let driver_only = Installable {
            driver_payload: true,
            driver_backend: true,
            ..Installable::default()
        };
        for setup in [DeviceSetup::VbCable, DeviceSetup::Hint("hint")] {
            assert_eq!(platform_offer(setup, driver_only), Offer::Link, "{setup:?}");
        }
        assert_eq!(
            platform_offer(
                DeviceSetup::VbCable,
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
        let ctx = egui::Context::default();
        setup_context(&ctx);
        let mut host = FakeHost::of(config::DEFAULT_CONFIG);
        let mut view = view(&host);
        // Two frames: the first one lays the panels out.
        frame(&ctx, &mut view, &mut host, Vec::new());
        frame(&ctx, &mut view, &mut host, Vec::new());

        let columns = view.last_columns.unwrap();
        let expected = columns_at(DEFAULT_SIZE.width);
        assert!(
            (columns.name - expected.name).abs() < 1.0,
            "name column {} in the view, {} from the layout",
            columns.name,
            expected.name
        );
        let font = ctx.global_style().text_styles[&TextStyle::Body].clone();
        let listed: Vec<_> = config::listed_builtins().iter().collect();
        assert_eq!(listed.len(), 12);
        for entry in listed {
            let elided = elide_end(entry.label, columns.name, measure(&ctx, &font));
            assert_eq!(elided.tooltip, None, "{} is elided", entry.label);
        }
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
    fn mic_view(
        text: &str,
        presence: Presence,
    ) -> (egui::Context, WindowView<FakeSpawner>, FakeHost) {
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
        host.next_edit = Some(Err(crate::presence::MIC_ON_REFUSAL.to_owned()));
        view.carry_out(Intent::Edit(ConfigEdit::SetMicEnabled(true)), &mut host);
        assert_eq!(
            view.message.as_deref(),
            Some(crate::presence::MIC_ON_REFUSAL)
        );
    }

    fn columns_at(window_width: f32) -> Columns {
        columns(list_width(window_width))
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
        host.next_edit = Some(Err("disk full".to_string()));
        view.carry_out(Intent::VolumeCommit(VolumeControl::Sounds, 0.75), &mut host);
        assert_eq!(view.message.as_deref(), Some("disk full"));

        view.carry_out(Intent::VolumeCommit(VolumeControl::Sounds, 0.25), &mut host);
        assert_eq!(view.message, None);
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
        assert_eq!(view.message.as_deref(), Some("bad toml"));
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

    /// Where the handle of a slider drawn in `rect` sits at `position`:
    /// egui insets the handle's range by its radius (the rect's height
    /// / 2.5), times the aspect ratio of a rectangular handle.
    fn handle_at(rect: egui::Rect, position: f32) -> egui::Pos2 {
        let radius = rect.height() / 2.5;
        let inset = match egui::Style::default().visuals.handle_shape {
            egui::style::HandleShape::Circle => radius,
            egui::style::HandleShape::Rect { aspect_ratio } => radius * aspect_ratio,
        };
        let (left, right) = (rect.left() + inset, rect.right() - inset);
        egui::pos2(
            left + (right - left) * position / SLIDER_MAX,
            rect.center().y,
        )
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
        for control in CONTROLS {
            let (label, _) = volume_texts(control);
            assert!(
                width(label) <= VOLUME_LABEL_WIDTH,
                "{label} is {} wide",
                width(label)
            );
        }
        assert!(width("400%") <= PERCENT_WIDTH, "400% is {}", width("400%"));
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
            let window = egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(MIN_SIZE.width, MIN_SIZE.height),
            );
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

            let before: Vec<egui::Rect> =
                view.last_sliders.iter().map(|record| record.rect).collect();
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
            let after: Vec<egui::Rect> =
                view.last_sliders.iter().map(|record| record.rect).collect();
            assert_eq!(before, after, "block {with_block}");
        }
    }

    /// At the minimum size the block and the note do not fit under the
    /// volume panel: they scroll in their own area, so the list keeps its
    /// room and the install button and the note's Dismiss can each be
    /// scrolled fully into view.
    #[test]
    fn the_block_and_the_note_stay_reachable_at_the_minimum_size() {
        let mut host = FakeHost::of(VOLUMES);
        host.presence = Presence::Absent;
        host.note = Some(PostInstallNote::default());
        let ctx = egui::Context::default();
        setup_context(&ctx);
        let mut view = view(&host);
        for _ in 0..2 {
            frame_sized(&ctx, &mut view, &mut host, MIN_SIZE, Vec::new());
        }
        let window =
            egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(MIN_SIZE.width, MIN_SIZE.height));
        let notices = view.last_notices_rect.expect("the notices were drawn");
        assert!(window.contains_rect(notices), "notices at {notices:?}");
        let list = view.last_list_rect.expect("the list was drawn");
        assert!(
            list.height() >= 2.0 * ROW_HEIGHT && window.contains_rect(list),
            "list at {list:?}"
        );
        assert!(!notices.intersects(list.shrink(1.0)));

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
        assert!(button_seen, "the install button came into view");
        assert!(dismiss_seen, "the note's Dismiss came into view");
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
        let active = |capture| MicStatus::Active {
            device: "Cable".to_string(),
            capture,
        };
        let mut statuses = vec![
            MicStatus::Off,
            MicStatus::Starting,
            MicStatus::NotFound("Cable".to_string()),
            MicStatus::Failed("boom".to_string()),
            active(CaptureStatus::Running("Built-in".to_string())),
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
        let mut indicators: Vec<Indicator> = statuses
            .iter()
            .map(|status| mic_indicator(true, status))
            .collect();
        indicators.push(mic_indicator(false, &MicStatus::Off));
        indicators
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
            let text = chip_text(indicator);
            assert_eq!(text, indicator.text);
            assert!(!text.contains('●'), "{text:?} draws the dot as a glyph");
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
            TITLE,
            MIC_BOX_LABEL,
            MIC_BOX_TOOLTIP,
            MIC_ON_REFUSAL,
            CHIP_TOOLTIP,
            SETTINGS_TOOLTIP,
            SETTINGS,
            CHECKING,
            WAYLAND_NOTICE,
            BROKEN_TEXT,
            RELOAD,
            DISMISS_MARK,
            DISMISS,
            ADD_SOUND,
            ADD_SOUND_TOOLTIP,
            PLAY,
            STOP,
            PLAY_TOOLTIP,
            REMOVE_MARK,
            REMOVE_TOOLTIP,
            REFUSED_TEXT,
            MINIMIZE_LABEL,
            MINIMIZE_TOOLTIP,
            STOP_ALL_LABEL,
            SOUNDS_LABEL,
            SOUNDS_TOOLTIP,
            CALL_SOUNDS_LABEL,
            CALL_SOUNDS_TOOLTIP,
            CALL_MIC_LABEL,
            CALL_MIC_TOOLTIP,
            "350%",
            HOTKEY_TOOLTIP,
            WAITING,
            PRESS_A_KEY,
            NO_HOTKEY,
            INSTALL_BUTTON,
            DOWNLOAD_LINK_TEXT,
            NOTE_TEXT,
            device_block::RESTART_NEEDED,
            device_block::SETUP_SLOW,
            device_block::ALREADY_RUNNING,
            DRIVER_INSTALL_BUTTON,
            DRIVER_NOTE_TEXT,
            MIC_ACCESS_DENIED_NOTE,
            device_block::DRIVER_TEXT,
            device_block::DRIVER_APPROVAL,
            device_block::DRIVER_ENABLES,
            device_block::AUTHORIZING,
            device_block::CONFIRMING_RESTART,
            device_block::DETECTING_DRIVER,
            device_block::RESTART_FAILED_TEXT,
            device_block::REPLACEMENT_UNCONFIRMED_TEXT,
            device_block::DEVICE_NOT_DETECTED_TEXT,
            device_block::DENIED_TEXT,
            device_block::NOTHING_IN_PLACE_TEXT,
            device_block::DRIVER_NO_PRIVILEGES_TEXT,
        ];
        let mut strings: Vec<(String, FontFamily)> = proportional
            .iter()
            .map(|text| (text.to_string(), FontFamily::Proportional))
            .collect();
        for indicator in every_indicator() {
            strings.push((chip_text(&indicator).to_owned(), FontFamily::Proportional));
        }
        for label in every_hotkey_label() {
            strings.push((label, FontFamily::Proportional));
        }
        for state in every_install_state() {
            for line in device_block::install_lines(&InstallView {
                state,
                running: false,
            })
            .lines
            {
                strings.push((line.text, FontFamily::Proportional));
            }
        }
        strings.push((
            device_block::enable_failed_text("the config is read-only"),
            FontFamily::Proportional,
        ));
        for block in every_block() {
            for line in block.lines() {
                match line {
                    Line::Text(text) => strings.push((text.clone(), FontFamily::Proportional)),
                    Line::TextWithLink { text, link, url } => {
                        for text in [text, link, url] {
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
                note: OfferNote::Failed("VB-CABLE setup exited with code 1".to_owned()),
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
                note: OfferNote::Unknown("osascript exited with 1".to_owned()),
            },
            InstallState::Offer {
                note: OfferNote::NotCommitted("signature".to_owned()),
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

    /// Every variant of the missing-device block, with this platform's hint.
    fn every_block() -> Vec<BlockView> {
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
                setup,
                offer,
                InstallActivity::Idle,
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
        let (ctx, mut view, mut host) =
            block_view(config::DEFAULT_CONFIG, Presence::Absent, platform);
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
            setup: DeviceSetup::Hint("install the cable"),
            offer: Offer::Link,
            ..PLATFORM
        };
        let (_ctx, view, _host) = block_view(config::DEFAULT_CONFIG, Presence::Absent, platform);
        let block = view.last_block.clone().expect("the block was drawn");
        assert_eq!(block.offer(), None);
        assert_eq!(
            block.lines().last(),
            Some(&Line::Text("Install the cable.".to_string()))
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
                    device_block::AWAITING_APPROVAL,
                    device_block::DEVICE_SOFTWARE_NOTE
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
            let expected: Vec<String> = device_block::install_lines(&install)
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
        let expected: Vec<String> = device_block::install_lines(&host.install)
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
        assert_eq!(view.last_install_lines, [device_block::RESTART_NEEDED]);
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
        assert_eq!(view.last_install_lines, [device_block::ALREADY_RUNNING]);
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
    fn hide_and_reopen(
        ctx: &egui::Context,
        view: &mut WindowView<FakeSpawner>,
        host: &mut FakeHost,
    ) {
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
            assert_eq!(view.last_install_lines, [device_block::INSTALLING]);
            assert_eq!(button_enabled(&view), Some(false));

            assert!(flow_of(&mut host).tick(slow_at));
            redraw(&ctx, &mut view, &mut host);
            assert_eq!(view.last_install_lines, [device_block::SETUP_SLOW]);
            assert_eq!(button_enabled(&view), Some(false));

            // Hiding cancels nothing; the reopened window still warns.
            hide_and_reopen(&ctx, &mut view, &mut host);
            assert_eq!(view.last_install_lines, [device_block::SETUP_SLOW]);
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
            let expected: Vec<String> = device_block::install_lines(&flow_of(&mut host).view())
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
                    .any(|line| line == device_block::SETUP_SLOW),
                "{code}"
            );
            if code == 0 {
                assert_eq!(view.last_install_lines, [device_block::FINISHING]);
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
        assert_eq!(view.last_install_lines, [device_block::PREPARING]);
        assert_eq!(button_enabled(&view), Some(false));

        hide_and_reopen(&ctx, &mut view, &mut host);
        assert_eq!(view.last_install_lines, [device_block::PREPARING]);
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
                device_block::AWAITING_APPROVAL,
                device_block::DEVICE_SOFTWARE_NOTE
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
        assert_eq!(lines, [NOTE_TEXT]);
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
                enable: Some(Err("the config is read-only".to_owned())),
            },
            running: false,
        };
        host.note = Some(PostInstallNote {
            enable_error: Some("the config is read-only".to_owned()),
            ..Default::default()
        });
        let mut view = view(&host);
        frame(&ctx, &mut view, &mut host, Vec::new());
        let (lines, _) = view.last_note.clone().expect("the note was drawn");
        assert_eq!(
            lines,
            [
                NOTE_TEXT.to_owned(),
                device_block::enable_failed_text("the config is read-only"),
            ]
        );
        // Apart from the install's own result: no block, no failure line.
        assert_eq!(view.last_block, None);
        assert!(view.last_install_lines.is_empty());
        assert_eq!(view.message, None);
    }

    #[test]
    fn the_block_shows_above_the_settings_page_too() {
        let (ctx, mut view, mut host) =
            block_view(config::DEFAULT_CONFIG, Presence::Absent, PLATFORM);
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
        device_block::install_lines(install)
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
                .contains(&Line::Text(device_block::DRIVER_APPROVAL.to_owned()))
        );
        assert!(view.last_block_links.is_empty());
        assert_eq!(view.last_install_button_text, Some(DRIVER_INSTALL_BUTTON));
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
                "Install the Sound-Babound Mic driver.".to_string()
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
                    note: OfferNote::Unknown("osascript exited with 1".to_owned()),
                },
                false,
            ),
            (
                InstallState::Offer {
                    note: OfferNote::NotCommitted("signature".to_owned()),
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
            assert_eq!(view.last_install_button_text, Some(DRIVER_INSTALL_BUTTON));
        }
    }

    #[test]
    fn the_driver_failure_lines_are_drawn() {
        for (note, text) in [
            (
                OfferNote::NoPrivileges,
                device_block::DRIVER_NO_PRIVILEGES_TEXT.to_owned(),
            ),
            (OfferNote::Denied, device_block::DENIED_TEXT.to_owned()),
            (
                OfferNote::NotCommitted("copy".to_owned()),
                device_block::driver_failed_text("copy"),
            ),
            (
                OfferNote::Unknown("no result".to_owned()),
                device_block::commit_unknown_text("no result"),
            ),
            (
                OfferNote::NothingInPlace,
                device_block::NOTHING_IN_PLACE_TEXT.to_owned(),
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
        assert_eq!(view.last_install_lines, [device_block::AUTHORIZING]);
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
        assert_eq!(view.last_install_lines, [device_block::CONFIRMING_RESTART]);
        assert_eq!(button_enabled(&view), Some(false));

        flow_of(&mut host).event(step(DriverStep::ServerReplaced), t0);
        host.presence = Presence::Unknown;
        redraw(&ctx, &mut view, &mut host);
        assert!(view.last_block.is_some());
        assert_eq!(view.last_install_lines, [device_block::DETECTING_DRIVER]);
        assert_eq!(button_enabled(&view), Some(false));

        flow_of(&mut host).presence(Presence::Present, t0 + Duration::from_secs(1));
        host.presence = Presence::Present;
        host.note = Some(PostInstallNote::default());
        redraw(&ctx, &mut view, &mut host);
        assert_eq!(view.last_block, None);
        let (lines, _) = view.last_note.clone().expect("the note was drawn");
        assert_eq!(lines, [DRIVER_NOTE_TEXT]);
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
        assert_eq!(lines, [DRIVER_NOTE_TEXT, MIC_ACCESS_DENIED_NOTE]);
        assert_eq!(view.last_block, None);

        // With a failed auto-enable too, each on its own line.
        host.note = Some(PostInstallNote {
            capture_denied: true,
            enable_error: Some("the config is read-only".to_owned()),
        });
        redraw(&ctx, &mut view, &mut host);
        let (lines, rect) = view.last_note.clone().expect("the note was drawn");
        assert_eq!(
            lines,
            [
                DRIVER_NOTE_TEXT.to_owned(),
                MIC_ACCESS_DENIED_NOTE.to_owned(),
                device_block::enable_failed_text("the config is read-only"),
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
        assert_eq!(lines, [NOTE_TEXT, MIC_ACCESS_DENIED_NOTE]);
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

    /// The chip paints its dot as a filled circle in the indicator's color,
    /// at the chip's left, for every state.
    #[test]
    fn the_chip_paints_its_dot_as_a_circle_in_the_indicator_color() {
        let cases = [
            (false, MicStatus::Off, IndicatorState::Off),
            (true, MicStatus::Starting, IndicatorState::Starting),
            (
                true,
                MicStatus::Active {
                    device: "Cable".to_string(),
                    capture: CaptureStatus::Running("Built-in".to_string()),
                },
                IndicatorState::On,
            ),
            (
                true,
                MicStatus::NotFound("Cable".to_string()),
                IndicatorState::Problem,
            ),
        ];
        for (enabled, status, state) in cases {
            let text = if enabled {
                "[mic]\nenabled = true\n"
            } else {
                "[mic]\nenabled = false\n"
            };
            let ctx = egui::Context::default();
            setup_context(&ctx);
            let mut host = FakeHost::of(text);
            host.status = status;
            let mut view = view(&host);
            frame(&ctx, &mut view, &mut host, Vec::new());
            let mut output = ctx.run_ui(input(Vec::new()), |ui| view.ui(ui, &mut host));
            let shapes = std::mem::take(&mut output.shapes);
            output.drop_without_applying_deltas();

            let chip = view.last_chip.expect("the chip was drawn");
            let color = indicator_color(&ctx.global_style().visuals, state);
            let mut found = Vec::new();
            for clipped in &shapes {
                circles(&clipped.shape, &mut found);
            }
            let dot = found
                .iter()
                .find(|circle| circle.fill == color && chip.contains(circle.center))
                .unwrap_or_else(|| panic!("no {state:?} dot in the chip"));
            assert!((dot.radius - CHIP_DOT_SIZE / 2.0).abs() < 0.01);
            assert!(dot.center.x < chip.center().x, "the dot is at the left");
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
}
