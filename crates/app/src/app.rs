//! The app: one winit event loop owning the tray, the global hotkeys, the
//! engine and the main window.
//!
//! Everything runs on the main thread inside the loop. Menu clicks, hotkey
//! presses, the virtual mic worker's replies, show requests from later
//! launches, the capture's ack, the file picker's result, the report probes,
//! audition exits and egui's repaint requests are forwarded into it as
//! [`UserEvent`]s through an [`EventLoopProxy`], and so are the virtual
//! device's presence lookups and the install's steps (VB-CABLE on Windows,
//! the Sound-Babound Mic driver on macOS). What they do
//! is decided by [`actions`], the [`Controller`], [`WithVirtualMic`], the
//! window's [`WindowView`] and the pure [`lifecycle`](crate::lifecycle)
//! decisions.
//!
//! The window is created on start and on every show request, and destroyed
//! when it is hidden (closing it with "Minimize to tray" on); the loop, the
//! tray and the hotkeys keep running without it. Quit, Cmd+Q and closing
//! with "Minimize to tray" off all end in the one idempotent [`Shutdown`].

use std::fs::File;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use babound_engine::{Engine, MicStatus};
use global_hotkey::{GlobalHotKeyEvent, HotKeyState};
use tray_icon::menu::{MenuEvent, MenuId};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{UserAttentionType, Window, WindowAttributes, WindowId};

use crate::actions::{Action, AudioControl, MENU_OPEN};
use crate::config_edit::{ConfigEdit, EditFailure};
use crate::controller::{ConfigState, Controller, HotkeyGeneration, Hotkeys, Invalidated};
use crate::hotkey_capture::{CaptureEnd, CaptureId};
use crate::install::ElevationOwner;
use crate::install::driver::{DriverBackend, DriverPayload};
use crate::install::driver_flow::{DriverEvent, DriverFlow, DriverStep};
use crate::install::driver_runner;
use crate::install::fail::FailReason;
use crate::install::flow::{Effect, InstallFlow, InstallView};
use crate::install::manifest::verify_tree;
use crate::install::note::NoteStore;
use crate::install::runner::{self, InstallEvent, Step};
use crate::instance::{self, Election, Instance};
use crate::lang::Lang;
use crate::lifecycle::{
    CloseDecision, HideOps, HideSteps, OpenPlatform, Shutdown, ShutdownSteps, WindowOp,
    WindowState, close_decision, open_ops,
};
use crate::mic_report::{self, ProbeResult, ProbeWorker};
use crate::platform::DeviceSetup;
use crate::presence::{
    MicToggle, Presence, PresenceRequest, PresenceResult, PresenceTracker, PresenceWorker,
    mic_toggle, refuse_edit,
};
use crate::text::Text;
use crate::tray::{MicStatusLine, TrayHost, TrayModel, tray_mic_status};
use crate::virtual_mic::{DeviceReply, DeviceWorker, WithVirtualMic};
use crate::window::audition::{Auditions, ExitReport, ProcessAudition};
use crate::window::device_block::PostInstallNote;
use crate::window::layout::{DEFAULT_SIZE, MIN_SIZE};
use crate::window::model::Snapshot;
use crate::window::painter::WindowPainter;
use crate::window::view::{
    self, PickerResult, ViewPlatform, WindowHost, WindowView, setup_context,
};
use crate::{icon, install, paths, platform};

/// How often the mic status line is refreshed while the mic is enabled.
const MIC_POLL: Duration = Duration::from_secs(1);

/// How often a master or mic gain the engine rejected is sent again.
const GAIN_RETRY: Duration = Duration::from_millis(100);

/// The engine, with the virtual device the app creates itself on Linux,
/// which a worker thread creates and unloads.
type AppAudio = WithVirtualMic<Engine, DeviceWorker>;

/// Events forwarded into the event loop.
#[derive(Debug)]
pub enum UserEvent {
    /// A tray menu click.
    Menu(MenuId),
    /// A hotkey press, stamped with the suspension generation current when
    /// it was forwarded.
    HotKey { id: u32, generation: u64 },
    /// A reply from the virtual mic worker thread.
    Device(DeviceReply),
    /// A later launch asked to show the app, with its activation token.
    Show { token: Option<String> },
    /// The tray's "Open Sound-Babound" or a Dock click (macOS reopen).
    Open,
    /// The hotkeys are suspended for capture `id` (posted behind every
    /// hotkey event already queued).
    CaptureAck(CaptureId),
    /// The file picker came back.
    PickerResult(PickerResult),
    /// A report probe came back (boxed: the report is large).
    ProbeResult(Box<ProbeResult>),
    /// A virtual device presence lookup came back.
    Presence(PresenceResult),
    /// A step of a VB-CABLE install attempt (or of the startup cleanup).
    Install(InstallEvent),
    /// A step of a Sound-Babound Mic driver install attempt (macOS).
    DriverInstall(DriverEvent),
    /// An audition child exited: its report waits on the exits channel.
    AuditionExited,
    /// egui asked for a frame after `delay`.
    Repaint { delay: Duration },
}

/// Runs the app until it quits.
///
/// Startup: elect the single instance first (a later launch asks the
/// running one to show itself and returns), then build the event loop and
/// serve the instance endpoint with its proxy, create the default config if
/// missing, start the engine and the device worker, and start the
/// [`Controller`], which loads the board (the built-in default config if the
/// file does not load; the path is kept, so a fixed file can be reloaded)
/// and applies its master gain and mic settings. The tray, the hotkeys, the
/// reopen handler and the window come once the loop runs, in `resumed`.
pub fn run() -> Result<()> {
    let token = platform::launch_activation_token();
    let (guard, listener) = match instance::elect_here(token.as_deref())? {
        Election::Owner { guard, listener } => (guard, listener),
        Election::Delivered => {
            tracing::info!("Sound-Babound is already running; asked it to show itself");
            return Ok(());
        }
    };
    // The UI language, chosen once from the system's first preferred one.
    let lang = platform::system_language();

    let mut builder = EventLoop::<UserEvent>::with_user_event();
    platform::prepare_event_loop(&mut builder);
    let event_loop = builder.build().context("could not start the event loop")?;
    let proxy = event_loop.create_proxy();

    let show_proxy = proxy.clone();
    let instance = Instance::serve(guard, listener, std::process::id(), move |token| {
        show_proxy.send_event(UserEvent::Show { token }).is_ok()
    })?;

    // An earlier run may have left an install's files behind (or its setup
    // still runs): cleaned up, or reported as busy, off the loop.
    if let Some(os) = platform::installer_os() {
        let cleanup_proxy = proxy.clone();
        if let Err(err) = runner::cleanup_leftovers(os, move |event| {
            let _ = cleanup_proxy.send_event(UserEvent::Install(event));
        }) {
            tracing::warn!("cannot start the VB-CABLE cleanup thread: {err}");
        }
    }

    // The bundled Sound-Babound Mic driver (macOS), checked once here; the
    // install checks it again right before it asks for authorization.
    let driver_payload = match platform::driver_payload() {
        None => None,
        Some(Ok(payload)) => {
            tracing::info!(
                "the bundled Sound-Babound Mic driver matches its manifest: {}",
                payload.source.display()
            );
            Some(payload)
        }
        Some(Err(reason)) => {
            tracing::info!(
                "the Sound-Babound Mic driver cannot be installed from the app: {reason}"
            );
            None
        }
    };

    let config_path = match paths::ensure_default_config() {
        Ok(path) => Some(path),
        Err(err) => {
            tracing::warn!("{err:#}");
            None
        }
    };
    let engine = Engine::start().context("failed to start the audio engine")?;
    // Replies sent before the loop runs wait in its queue. A send fails
    // only once the loop has ended, when nothing is left to tell.
    let reply_proxy = proxy.clone();
    let worker = DeviceWorker::spawn(platform::create_virtual_mic, move |reply| {
        let _ = reply_proxy.send_event(UserEvent::Device(reply));
    })?;
    let controller = Controller::start(
        config_path,
        WithVirtualMic::new(engine, worker),
        platform::microphone_access,
    )?;
    forward_events(proxy.clone(), controller.hotkey_generation());

    let probe_proxy = proxy.clone();
    let probes = ProbeWorker::spawn(mic_report::status_check, move |result| {
        let _ = probe_proxy.send_event(UserEvent::ProbeResult(Box::new(result)));
    })
    .context("could not start the mic report thread")?;
    let presence_proxy = proxy.clone();
    let presence_worker = PresenceWorker::spawn(babound_engine::find_mic_sink, move |result| {
        let _ = presence_proxy.send_event(UserEvent::Presence(result));
    })
    .context("could not start the presence thread")?;
    let (exits, audition_exits) = mpsc::channel();
    let exit_proxy = Mutex::new(proxy.clone());
    let auditions = Auditions::new(ProcessAudition::new(
        exits,
        Arc::new(move || {
            if let Ok(proxy) = exit_proxy.lock() {
                let _ = proxy.send_event(UserEvent::AuditionExited);
            }
        }),
    ));

    let ctx = egui::Context::default();
    setup_context(&ctx);
    let repaint_proxy = Mutex::new(proxy.clone());
    ctx.set_request_repaint_callback(move |info| {
        if let Ok(proxy) = repaint_proxy.lock() {
            let _ = proxy.send_event(UserEvent::Repaint { delay: info.delay });
        }
    });

    let mut shell = Shell {
        controller,
        proxy,
        probes,
        presence: PresenceTracker::new(platform::detects_virtual_device()),
        presence_worker,
        install: InstallFlow::new(),
        driver: DriverFlow::new(),
        setup: platform::virtual_device_setup(),
        note: NoteStore::load(
            paths::ui_state_file()
                .map_err(|err| tracing::warn!("{err:#}"))
                .ok(),
        ),
        elevation_owner: ElevationOwner::new(),
        driver_payload,
        tray: None,
        lang,
        mic_line: MicStatusLine::new(&MicStatus::Off, platform::virtual_mic_not_found(), lang),
        last_mic_status: MicStatus::Off,
        tray_dirty: false,
        view_stale: false,
    };
    shell.sync_committed_mic();
    shell.last_mic_status = shell.mic_status();
    shell.mic_line = MicStatusLine::new(
        &shell.last_mic_status,
        platform::virtual_mic_not_found(),
        lang,
    );
    let view_platform = ViewPlatform::current(shell.driver_payload.is_some(), lang);
    let view = WindowView::new(&shell.host(None), auditions, view_platform);
    let mut app = App {
        shell,
        view,
        audition_exits,
        ctx,
        painter: None,
        next_mic_poll: None,
        next_gain_retry: None,
        repaint_at: None,
        instance: Some(instance),
        shutdown: Shutdown::new(),
        launch_token: token,
        started: false,
        attention_pending: false,
        platform: None,
    };
    event_loop
        .run_app(&mut app)
        .context("the event loop failed")
}

/// When the mic status is next due: `(refresh now, next deadline)`. Pure.
///
/// With the mic off there is no deadline, so the event loop just waits.
/// With it on, a missing or passed deadline means refresh now and wake again
/// in [`MIC_POLL`]; otherwise the deadline stands.
fn mic_poll(enabled: bool, next: Option<Instant>, now: Instant) -> (bool, Option<Instant>) {
    if !enabled {
        return (false, None);
    }
    match next {
        Some(deadline) if deadline > now => (false, Some(deadline)),
        _ => (true, Some(now + MIC_POLL)),
    }
}

/// When a master or mic gain the engine rejected is retried next: `None` with
/// nothing pending. Pure.
fn gain_retry_deadline(pending: bool, now: Instant) -> Option<Instant> {
    pending.then(|| now + GAIN_RETRY)
}

/// Whether the gain retry runs now: with no retry scheduled (a refusal not
/// retried yet), or once the scheduled one is due, so a retry runs at most
/// once per [`GAIN_RETRY`] however often the loop wakes. Pure.
fn gain_retry_due(scheduled: Option<Instant>, now: Instant) -> bool {
    scheduled.is_none_or(|deadline| now >= deadline)
}

/// The earlier of two optional deadlines. Pure.
fn earliest(a: Option<Instant>, b: Option<Instant>) -> Option<Instant> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Which install the window offers: the one the platform's
/// [`DeviceSetup`] names. Pure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstallKind {
    /// VB-CABLE (Windows; also where nothing is installed: its flow then
    /// stays idle).
    VbCable,
    /// The Sound-Babound Mic driver the bundle carries (macOS).
    Driver,
}

fn install_kind(setup: &DeviceSetup) -> InstallKind {
    match setup {
        DeviceSetup::Driver { .. } => InstallKind::Driver,
        DeviceSetup::VbCable | DeviceSetup::Hint(_) => InstallKind::VbCable,
    }
}

/// What the shell does for an install flow's effects; tests record it.
trait EffectSteps {
    /// Start a fresh presence epoch and report the change.
    fn fresh_presence(&mut self);
    /// Turn "Mic to call" on and tell the flow of `kind` how that went.
    fn enable_mic(&mut self, kind: InstallKind);
    /// Persist the post-install note as pending.
    fn arm_note(&mut self);
}

/// The steps a driver runner that could not start sends for it, `reason`
/// being why: its result, then its end, so the flow offers the button again.
fn unstarted_runner(reason: FailReason) -> [DriverStep; 2] {
    [DriverStep::Failed(reason), DriverStep::Finished]
}

/// Logs a driver install step, in English whatever the UI language: a
/// failure at error, an unknown result at warn, the rest at info (`?step`,
/// so a stopped transaction reads `NotCommitted("copy")`).
fn log_driver_step(event: &DriverEvent) {
    match &event.step {
        DriverStep::Failed(reason) => {
            tracing::error!("the Sound-Babound Mic driver install failed: {reason}")
        }
        DriverStep::Unknown(cause) => {
            tracing::warn!("the Sound-Babound Mic driver install's result is unknown: {cause}")
        }
        step => tracing::info!(
            attempt = event.attempt,
            ?step,
            "Sound-Babound Mic driver install"
        ),
    }
}

/// Logs a VB-CABLE install step, in English whatever the UI language: a
/// failure at error, the setup's exit at info, the rest at debug.
fn log_install_step(event: &InstallEvent) {
    match &event.step {
        Step::Failed(reason) => tracing::error!("the VB-CABLE install failed: {reason}"),
        Step::Exited(code) => tracing::info!(code, "the VB-CABLE setup exited"),
        step => tracing::debug!(attempt = event.attempt, ?step, "VB-CABLE install"),
    }
}

/// Why the driver install could not start its runner, if it could not:
/// no backend, no payload, or no thread.
fn start_driver_runner(
    backend: Option<Box<dyn DriverBackend>>,
    payload: Option<DriverPayload>,
    run: impl FnOnce(Box<dyn DriverBackend>, DriverPayload) -> std::io::Result<()>,
) -> Result<(), FailReason> {
    let backend = backend.ok_or(FailReason::DriverUnavailable)?;
    let payload = payload.ok_or(FailReason::NoPayload)?;
    run(backend, payload).map_err(|err| FailReason::NoThread(err.to_string()))
}

/// Carries out the effects of the flow of `kind`, in order. `Run` is not
/// one: only the install button starts a runner. Pure.
fn carry_out(kind: InstallKind, effects: Vec<Effect>, steps: &mut impl EffectSteps) {
    for effect in effects {
        match effect {
            Effect::Run(_) => {}
            Effect::FreshPresence => steps.fresh_presence(),
            Effect::EnableMic => steps.enable_mic(kind),
            Effect::ArmNote => steps.arm_note(),
        }
    }
}

/// The earlier of both install flows' deadlines. Pure.
fn installs_due(vbcable: &InstallFlow, driver: &DriverFlow) -> Option<Instant> {
    earliest(vbcable.next_due(), driver.next_due())
}

/// Whether either install flow asks for fast presence lookups. Pure.
fn installs_fast(vbcable: &InstallFlow, driver: &DriverFlow) -> bool {
    vbcable.fast_presence() || driver.fast_presence()
}

/// The loop's next wake-up for the work it does whether or not a window
/// is shown: the mic poll, the install's device wait and the presence
/// lookup. Pure.
fn background_deadline(
    mic: Option<Instant>,
    install: Option<Instant>,
    presence: Option<Instant>,
) -> Option<Instant> {
    earliest(earliest(mic, install), presence)
}

/// The loop's one scheduling step for its background work: asks the
/// presence tracker for the lookup due `now` (it is then in flight; the
/// caller hands it to the worker), takes the tracker's next deadline and
/// picks the next wake-up from it, the mic poll's and the install's. The
/// shell's `poll_presence` and the loop's `about_to_wait` reach the
/// background wake-up only through here. Pure.
fn schedule_background(
    tracker: &mut PresenceTracker,
    mic: Option<Instant>,
    install: Option<Instant>,
    now: Instant,
) -> (Option<PresenceRequest>, Option<Instant>) {
    let request = tracker.poll(now);
    let next = background_deadline(mic, install, tracker.next_due(now));
    (request, next)
}

/// The event loop's control flow for the next wake-up deadline. Pure.
fn control_flow_for(next: Option<Instant>) -> ControlFlow {
    next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil)
}

/// When egui's next frame is due, for a repaint request `delay` from `now`
/// with `current` already scheduled: the earlier of both. `Duration::MAX`
/// (or a delay past what an `Instant` holds) asks for no frame. Pure.
fn repaint_deadline(current: Option<Instant>, delay: Duration, now: Instant) -> Option<Instant> {
    let requested = if delay == Duration::MAX {
        None
    } else {
        now.checked_add(delay)
    };
    earliest(current, requested)
}

/// The loop event of a menu click. Pure. "Open Sound-Babound" is the show
/// request [`UserEvent::Open`]; every other item goes to the board's
/// [`ActionMap`](crate::actions::ActionMap).
fn menu_event(id: MenuId) -> UserEvent {
    if id.as_ref() == MENU_OPEN {
        UserEvent::Open
    } else {
        UserEvent::Menu(id)
    }
}

/// The window's state for [`open_ops`]: none, minimized or visible. Pure.
fn window_state(exists: bool, minimized: Option<bool>) -> WindowState {
    match (exists, minimized) {
        (false, _) => WindowState::None,
        (true, Some(true)) => WindowState::Minimized,
        (true, _) => WindowState::Visible,
    }
}

/// Sends menu clicks and hotkey presses into the event loop. Each press is
/// stamped with the suspension generation of the moment, so the loop can
/// drop a press made before a suspension.
fn forward_events(proxy: EventLoopProxy<UserEvent>, generation: HotkeyGeneration) {
    // The handlers must be `Sync`; the proxy only promises `Send`.
    let menu_proxy = Mutex::new(proxy.clone());
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        if let Ok(proxy) = menu_proxy.lock() {
            let _ = proxy.send_event(menu_event(event.id));
        }
    }));
    let hotkey_proxy = Mutex::new(proxy);
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        if event.state() == HotKeyState::Pressed
            && let Ok(proxy) = hotkey_proxy.lock()
        {
            let _ = proxy.send_event(UserEvent::HotKey {
                id: event.id(),
                generation: generation.current(),
            });
        }
    }));
}

/// Flashes the taskbar entry of `window` unless it has the focus: the OS
/// may refuse to raise a window when another app is in front.
fn request_attention_if_unfocused(window: &Window) {
    if !window.has_focus() {
        window.request_user_attention(Some(UserAttentionType::Informational));
    }
}

/// The window's attributes: the title, the default and minimum sizes and
/// the icon, plus the activation token on Linux.
fn window_attributes(token: Option<&str>, lang: Lang) -> WindowAttributes {
    let mut attributes = Window::default_attributes()
        .with_title(Text::WindowTitle.render(lang))
        .with_inner_size(LogicalSize::new(DEFAULT_SIZE.width, DEFAULT_SIZE.height))
        .with_min_inner_size(LogicalSize::new(MIN_SIZE.width, MIN_SIZE.height));
    match icon::window_icon() {
        Ok(icon) => attributes = attributes.with_window_icon(Some(icon)),
        Err(err) => tracing::warn!("{err:#}"),
    }
    platform::with_activation_token(attributes, token)
}

/// The part of the app the window's view talks to (through [`Host`]) and
/// the tray reads: the controller, the loop proxy, the probe worker, the
/// virtual device's presence, the VB-CABLE install and the tray.
struct Shell {
    /// The committed config, the audio (taken on quit) and the hotkeys.
    controller: Controller<AppAudio>,
    proxy: EventLoopProxy<UserEvent>,
    probes: ProbeWorker,
    /// Whether the virtual device the committed `[mic]` table names is
    /// there, looked up whether the mic is on or off and the window shown
    /// or hidden.
    presence: PresenceTracker,
    presence_worker: PresenceWorker,
    /// The VB-CABLE install from the window. Owned here, so hiding the
    /// window cancels nothing and a reopened one shows where it stands.
    install: InstallFlow,
    /// The Sound-Babound Mic driver install from the window (macOS), owned
    /// here for the same reasons. Idle on other platforms.
    driver: DriverFlow,
    /// How the user gets the virtual device: which flow the button starts
    /// and the window shows.
    setup: DeviceSetup,
    /// The post-install note's persisted state.
    note: NoteStore,
    /// The window that owns the install's elevation prompt: set when a
    /// window is created, cleared before it is destroyed, read by the
    /// install runner right before the launch.
    elevation_owner: ElevationOwner,
    /// The bundled Sound-Babound Mic driver that matched its manifest at
    /// startup (macOS); `None` elsewhere or when it did not.
    driver_payload: Option<DriverPayload>,
    /// The tray icon; `None` before `resumed`, after quit, or when it could
    /// not be created.
    tray: Option<Box<dyn TrayHost>>,
    /// The UI language, chosen at startup.
    lang: Lang,
    /// The mic status line the tray shows (in `lang`) and the status log
    /// (in English).
    mic_line: MicStatusLine,
    /// The mic status last read, which the window's indicator shows. It
    /// tells apart states the status line does not (a capture starting or
    /// running), so a change of it repaints the window.
    last_mic_status: MicStatus,
    /// Whether an edit or reload from the window changed what the tray
    /// shows.
    tray_dirty: bool,
    /// Whether the shell committed a config change the window's view has
    /// not read yet (the mic turned on after an install).
    view_stale: bool,
}

impl Shell {
    /// The view's host for this frame; `window` parents the file picker.
    fn host<'a>(&'a mut self, window: Option<&'a Window>) -> Host<'a> {
        Host {
            shell: self,
            window,
        }
    }

    /// Tells the engine to stop every sound.
    fn stop_all(&mut self) {
        if let Some(audio) = self.controller.audio()
            && !audio.control().stop_all()
        {
            tracing::warn!("engine command queue is full; stop all dropped");
        }
    }

    /// The tray's "Mic to call" toggle. Turning the mic on while the
    /// virtual device is absent is refused (a click on a menu shown before
    /// the device went away).
    fn toggle_mic(&mut self) {
        if let Some(reason) = self.mic_toggle().refusal {
            tracing::warn!("{reason}; the mic stays off");
            self.refresh_tray();
            return;
        }
        if let Err(err) = self.controller.toggle_mic() {
            log_toggle_failure(&err);
        }
        self.sync_committed_mic();
        self.refresh_mic_status();
    }

    /// The "Mic to call" rule for the committed `[mic] enabled` and the
    /// device's presence.
    fn mic_toggle(&self) -> MicToggle {
        mic_toggle(self.controller.map().mic().enabled, self.presence.state())
    }

    /// Takes the committed `[mic]` table (at start, after every edit, tray
    /// toggle and reload): looks up the virtual device it names (the same
    /// device changes nothing; another one is unknown until its first
    /// answer) and tells the install flow, which withdraws its intent to
    /// turn the mic on when the target changes or the mic is turned off.
    fn sync_committed_mic(&mut self) {
        let mic = self.controller.map().mic();
        let (target, enabled) = (mic.target(), mic.enabled);
        let before = self.presence.state();
        self.presence.set_target(target.clone());
        self.install.config_changed(target.clone(), enabled);
        self.driver.config_changed(target, enabled);
        // A target change ends a device wait, and with it the fast pace.
        self.set_presence_pace();
        // A new target is unknown until its first answer: the flow and the
        // tray must not keep the old target's presence.
        self.presence_changed(before);
    }

    /// Looks the device up fast while either install asks for it.
    fn set_presence_pace(&mut self) {
        self.presence
            .set_fast(installs_fast(&self.install, &self.driver));
    }

    /// The install the window shows: the platform's.
    fn install_view(&self) -> InstallView {
        match install_kind(&self.setup) {
            InstallKind::VbCable => self.install.view(),
            InstallKind::Driver => self.driver.view(),
        }
    }

    /// The install button: a new attempt of the platform's install.
    fn start_install(&mut self) {
        match install_kind(&self.setup) {
            InstallKind::VbCable => self.start_vbcable_install(),
            InstallKind::Driver => self.start_driver_install(),
        }
    }

    /// The driver install button: a new attempt, run on its own thread.
    /// The flow refuses it unless the committed target is the platform's
    /// device, the device is absent, the bundled driver matched at startup
    /// and no attempt runs. Anything that keeps the runner from starting
    /// fails the attempt.
    fn start_driver_install(&mut self) {
        let mic = self.controller.map().mic();
        let Some(Effect::Run(attempt)) = self.driver.start(
            mic.target(),
            mic.enabled,
            self.presence.state(),
            self.driver_payload.is_some(),
        ) else {
            return;
        };
        tracing::info!(attempt, "installing the Sound-Babound Mic driver");
        let proxy = self.proxy.clone();
        let started = start_driver_runner(
            platform::driver_backend(self.lang),
            self.driver_payload.clone(),
            |backend, payload| {
                driver_runner::run_attempt(backend, payload, verify_tree, attempt, move |event| {
                    let _ = proxy.send_event(UserEvent::DriverInstall(event));
                })
            },
        );
        if let Err(reason) = started {
            for step in unstarted_runner(reason) {
                self.on_driver_install(DriverEvent { attempt, step });
            }
        }
        self.set_presence_pace();
    }

    /// A step of a driver install attempt.
    fn on_driver_install(&mut self, event: DriverEvent) {
        log_driver_step(&event);
        let effects = self.driver.event(event, Instant::now());
        self.install_effects(InstallKind::Driver, effects);
    }

    /// The VB-CABLE install button: a new attempt, run on its own thread.
    /// Refused while an attempt runs. Anything that keeps the runner from
    /// starting fails the attempt.
    fn start_vbcable_install(&mut self) {
        let mic = self.controller.map().mic();
        let Some(Effect::Run(attempt)) = self.install.start(mic.target(), mic.enabled) else {
            return;
        };
        tracing::info!(attempt, "installing VB-CABLE");
        let proxy = self.proxy.clone();
        let started = (|| -> Result<(), FailReason> {
            let os = platform::installer_os().ok_or(FailReason::OneClickUnavailable)?;
            let pack = install::embedded_pack().ok_or(FailReason::NoPack)?;
            let pin =
                install::release_pin().map_err(|err| FailReason::BadPin(format!("{err:#}")))?;
            let owner = self.elevation_owner.clone();
            runner::run_attempt(os, pack, pin, owner, attempt, move |event| {
                let _ = proxy.send_event(UserEvent::Install(event));
            })
            .map_err(|err| FailReason::NoThread(err.to_string()))
        })();
        if let Err(reason) = started {
            self.on_install(InstallEvent {
                attempt,
                step: Step::Failed(reason),
            });
        }
        self.set_presence_pace();
    }

    /// A step of an install attempt.
    fn on_install(&mut self, event: InstallEvent) {
        log_install_step(&event);
        let effects = self.install.event(event, Instant::now());
        self.install_effects(InstallKind::VbCable, effects);
    }

    /// Carries out the effects of the flow of `kind`, then sets the
    /// presence lookups' pace for both flows' states.
    fn install_effects(&mut self, kind: InstallKind, effects: Vec<Effect>) {
        carry_out(kind, effects, self);
        self.set_presence_pace();
    }

    /// Turns "Mic to call" on after an install found its device, and tells
    /// the flow of `kind` how that went (the window shows a failure apart
    /// from the install's result).
    fn enable_mic_after_install(&mut self, kind: InstallKind) {
        let result = self.controller.edit(ConfigEdit::SetMicEnabled(true));
        let saved = result.is_ok();
        let device = match kind {
            InstallKind::VbCable => "VB-CABLE",
            InstallKind::Driver => "the Sound-Babound Mic driver",
        };
        match &result {
            Ok(()) => tracing::info!("{device} is installed; Mic to call is on"),
            Err(err) => log_enable_failure(err),
        }
        match kind {
            InstallKind::VbCable => self.install.enable_result(result),
            InstallKind::Driver => self.driver.enable_result(result),
        }
        if saved {
            self.view_stale = true;
            self.sync_committed_mic();
            self.refresh_mic_status();
        }
    }

    /// Moves both installs on at their timers: the slow-setup warning, the
    /// end of a zero exit's device wait or of a non-zero exit's window
    /// (VB-CABLE), the end of the restart's or the device's confirmation
    /// (the driver). Returns the earlier of their next deadlines and whether
    /// a state changed: the window is then redrawn and the tray refreshed,
    /// whether or not the change had effects.
    fn tick_install(&mut self, now: Instant) -> (Option<Instant>, bool) {
        let vbcable = self.install.tick(now);
        let driver = self.driver.tick(now);
        let changed = vbcable || driver;
        if changed {
            self.set_presence_pace();
            self.refresh_tray();
        }
        (installs_due(&self.install, &self.driver), changed)
    }

    /// The post-install note, while it shows: with the platform's install's
    /// failed auto-enable, and whether the mic is on with its capture denied.
    fn post_install_note(&self) -> Option<PostInstallNote> {
        let enable_error = match install_kind(&self.setup) {
            InstallKind::VbCable => self.install.enable_error(),
            InstallKind::Driver => self.driver.enable_error(),
        };
        self.note
            .shows(&self.controller.map().mic().target(), self.presence.state())
            .then(|| PostInstallNote {
                enable_error: enable_error.cloned(),
                capture_denied: self.controller.capture_denied(),
            })
    }

    /// Asks for a presence lookup when one is due, through
    /// [`schedule_background`] with the mic poll's (`mic`) and the
    /// install's (`install`) deadlines. Returns the loop's next background
    /// wake-up and whether the presence changed (a lookup that hangs turns
    /// it unknown).
    fn poll_presence(
        &mut self,
        mic: Option<Instant>,
        install: Option<Instant>,
        now: Instant,
    ) -> (Option<Instant>, bool) {
        let before = self.presence.state();
        let (request, next) = schedule_background(&mut self.presence, mic, install, now);
        if let Some(request) = request
            && !self.presence_worker.request(request)
        {
            tracing::warn!("the presence thread is gone; the virtual device is not looked up");
        }
        let changed = self.presence_changed(before);
        (next, changed)
    }

    /// Takes a presence lookup's answer; returns whether the presence
    /// changed.
    fn on_presence(&mut self, result: PresenceResult) -> bool {
        let before = self.presence.state();
        let taken =
            self.presence
                .finished(result.id, result.generation, &result.result, Instant::now());
        if taken && let Err(err) = &result.result {
            tracing::debug!("the virtual device lookup failed: {err}");
        }
        self.presence_changed(before)
    }

    /// Whether the presence differs from `before`; a change is logged,
    /// told to both install flows and refreshes the tray.
    fn presence_changed(&mut self, before: Presence) -> bool {
        let now = self.presence.state();
        if now == before {
            return false;
        }
        tracing::debug!(?before, ?now, "virtual device presence changed");
        let at = Instant::now();
        let effects = self.install.presence(now, at);
        self.install_effects(InstallKind::VbCable, effects);
        let effects = self.driver.presence(now, at);
        self.install_effects(InstallKind::Driver, effects);
        self.refresh_tray();
        true
    }

    /// Re-reads the config and swaps hotkeys, menu and sounds. On any error
    /// the previous board stays in effect. Playing voices continue.
    fn reload(&mut self) -> Result<Invalidated, EditFailure> {
        let result = self.controller.reload();
        match &result {
            Ok(Invalidated) => {
                let map = self.controller.map();
                tracing::info!(
                    sounds = map.sound_items().len(),
                    hotkeys = self.controller.hotkey_count(),
                    refused = self.controller.refused().len(),
                    master_gain = map.master_gain(),
                    "config reloaded"
                );
            }
            Err(err) => log_reload_failure(err),
        }
        // Also after a failure: a file that no longer loads disables the
        // mic toggle.
        self.tray_dirty = true;
        self.sync_committed_mic();
        result
    }

    /// The tray menu for the committed board and the current status line.
    fn tray_model(&self) -> TrayModel {
        let broken = matches!(self.controller.config_state(), ConfigState::Broken { .. });
        TrayModel::new(
            self.controller.map(),
            self.mic_line.label(),
            broken,
            self.mic_toggle(),
            self.lang,
        )
    }

    /// Shows the current [`TrayModel`] in the tray (unchanged entries stay).
    fn refresh_tray(&mut self) {
        self.tray_dirty = false;
        let model = self.tray_model();
        if let Some(tray) = &mut self.tray {
            tray.set_model(&model);
        }
    }

    /// Creates the app's own virtual device again if the mic sink cannot
    /// find it because it is gone (a sound server restart drops it), or if
    /// the mic path waits for it because creating it failed.
    fn restore_virtual_mic(&mut self) {
        if !matches!(self.mic_status(), MicStatus::NotFound(_)) {
            return;
        }
        if let Some(audio) = self.controller.audio_mut() {
            audio.restore_device(Instant::now());
        }
    }

    /// The engine's current mic status, or not found while the mic path
    /// waits for the virtual device to be created.
    fn mic_status(&self) -> MicStatus {
        self.controller.audio().map_or(MicStatus::Off, |audio| {
            tray_mic_status(audio.waiting_for_device(), || audio.control().mic_status())
        })
    }

    /// Updates the status line and the rest of the tray; returns whether
    /// the status changed (also a change the status line does not show,
    /// such as a capture that went from starting to running, which the
    /// window's indicator does). A changed status line is logged in
    /// English ([`MicStatusLine::update`]); one to an active mic sink also
    /// logs how to use it.
    fn refresh_mic_status(&mut self) -> bool {
        let status = self.mic_status();
        let status_changed = status != self.last_mic_status;
        let label_changed = self.mic_line.update(
            &status,
            platform::virtual_mic_not_found(),
            &platform::virtual_mic_hint(),
        );
        if status_changed {
            self.last_mic_status = status;
        }
        self.refresh_tray();
        status_changed || label_changed
    }

    /// Retries a rejected master or mic gain and refreshes the mic status
    /// when due. Returns the next deadline of both (the gain retry while one
    /// is pending, at most once per [`GAIN_RETRY`]; the mic refresh while
    /// the mic is enabled or a retired virtual device waits for a mic
    /// stream that did not stop in time) and whether the mic status changed.
    fn poll(
        &mut self,
        next_mic_poll: &mut Option<Instant>,
        next_gain_retry: &mut Option<Instant>,
        now: Instant,
    ) -> (Option<Instant>, bool) {
        let Some(audio) = self.controller.audio() else {
            return (None, false);
        };
        let (refresh, next) = mic_poll(
            self.controller.map().mic().enabled || audio.has_retired_device(),
            *next_mic_poll,
            now,
        );
        let mut changed = false;
        if refresh {
            if let Some(audio) = self.controller.audio_mut() {
                audio.release_retired();
                if let Err(err) = audio.resume_mic() {
                    tracing::error!("{err:#}; the mic path did not start");
                }
            }
            self.controller.recheck_capture();
            self.restore_virtual_mic();
            changed = self.refresh_mic_status();
        }
        *next_mic_poll = next;
        if gain_retry_due(*next_gain_retry, now) {
            *next_gain_retry = gain_retry_deadline(self.controller.retry_gains(), now);
        }
        (earliest(next, *next_gain_retry), changed)
    }

    /// Hands a virtual mic worker reply to the audio, which starts the mic
    /// path once its device exists, and refreshes the status line. A reply
    /// after quit is dropped.
    fn on_device_reply(&mut self, reply: DeviceReply) {
        if let Some(audio) = self.controller.audio_mut() {
            audio.on_reply(reply);
            self.refresh_mic_status();
        }
    }
}

/// The view's [`WindowHost`]: the shell for one call, with the window that
/// parents the file picker.
struct Host<'a> {
    shell: &'a mut Shell,
    window: Option<&'a Window>,
}

impl WindowHost for Host<'_> {
    fn snapshot(&self) -> Snapshot<'_> {
        Snapshot::of(&self.shell.controller)
    }

    /// Refuses turning the mic on while the virtual device is absent (the
    /// view shows the error); everything else goes to the controller.
    fn edit(&mut self, edit: ConfigEdit) -> Result<(), EditFailure> {
        if let Some(reason) = refuse_edit(&edit, self.shell.presence.state()) {
            return Err(reason.into());
        }
        let result = self.shell.controller.edit(edit);
        if result.is_ok() {
            self.shell.tray_dirty = true;
            self.shell.sync_committed_mic();
        }
        result
    }

    fn reload(&mut self) -> Result<Invalidated, EditFailure> {
        self.shell.reload()
    }

    /// Suspends the hotkeys, then posts the ack: the loop delivers it after
    /// every hotkey event already queued, which the suspension drops.
    fn suspend_hotkeys(&mut self, id: CaptureId) {
        self.shell.controller.suspend();
        if self
            .shell
            .proxy
            .send_event(UserEvent::CaptureAck(id))
            .is_err()
        {
            tracing::debug!("the loop is gone; the capture ack was dropped");
        }
    }

    fn resume_hotkeys(&mut self) {
        self.shell.controller.resume();
    }

    fn mic_status(&self) -> MicStatus {
        self.shell.mic_status()
    }

    fn presence(&self) -> Presence {
        self.shell.presence.state()
    }

    /// Creates the picker's future here, on the loop thread, with the window
    /// as parent, and blocks on it on a helper thread.
    fn open_picker(&mut self, tag: u64) {
        let mut dialog = view::audio_file_dialog(self.shell.lang);
        if let Some(window) = self.window {
            dialog = dialog.set_parent(window);
        }
        let proxy = self.shell.proxy.clone();
        let deliver = move |file: Option<rfd::FileHandle>| {
            let path = file.map(|file| file.path().to_path_buf());
            let _ = proxy.send_event(UserEvent::PickerResult(PickerResult { tag, path }));
        };
        if let Err(err) = view::spawn_blocking_on(dialog.pick_file(), deliver) {
            tracing::error!("cannot open the file picker: {err}");
            let _ = self
                .shell
                .proxy
                .send_event(UserEvent::PickerResult(PickerResult { tag, path: None }));
        }
    }

    /// Queues the probe on the worker; without a config path it probes the
    /// defaults (a missing file reads as the defaults).
    fn request_probe(&mut self, id: u64) {
        let path = self
            .shell
            .controller
            .config_path()
            .map_or_else(PathBuf::new, PathBuf::from);
        if !self.shell.probes.request(id, path) {
            tracing::warn!("the mic report thread is gone; the report is not refreshed");
        }
    }

    fn open_url(&mut self, url: &str) {
        if let Err(err) = opener::open_browser(url) {
            tracing::warn!("cannot open {url}: {err}");
        }
    }

    fn install_state(&self) -> InstallView {
        self.shell.install_view()
    }

    fn start_install(&mut self) {
        self.shell.start_install();
    }

    fn note(&self) -> Option<PostInstallNote> {
        self.shell.post_install_note()
    }

    fn dismiss_note(&mut self) {
        if let Err(err) = self.shell.note.dismiss() {
            tracing::warn!("{err:#}; the dismissal is not kept");
        }
    }
}

impl EffectSteps for Shell {
    fn fresh_presence(&mut self) {
        let before = self.presence.state();
        self.presence.fresh_epoch();
        self.presence_changed(before);
    }

    fn enable_mic(&mut self, kind: InstallKind) {
        self.enable_mic_after_install(kind);
    }

    fn arm_note(&mut self) {
        if let Err(err) = self.note.arm() {
            tracing::warn!("{err:#}; the post-install note is not kept");
        }
    }
}

/// Everything the event loop owns.
struct App {
    shell: Shell,
    /// The window's view state; it outlives every window.
    view: WindowView<ProcessAudition>,
    /// Exit reports of audition children, announced by
    /// [`UserEvent::AuditionExited`].
    audition_exits: Receiver<(u64, ExitReport)>,
    /// The egui context, kept across windows.
    ctx: egui::Context,
    /// The window with its GL surface; `None` while hidden.
    painter: Option<WindowPainter>,
    /// When the mic status line is refreshed next; `None` with the mic off.
    next_mic_poll: Option<Instant>,
    /// When a rejected master or mic gain is sent again; `None` with nothing
    /// pending.
    next_gain_retry: Option<Instant>,
    /// When egui wants its next frame.
    repaint_at: Option<Instant>,
    /// The single-instance lock and listener; taken on quit.
    instance: Option<Instance<File>>,
    /// The shutdown, run once by the first quit.
    shutdown: Shutdown,
    /// The launch's activation token, used by the first window.
    launch_token: Option<String>,
    /// Whether `resumed` has set up the tray, the hotkeys and the window.
    started: bool,
    /// Whether a new window asks for attention if its first frame shows it
    /// unfocused (Windows and X11).
    attention_pending: bool,
    /// The window lifecycle's platform, known once the loop runs.
    platform: Option<OpenPlatform>,
}

impl App {
    /// Shows the app: runs the [`open_ops`] for the window's state.
    fn open(&mut self, event_loop: &ActiveEventLoop, token: Option<&str>) {
        if self.shutdown.has_run() {
            return;
        }
        let platform = self.open_platform(event_loop);
        let state = window_state(
            self.painter.is_some(),
            self.painter
                .as_ref()
                .and_then(|painter| painter.window().is_minimized()),
        );
        for op in open_ops(state, platform, token) {
            match op {
                WindowOp::SetRegular => platform::set_regular(),
                WindowOp::Activate => platform::activate(),
                WindowOp::Create { token } => self.create_window(event_loop, token.as_deref()),
                WindowOp::Recreate { token } => {
                    self.shell.elevation_owner.set(None);
                    self.painter = None;
                    self.create_window(event_loop, Some(&token));
                }
                WindowOp::Unminimize => {
                    if let Some(painter) = &self.painter {
                        painter.window().set_minimized(false);
                    }
                }
                WindowOp::Focus => {
                    if let Some(painter) = &self.painter {
                        painter.window().focus_window();
                    }
                }
                WindowOp::RequestAttentionIfUnfocused => match &self.painter {
                    // A new window is still hidden: decided once its first
                    // frame shows it.
                    Some(painter) if !painter.is_shown() => self.attention_pending = true,
                    Some(painter) => request_attention_if_unfocused(painter.window()),
                    None => {}
                },
                WindowOp::RequestAttention => {
                    if let Some(painter) = &self.painter {
                        painter
                            .window()
                            .request_user_attention(Some(UserAttentionType::Informational));
                    }
                }
            }
        }
        self.request_redraw();
    }

    fn open_platform(&mut self, event_loop: &ActiveEventLoop) -> OpenPlatform {
        *self
            .platform
            .get_or_insert_with(|| platform::open_platform(event_loop))
    }

    /// Creates the window, shown after its first frame. A failure is
    /// logged; the app keeps running from the tray.
    fn create_window(&mut self, event_loop: &ActiveEventLoop, token: Option<&str>) {
        match WindowPainter::create(
            event_loop,
            window_attributes(token, self.shell.lang),
            &self.ctx,
        ) {
            Ok(painter) => {
                painter.window().request_redraw();
                self.shell
                    .elevation_owner
                    .set(platform::window_owner(painter.window()));
                self.painter = Some(painter);
                // The view reads the committed state again: the tray may
                // have changed it while the window was hidden.
                self.view.refresh(&mut self.shell.host(None));
            }
            Err(err) => {
                tracing::error!("{err:#}; the window is not shown, use the tray");
                if self.platform == Some(OpenPlatform::MacOs) {
                    platform::set_accessory();
                }
            }
        }
    }

    fn request_redraw(&self) {
        if let Some(painter) = &self.painter {
            painter.window().request_redraw();
        }
    }

    /// Draws and presents one frame.
    fn redraw(&mut self) {
        let App {
            shell,
            view,
            painter,
            repaint_at,
            attention_pending,
            ..
        } = self;
        let Some(painter) = painter.as_mut() else {
            return;
        };
        let delay = painter.run(|ui, window| view.ui(ui, &mut shell.host(Some(window))));
        *repaint_at = repaint_deadline(None, delay, Instant::now());
        match painter.paint() {
            Ok(true) if std::mem::take(attention_pending) => {
                request_attention_if_unfocused(painter.window());
            }
            Ok(_) => {}
            Err(err) => tracing::warn!("{err:#}"),
        }
        if shell.tray_dirty {
            shell.refresh_mic_status();
        }
    }

    /// Carries out a tray or hotkey action.
    fn dispatch(&mut self, action: Action, event_loop: &ActiveEventLoop) {
        tracing::debug!(?action, "action");
        match action {
            Action::Quit => self.quit(event_loop),
            Action::Reload => {
                let ok = self.shell.reload().is_ok();
                self.view.config_reloaded(&mut self.shell.host(None), ok);
                self.shell.refresh_mic_status();
            }
            Action::StopAll => {
                self.shell.stop_all();
                self.view.stop_all();
            }
            Action::ToggleMic => {
                self.shell.toggle_mic();
                self.view.refresh(&mut self.shell.host(None));
            }
            Action::Play(id) => self.shell.controller.play(id),
            Action::OpenConfigFolder => open_config_folder(),
        }
        self.request_redraw();
    }

    /// Closing the window: hides it or quits, per "Minimize to tray".
    fn close_requested(&mut self, event_loop: &ActiveEventLoop) {
        match close_decision(self.shell.controller.minimize_to_tray()) {
            CloseDecision::Hide => self.hide(event_loop),
            CloseDecision::Quit => self.quit(event_loop),
        }
    }

    /// Hides the window: the [`HideOps`] of the platform. Tray playback
    /// keeps running.
    fn hide(&mut self, event_loop: &ActiveEventLoop) {
        let platform = self.open_platform(event_loop);
        let App {
            shell,
            view,
            painter,
            repaint_at,
            ..
        } = self;
        HideOps::new(platform).run(&mut AppHide {
            shell,
            view,
            painter,
        });
        *repaint_at = None;
    }

    /// Runs the one shutdown ([`Shutdown`], idempotent: a second quit does
    /// nothing).
    fn quit(&mut self, event_loop: &ActiveEventLoop) {
        let App {
            shell,
            view,
            painter,
            instance,
            shutdown,
            ..
        } = self;
        shutdown.run(&mut AppShutdown {
            shell,
            view,
            painter,
            instance,
            event_loop,
        });
    }

    /// Lets the view read a config change the shell committed by itself.
    fn sync_view(&mut self) {
        if std::mem::take(&mut self.shell.view_stale) {
            self.view.refresh(&mut self.shell.host(None));
            self.request_redraw();
        }
    }

    /// Hands the audition exit reports waiting on the channel to the view.
    fn drain_audition_exits(&mut self) {
        while let Ok((id, report)) = self.audition_exits.try_recv() {
            self.view.audition_exited(id, report);
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    /// Once the loop runs: the tray (a failure only warns), the hotkeys,
    /// the reopen handler and the window, shown with the launch token.
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.started {
            return;
        }
        self.started = true;
        match platform::start_tray(&self.shell.tray_model()) {
            Ok(tray) => self.shell.tray = Some(tray),
            Err(err) => tracing::warn!("{err:#}; running without a tray icon"),
        }
        self.shell.controller.install_hotkeys(Hotkeys::start());
        tracing::info!(
            sounds = self.shell.controller.map().sound_items().len(),
            hotkeys = self.shell.controller.hotkey_count(),
            refused = self.shell.controller.refused().len(),
            "ready"
        );
        let reopen_proxy = Mutex::new(self.shell.proxy.clone());
        platform::install_reopen_handler(Box::new(move || {
            if let Ok(proxy) = reopen_proxy.lock() {
                let _ = proxy.send_event(UserEvent::Open);
            }
        }));
        let token = self.launch_token.take();
        self.open(event_loop, token.as_deref());
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Menu(id) => {
                if let Some(action) = self.shell.controller.map().for_menu_id(id.as_ref()) {
                    self.dispatch(action, event_loop);
                }
            }
            UserEvent::HotKey { id, generation } => {
                if !self.shell.controller.accepts_hotkey(generation) {
                    tracing::debug!(id, generation, "stale hotkey press dropped");
                } else if let Some(action) = self.shell.controller.map().for_hotkey(id) {
                    self.dispatch(action, event_loop);
                }
            }
            UserEvent::Device(reply) => {
                self.shell.on_device_reply(reply);
                self.request_redraw();
            }
            UserEvent::Show { token } => self.open(event_loop, token.as_deref()),
            UserEvent::Open => self.open(event_loop, None),
            UserEvent::CaptureAck(id) => {
                if self.view.capture_ack(id) {
                    self.request_redraw();
                }
            }
            UserEvent::PickerResult(result) => {
                self.view.picked(result, &mut self.shell.host(None));
                if self.shell.tray_dirty {
                    self.shell.refresh_mic_status();
                }
                self.request_redraw();
            }
            UserEvent::ProbeResult(result) => {
                if self.view.probe_finished(*result, Instant::now()) {
                    self.request_redraw();
                }
            }
            UserEvent::Presence(result) => {
                if self.shell.on_presence(result) {
                    self.request_redraw();
                }
                self.sync_view();
            }
            UserEvent::Install(event) => {
                self.shell.on_install(event);
                self.sync_view();
                self.request_redraw();
            }
            UserEvent::DriverInstall(event) => {
                self.shell.on_driver_install(event);
                self.sync_view();
                self.request_redraw();
            }
            UserEvent::AuditionExited => {
                self.drain_audition_exits();
                self.request_redraw();
            }
            UserEvent::Repaint { delay } => {
                if self.painter.is_some() {
                    self.repaint_at = repaint_deadline(self.repaint_at, delay, Instant::now());
                }
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        // Events of a window already destroyed (hidden or recreated) are
        // dropped.
        let Some(painter) = self
            .painter
            .as_mut()
            .filter(|painter| painter.window().id() == id)
        else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => self.close_requested(event_loop),
            WindowEvent::RedrawRequested => self.redraw(),
            event => {
                // Focus gained: an attention request made while the window
                // was not focused yet (X11 reports the focus late) is
                // cleared, so the taskbar entry does not stay flagged.
                if let WindowEvent::Focused(true) = event {
                    painter.window().request_user_attention(None);
                }
                if painter.on_window_event(&event).repaint {
                    painter.window().request_redraw();
                }
            }
        }
    }

    /// After each batch of events: retries a rejected gain, refreshes the
    /// mic status when due, asks for egui's and the report's frames when
    /// due, and sleeps until the earliest of the next deadlines.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.shutdown.has_run() {
            return;
        }
        // A new window is hidden until its first frame. Windows sends no
        // `RedrawRequested` to a hidden window, so that frame is painted
        // here directly (as eframe does) instead of waiting for one.
        if self
            .painter
            .as_ref()
            .is_some_and(|painter| !painter.is_shown())
        {
            self.redraw();
        }
        let now = Instant::now();
        let (mic, changed) =
            self.shell
                .poll(&mut self.next_mic_poll, &mut self.next_gain_retry, now);
        let (install, install_changed) = self.shell.tick_install(now);
        let (mut next, presence_changed) = self.shell.poll_presence(mic, install, now);
        if changed || presence_changed || install_changed {
            self.request_redraw();
        }
        self.sync_view();
        if self.painter.is_some() {
            let report = self.view.next_due(now);
            match earliest(self.repaint_at, report) {
                Some(due) if due <= now => {
                    self.repaint_at = None;
                    self.request_redraw();
                }
                due => next = earliest(next, due),
            }
        }
        event_loop.set_control_flow(control_flow_for(next));
    }

    /// The loop is ending (Cmd+Q from the app menu ends here too): the
    /// shutdown, if it has not run yet.
    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        self.quit(event_loop);
    }
}

/// The hide steps over the app's parts.
struct AppHide<'a> {
    shell: &'a mut Shell,
    view: &'a mut WindowView<ProcessAudition>,
    painter: &'a mut Option<WindowPainter>,
}

impl HideSteps for AppHide<'_> {
    fn stop_audition(&mut self) {
        self.view.stop_audition();
    }

    fn end_capture(&mut self) -> bool {
        self.view.end_capture(CaptureEnd::Hide)
    }

    fn resume_hotkeys(&mut self) {
        self.shell.controller.resume();
    }

    fn drop_drafts(&mut self) {
        self.view.drop_drafts();
    }

    fn forget_async_tags(&mut self) {
        self.view.forget_async_tags();
    }

    fn destroy_window(&mut self) {
        self.shell.elevation_owner.set(None);
        *self.painter = None;
    }

    fn set_accessory(&mut self) {
        platform::set_accessory();
    }
}

/// The shutdown steps over the app's parts.
struct AppShutdown<'a> {
    shell: &'a mut Shell,
    view: &'a mut WindowView<ProcessAudition>,
    painter: &'a mut Option<WindowPainter>,
    instance: &'a mut Option<Instance<File>>,
    event_loop: &'a ActiveEventLoop,
}

impl ShutdownSteps for AppShutdown<'_> {
    /// Later launches get `QUITTING`; edits and reloads are refused.
    fn stop_accepting(&mut self) {
        if let Some(instance) = self.instance.as_ref() {
            instance.begin_shutdown();
        }
        self.shell.controller.begin_shutdown();
    }

    fn settle_writes(&mut self) {
        self.shell.controller.settle_writes();
    }

    /// The capture ends without a resume; every hotkey is unregistered.
    fn cancel_capture_and_hotkeys(&mut self) {
        self.view.shutdown_capture();
        self.shell.controller.unregister_hotkeys();
    }

    fn stop_audition(&mut self) {
        self.view.stop_audition();
    }

    /// The window goes, then the tray icon (on Linux its GTK thread ends).
    fn close_window_and_tray(&mut self) {
        self.shell.elevation_owner.set(None);
        *self.painter = None;
        self.shell.tray = None;
    }

    /// Shuts the engine down, then drops the virtual device (or leaves it
    /// loaded if a mic stream did not stop in time).
    fn shutdown_audio(&mut self) {
        if let Some(audio) = self.shell.controller.take_audio() {
            audio.shutdown(Engine::shutdown);
        }
    }

    /// Removes the instance endpoint, then releases its lock.
    fn release_instance(&mut self) {
        if let Some(instance) = self.instance.take() {
            instance.finish();
        }
    }

    fn exit_loop(&mut self) {
        self.event_loop.exit();
    }
}

/// Logs a reload that failed (the previous board stays). Logs are English
/// whatever the UI language: they use the error's `Display`.
fn log_reload_failure(err: &EditFailure) {
    tracing::error!("{err:#}; keeping the previous config");
}

/// Logs a tray mic toggle that failed to save.
fn log_toggle_failure(err: &EditFailure) {
    tracing::error!("{err:#}; the mic setting is unchanged");
}

/// Logs a failed turn-on of the mic after an install found its device.
fn log_enable_failure(err: &EditFailure) {
    tracing::error!("{err:#}; Mic to call stays off");
}

/// Opens the config folder in the system file manager.
fn open_config_folder() {
    match paths::config_dir() {
        Ok(dir) => {
            if let Err(err) = opener::open(&dir) {
                tracing::warn!(path = %dir.display(), "cannot open the config folder: {err}");
            }
        }
        Err(err) => tracing::warn!("{err:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::OsError;
    use crate::text::Text;

    #[test]
    fn failed_edits_and_reloads_log_the_same_english_in_both_languages() {
        use crate::config::{ConfigLoadError, ConfigLoadKind, UpdateStep};
        use crate::config_edit::EditError;
        use crate::lang::Lang;

        let path = PathBuf::from("/cfg/config.toml");
        let load = EditFailure::Load(ConfigLoadError {
            path: path.clone(),
            kind: ConfigLoadKind::Parse("expected `=`".to_owned()),
        });
        let write = EditFailure::Update {
            path: path.clone(),
            step: UpdateStep::Write("disk full".to_owned()),
        };
        let edit = EditFailure::Edit {
            path: path.clone(),
            error: EditError::GainNotANumber(f32::NAN),
        };
        for lang in [Lang::En, Lang::Ru] {
            let logs = crate::test_support::capture_logs(|| {
                // The window shows each in its language; the logs never do.
                for failure in [&load, &write, &edit] {
                    assert!(!failure.text().render(lang).is_empty());
                }
                log_reload_failure(&load);
                log_toggle_failure(&write);
                log_enable_failure(&edit);
            });
            assert_eq!(
                logs,
                [
                    "ERROR failed to parse config /cfg/config.toml: invalid config: \
                     expected `=`; keeping the previous config",
                    "ERROR failed to write config /cfg/config.toml: disk full; the mic \
                     setting is unchanged",
                    "ERROR failed to update config /cfg/config.toml: the gain NaN is not a \
                     number; Mic to call stays off",
                ],
                "{lang:?}"
            );
        }
    }

    #[test]
    fn mic_poll_waits_with_the_mic_off() {
        let now = Instant::now();
        assert_eq!(mic_poll(false, None, now), (false, None));
        // Turning the mic off drops a pending deadline.
        assert_eq!(mic_poll(false, Some(now + MIC_POLL), now), (false, None));
        assert_eq!(control_flow_for(None), ControlFlow::Wait);
    }

    #[test]
    fn mic_poll_refreshes_every_second_with_the_mic_on() {
        let now = Instant::now();
        // Just turned on: refresh now, then wake in a second.
        assert_eq!(mic_poll(true, None, now), (true, Some(now + MIC_POLL)));
        // An event before the deadline keeps it and refreshes nothing.
        let deadline = now + MIC_POLL;
        let early = now + Duration::from_millis(300);
        assert_eq!(
            mic_poll(true, Some(deadline), early),
            (false, Some(deadline))
        );
        // At or past the deadline: refresh and schedule the next one.
        assert_eq!(
            mic_poll(true, Some(deadline), deadline),
            (true, Some(deadline + MIC_POLL))
        );
        let late = deadline + Duration::from_millis(50);
        assert_eq!(
            mic_poll(true, Some(deadline), late),
            (true, Some(late + MIC_POLL))
        );
        assert_eq!(
            control_flow_for(Some(deadline)),
            ControlFlow::WaitUntil(deadline)
        );
    }

    #[test]
    fn a_pending_gain_wakes_the_loop_for_a_retry() {
        let now = Instant::now();
        assert_eq!(gain_retry_deadline(false, now), None);
        assert_eq!(gain_retry_deadline(true, now), Some(now + GAIN_RETRY));
    }

    #[test]
    fn a_gain_retry_runs_at_most_once_per_interval() {
        let now = Instant::now();
        // Nothing scheduled: a fresh refusal is retried at once.
        assert!(gain_retry_due(None, now));
        // Scheduled: every wake before the deadline skips the retry.
        let scheduled = gain_retry_deadline(true, now);
        assert!(!gain_retry_due(scheduled, now));
        assert!(!gain_retry_due(scheduled, now + GAIN_RETRY / 2));
        // Due at the deadline and after it.
        assert!(gain_retry_due(scheduled, now + GAIN_RETRY));
        assert!(gain_retry_due(scheduled, now + GAIN_RETRY * 3));
    }

    #[test]
    fn the_loop_wakes_for_the_earliest_deadline() {
        let now = Instant::now();
        let soon = now + GAIN_RETRY;
        let later = now + MIC_POLL;
        assert_eq!(earliest(None, None), None);
        assert_eq!(earliest(Some(later), None), Some(later));
        assert_eq!(earliest(None, Some(soon)), Some(soon));
        assert_eq!(earliest(Some(later), Some(soon)), Some(soon));
        assert_eq!(earliest(Some(soon), Some(later)), Some(soon));
        assert_eq!(
            control_flow_for(earliest(Some(later), Some(soon))),
            ControlFlow::WaitUntil(soon)
        );
    }

    #[test]
    fn a_repaint_request_keeps_the_earlier_frame() {
        let now = Instant::now();
        // No frame requested.
        assert_eq!(repaint_deadline(None, Duration::MAX, now), None);
        // Right away, or after the delay.
        assert_eq!(repaint_deadline(None, Duration::ZERO, now), Some(now));
        let soon = Duration::from_millis(16);
        assert_eq!(repaint_deadline(None, soon, now), Some(now + soon));
        // A later request does not push back a frame already due sooner.
        assert_eq!(
            repaint_deadline(Some(now + soon), Duration::from_secs(1), now),
            Some(now + soon)
        );
        // A sooner one wins; "no frame" changes nothing.
        assert_eq!(
            repaint_deadline(Some(now + soon), Duration::ZERO, now),
            Some(now)
        );
        assert_eq!(
            repaint_deadline(Some(now + soon), Duration::MAX, now),
            Some(now + soon)
        );
    }

    #[test]
    fn the_open_item_posts_a_show_request_and_the_rest_go_to_the_board() {
        assert!(matches!(
            menu_event(MenuId::new(MENU_OPEN)),
            UserEvent::Open
        ));
        for id in [
            crate::actions::MENU_QUIT,
            crate::actions::MENU_TOGGLE_MIC,
            "sound-3",
        ] {
            match menu_event(MenuId::new(id)) {
                UserEvent::Menu(menu) => assert_eq!(menu.as_ref(), id),
                other => panic!("{id}: {other:?}"),
            }
        }
    }

    #[test]
    fn a_sound_menu_id_maps_to_its_sound() {
        let board = crate::actions::fallback_board().unwrap();
        let map = board.map();
        for item in map.sound_items() {
            let UserEvent::Menu(id) = menu_event(MenuId::new(&item.menu_id)) else {
                panic!("{} is not a board item", item.menu_id);
            };
            assert_eq!(map.for_menu_id(id.as_ref()), Some(Action::Play(item.id)));
        }
        assert_eq!(map.for_menu_id("sound-999999"), None);
    }

    /// Runs the loop's deadlines with a fake clock: the mic poll
    /// (`mic_on`) and the presence tracker through the production
    /// [`schedule_background`], the report panel's probes while the window
    /// is shown, and a fake worker that answers each lookup 100 ms later
    /// from `device_at`. Returns `(time, presence)` at every wake-up.
    fn run_loop(
        mic_on: bool,
        window_shown: bool,
        device_at: impl Fn(Instant) -> bool,
        start: Instant,
        until: Instant,
    ) -> Vec<(Instant, Presence)> {
        use crate::config::MicConfig;
        use crate::mic_report::ReportRefresher;

        const ANSWER: Duration = Duration::from_millis(100);
        let mut tracker = PresenceTracker::new(true);
        tracker.set_target(MicConfig::default().target());
        let mut report = ReportRefresher::new();
        if window_shown {
            report.show();
        }
        let mut next_mic_poll = None;
        let mut pending: Option<(PresenceRequest, Instant)> = None;
        let mut seen = Vec::new();
        let mut now = start;
        while now < until {
            // The worker's answer, delivered as a loop event.
            if let Some((request, _)) = pending.take_if(|(_, at)| *at <= now) {
                let result = Ok(device_at(now).then(|| "CABLE Input".to_string()));
                tracker.finished(request.id, request.generation, &result, now);
            }
            // `about_to_wait`.
            let (_, mic_next) = mic_poll(mic_on, next_mic_poll, now);
            next_mic_poll = mic_next;
            // The production step: oversleeping the presence lookup would
            // show a change late and fail the five-second limit.
            let (request, mut next) = schedule_background(&mut tracker, mic_next, None, now);
            if let Some(request) = request {
                pending = Some((request, now + ANSWER));
            }
            if window_shown {
                if let Some(id) = report.poll(now) {
                    report.finished(id, now);
                }
                next = earliest(next, report.next_due(now));
            }
            seen.push((now, tracker.state()));
            // Asleep until the deadline or the worker's answer.
            let wake = earliest(next, pending.as_ref().map(|(_, at)| *at));
            now = wake.expect("the loop always has a wake-up").max(now);
        }
        seen
    }

    /// When the presence first reads `state` at or after `from`.
    fn first_seen(seen: &[(Instant, Presence)], from: Instant, state: Presence) -> Instant {
        seen.iter()
            .find(|(at, seen)| *at >= from && *seen == state)
            .map(|(at, _)| *at)
            .unwrap_or_else(|| panic!("{state:?} never seen after {from:?}"))
    }

    #[test]
    fn the_platform_setup_picks_the_install() {
        assert_eq!(
            install_kind(&DeviceSetup::Driver {
                hint: Text::MicHintMacos
            }),
            InstallKind::Driver
        );
        assert_eq!(install_kind(&DeviceSetup::VbCable), InstallKind::VbCable);
        assert_eq!(
            install_kind(&DeviceSetup::Hint(Text::MicHintLinux)),
            InstallKind::VbCable
        );
    }

    /// Records the shell's effect steps in order.
    #[derive(Default)]
    struct Recorder(Vec<String>);

    impl EffectSteps for Recorder {
        fn fresh_presence(&mut self) {
            self.0.push("fresh".into());
        }

        fn enable_mic(&mut self, kind: InstallKind) {
            self.0.push(format!("enable {kind:?}"));
        }

        fn arm_note(&mut self) {
            self.0.push("note".into());
        }
    }

    #[test]
    fn effects_are_carried_out_in_order_for_the_flow_that_asked() {
        let mut steps = Recorder::default();
        carry_out(
            InstallKind::Driver,
            vec![
                Effect::Run(1),
                Effect::ArmNote,
                Effect::FreshPresence,
                Effect::EnableMic,
            ],
            &mut steps,
        );
        carry_out(
            InstallKind::VbCable,
            vec![Effect::EnableMic, Effect::ArmNote],
            &mut steps,
        );
        assert_eq!(
            steps.0,
            ["note", "fresh", "enable Driver", "enable VbCable", "note"]
        );
    }

    #[test]
    fn the_driver_flow_drives_the_effects_through_to_the_mic() {
        use crate::config::MicConfig;
        use crate::install::driver_flow::{Cleanup, RestartRequest};

        let now = Instant::now();
        let target = MicConfig::default().target();
        let mut driver = DriverFlow::new();
        let Some(Effect::Run(attempt)) = driver.start(target, false, Presence::Absent, true) else {
            panic!("the click starts an attempt");
        };
        let mut steps = Recorder::default();
        for step in [
            DriverStep::Committed {
                pid: Some(9),
                restart: RestartRequest::Requested,
                cleanup: Cleanup::Done,
            },
            DriverStep::ServerReplaced,
        ] {
            let effects = driver.event(DriverEvent { attempt, step }, now);
            carry_out(InstallKind::Driver, effects, &mut steps);
        }
        let effects = driver.presence(Presence::Present, now);
        carry_out(InstallKind::Driver, effects, &mut steps);
        assert_eq!(steps.0, ["note", "fresh", "enable Driver"]);
    }

    /// A failed step gives the block's line in the window's language and the
    /// same English log line, whatever the language.
    #[test]
    fn a_failed_install_step_logs_english_and_shows_the_window_s_language() {
        use crate::install::driver::{Excerpt, TxStep, UnknownCause};
        use crate::install::flow::{InstallState, OfferNote};
        use crate::test_support::capture_logs;
        use crate::window::device_block;

        let cases = [
            (
                DriverStep::NotCommitted(TxStep::Copy),
                OfferNote::NotCommitted(TxStep::Copy),
                "INFO Sound-Babound Mic driver install attempt=1 step=NotCommitted(\"copy\")",
                "The installation stopped at the copy step. Nothing was changed: an installed \
                 driver was left as it was.",
                "Установка остановилась на шаге «копирование». Ничего не изменено: \
                 установленный драйвер оставлен как был.",
            ),
            (
                DriverStep::Failed(FailReason::CannotStart("no osascript".to_owned())),
                OfferNote::Failed(FailReason::CannotStart("no osascript".to_owned())),
                "ERROR the Sound-Babound Mic driver install failed: cannot start the installer: \
                 no osascript",
                "The installation failed: cannot start the installer: no osascript",
                "Установка не удалась: не удалось запустить установщик: no osascript",
            ),
            (
                DriverStep::Unknown(UnknownCause::Exited {
                    code: 1,
                    excerpt: Excerpt::Line("execution error".to_owned()),
                }),
                OfferNote::Unknown(UnknownCause::Exited {
                    code: 1,
                    excerpt: Excerpt::Line("execution error".to_owned()),
                }),
                "WARN the Sound-Babound Mic driver install's result is unknown: the installer \
                 exited with code 1: execution error",
                "The installer's result is unknown, so it is not known whether the driver files \
                 were copied: the installer exited with code 1: execution error",
                "Результат установщика неизвестен, поэтому неизвестно, были ли скопированы \
                 файлы драйвера: установщик завершился с кодом 1: execution error",
            ),
        ];
        for (step, note, log, english, russian) in cases {
            // The log line takes no language: it is English whatever the
            // window shows.
            let event = DriverEvent {
                attempt: 1,
                step: step.clone(),
            };
            assert_eq!(capture_logs(|| log_driver_step(&event)), [log]);
            let view = InstallView {
                state: InstallState::Offer { note: note.clone() },
                running: false,
            };
            for (lang, expected) in [(Lang::En, english), (Lang::Ru, russian)] {
                let lines = device_block::install_lines(&view, lang);
                assert_eq!(lines.lines.len(), 1, "{lang:?}");
                assert_eq!(lines.lines[0].text, expected, "{lang:?}");
            }
        }
        // The VB-CABLE step handler's log, in English.
        let event = InstallEvent {
            attempt: 2,
            step: Step::Failed(FailReason::NoFolder(OsError::os("denied"))),
        };
        assert_eq!(
            capture_logs(|| log_install_step(&event)),
            ["ERROR the VB-CABLE install failed: no install folder: denied"]
        );
    }

    /// Every app-written context of the VB-CABLE runner's OS failures, run
    /// through an attempt over the fake OS: the reason's English (today's
    /// text), the English log line, the English block line and an
    /// independently written Russian block line that holds no app-written
    /// English, only the fake OS text and the paths.
    #[test]
    fn every_os_failure_of_the_vbcable_runner_logs_english_and_shows_the_window_s_language() {
        use std::sync::Mutex;

        use crate::install::ElevationOwner;
        use crate::install::fake::{Call, FAKE_OS_TEXT, FakeOs, clean_pack, test_pin};
        use crate::install::flow::{InstallState, InstallView, OfferNote};
        use crate::install::os_error::OsStep;
        use crate::test_support::{TempDir, capture_logs};
        use crate::window::device_block;

        const ROOT: &str = r"C:\Users\Тест\AppData\Local\sound-babound\vbcable-install";
        const DIR: &str = r"C:\Users\Тест\AppData\Local\sound-babound\vbcable-install\attempt-1";
        const SETUP: &str = r"C:\Users\Тест\AppData\Local\sound-babound\vbcable-install\attempt-1\VBCABLE_Setup_x64.exe";
        let path = |text: &str| std::path::PathBuf::from(text);
        let os = |what: OsStep| OsError::new(what, FAKE_OS_TEXT);
        let bare = || OsError::os(FAKE_OS_TEXT);

        // The call that fails (and its number), the error it gives, the
        // reason the attempt fails with, its English and the Russian line.
        type Case = (
            Call,
            usize,
            OsError,
            fn(OsError) -> FailReason,
            String,
            String,
        );
        let cases: Vec<Case> = vec![
            (
                Call::LockMachine,
                0,
                bare(),
                FailReason::Lock,
                "cannot take the install lock: Access is denied. (os error 5)".to_owned(),
                "Установка не удалась: не удалось занять блокировку установки: \
                 Access is denied. (os error 5)"
                    .to_owned(),
            ),
            (
                Call::LockMachine,
                0,
                os(OsStep::CreateMutex),
                FailReason::Lock,
                "cannot take the install lock: cannot create the install mutex: \
                 Access is denied. (os error 5)"
                    .to_owned(),
                "Установка не удалась: не удалось занять блокировку установки: \
                 не удалось создать мьютекс установки: Access is denied. (os error 5)"
                    .to_owned(),
            ),
            (
                Call::LockMachine,
                0,
                OsError::app(OsStep::MutexNameNul),
                FailReason::Lock,
                "cannot take the install lock: the install mutex's name contains a NUL".to_owned(),
                "Установка не удалась: не удалось занять блокировку установки: \
                 имя мьютекса установки содержит символ NUL"
                    .to_owned(),
            ),
            (
                Call::WorkRoot,
                0,
                OsError::app(OsStep::NoLocalAppData),
                FailReason::Cleanup,
                "cannot clean up an earlier attempt: found no local app data directory".to_owned(),
                "Установка не удалась: не удалось убрать следы прошлой попытки: \
                 не найдена локальная папка данных приложений"
                    .to_owned(),
            ),
            (
                Call::WorkRoot,
                1,
                OsError::app(OsStep::NoLocalAppData),
                FailReason::NoFolder,
                "no install folder: found no local app data directory".to_owned(),
                "Установка не удалась: нет папки для установки: \
                 не найдена локальная папка данных приложений"
                    .to_owned(),
            ),
            (
                Call::WorkRoot,
                1,
                os(OsStep::Create(path(ROOT))),
                FailReason::NoFolder,
                format!("no install folder: cannot create {ROOT}: Access is denied. (os error 5)"),
                format!(
                    "Установка не удалась: нет папки для установки: не удалось создать {ROOT}: \
                     Access is denied. (os error 5)"
                ),
            ),
            (
                Call::CreatePrivateDir,
                0,
                os(OsStep::Create(path(DIR))),
                FailReason::CreateFolder,
                format!(
                    "cannot create the install folder: cannot create {DIR}: \
                     Access is denied. (os error 5)"
                ),
                format!(
                    "Установка не удалась: не удалось создать папку для установки: \
                     не удалось создать {DIR}: Access is denied. (os error 5)"
                ),
            ),
            (
                Call::CreatePrivateDir,
                1,
                bare(),
                FailReason::Extract,
                "Access is denied. (os error 5)".to_owned(),
                "Установка не удалась: не удалось распаковать пакет VB-CABLE: \
                 Access is denied. (os error 5)"
                    .to_owned(),
            ),
            (
                Call::WriteNew,
                0,
                os(OsStep::Write(path(SETUP))),
                FailReason::Extract,
                format!("cannot write {SETUP}: Access is denied. (os error 5)"),
                format!(
                    "Установка не удалась: не удалось распаковать пакет VB-CABLE: \
                     не удалось записать {SETUP}: Access is denied. (os error 5)"
                ),
            ),
            (
                Call::WriteNew,
                0,
                os(OsStep::Create(path(SETUP))),
                FailReason::Extract,
                format!("cannot create {SETUP}: Access is denied. (os error 5)"),
                format!(
                    "Установка не удалась: не удалось распаковать пакет VB-CABLE: \
                     не удалось создать {SETUP}: Access is denied. (os error 5)"
                ),
            ),
            (
                Call::OpenLocked,
                0,
                os(OsStep::Open(path(SETUP))),
                FailReason::Extract,
                format!("cannot open {SETUP}: Access is denied. (os error 5)"),
                format!(
                    "Установка не удалась: не удалось распаковать пакет VB-CABLE: \
                     не удалось открыть {SETUP}: Access is denied. (os error 5)"
                ),
            ),
            (
                Call::LockDir,
                0,
                os(OsStep::Read(path(DIR))),
                FailReason::Extract,
                format!("cannot read {DIR}: Access is denied. (os error 5)"),
                format!(
                    "Установка не удалась: не удалось распаковать пакет VB-CABLE: \
                     не удалось прочитать {DIR}: Access is denied. (os error 5)"
                ),
            ),
            (
                Call::LockDir,
                0,
                OsError::app(OsStep::NotPlainDir(path(DIR))),
                FailReason::Extract,
                format!("{DIR} is not a plain directory"),
                format!(
                    "Установка не удалась: не удалось распаковать пакет VB-CABLE: \
                     {DIR} не является обычной папкой"
                ),
            ),
            (
                Call::LaunchElevated,
                0,
                bare(),
                FailReason::Launch,
                "cannot start the VB-CABLE setup: Access is denied. (os error 5)".to_owned(),
                "Установка не удалась: не удалось запустить установщик VB-CABLE: \
                 Access is denied. (os error 5)"
                    .to_owned(),
            ),
            (
                Call::LaunchElevated,
                0,
                OsError::app(OsStep::PathHasNul(path(SETUP))),
                FailReason::Launch,
                format!("cannot start the VB-CABLE setup: {SETUP} contains a NUL"),
                format!(
                    "Установка не удалась: не удалось запустить установщик VB-CABLE: \
                     {SETUP} содержит символ NUL"
                ),
            ),
            (
                Call::LaunchElevated,
                0,
                OsError::app(OsStep::ArgsHaveNul),
                FailReason::Launch,
                "cannot start the VB-CABLE setup: the setup arguments contain a NUL".to_owned(),
                "Установка не удалась: не удалось запустить установщик VB-CABLE: \
                 аргументы установщика содержат символ NUL"
                    .to_owned(),
            ),
            (
                Call::LaunchElevated,
                0,
                OsError::app(OsStep::NoProcess),
                FailReason::Launch,
                "cannot start the VB-CABLE setup: the VB-CABLE setup started no process".to_owned(),
                "Установка не удалась: не удалось запустить установщик VB-CABLE: \
                 установщик VB-CABLE не запустил процесс"
                    .to_owned(),
            ),
            (
                Call::Wait,
                0,
                os(OsStep::Wait),
                FailReason::LostTrack,
                "lost track of the VB-CABLE setup: waiting for the VB-CABLE setup failed: \
                 Access is denied. (os error 5)"
                    .to_owned(),
                "Установка не удалась: связь с установщиком VB-CABLE потеряна: \
                 не удалось дождаться завершения установщика VB-CABLE: \
                 Access is denied. (os error 5)"
                    .to_owned(),
            ),
            (
                Call::Wait,
                0,
                os(OsStep::ExitCode),
                FailReason::LostTrack,
                "lost track of the VB-CABLE setup: cannot read the VB-CABLE setup's exit code: \
                 Access is denied. (os error 5)"
                    .to_owned(),
                "Установка не удалась: связь с установщиком VB-CABLE потеряна: \
                 не удалось прочитать код завершения установщика VB-CABLE: \
                 Access is denied. (os error 5)"
                    .to_owned(),
            ),
        ];
        for (call, nth, error, reason, english, russian) in cases {
            let tmp = TempDir::new("app-os-failure");
            let fake = FakeOs::new(tmp.path());
            fake.fail(call, nth, error.clone());
            let steps = Mutex::new(Vec::new());
            runner::attempt(
                &fake,
                &clean_pack(),
                &test_pin(),
                &ElevationOwner::new(),
                1,
                &|e: InstallEvent| steps.lock().unwrap().push(e.step),
            );
            let steps = steps.into_inner().unwrap();
            let failure = steps.last().cloned().unwrap();
            assert_eq!(
                failure,
                Step::Failed(reason(error.clone())),
                "{call:?} {error}"
            );
            assert!(fake.launches().len() <= 1, "{call:?}");
            assert!(!fake.machine_locked(), "{call:?}");
            let Step::Failed(failure) = failure else {
                unreachable!()
            };
            assert_eq!(failure.to_string(), english, "{call:?}");

            let event = InstallEvent {
                attempt: 1,
                step: Step::Failed(failure.clone()),
            };
            assert_eq!(
                capture_logs(|| log_install_step(&event)),
                [format!("ERROR the VB-CABLE install failed: {english}")],
                "{call:?}"
            );
            let view = InstallView {
                state: InstallState::Offer {
                    note: OfferNote::Failed(failure),
                },
                running: false,
            };
            for (lang, expected) in [
                (Lang::En, format!("The installation failed: {english}")),
                (Lang::Ru, russian.clone()),
            ] {
                let lines = device_block::install_lines(&view, lang);
                assert_eq!(lines.lines.len(), 1, "{call:?} {lang:?}");
                assert_eq!(lines.lines[0].text, expected, "{call:?} {lang:?}");
            }
        }
    }

    #[test]
    fn an_unstarted_driver_runner_names_why() {
        let never = |_: Box<dyn DriverBackend>, _: DriverPayload| -> std::io::Result<()> {
            panic!("nothing to run")
        };
        assert_eq!(
            start_driver_runner(None, None, never),
            Err(FailReason::DriverUnavailable)
        );
        assert_eq!(
            FailReason::DriverUnavailable.to_string(),
            "the driver install is not available on this system"
        );

        struct NoBackend;
        impl DriverBackend for NoBackend {
            fn run_elevated(
                &self,
                _: &str,
                _: &str,
            ) -> std::io::Result<crate::install::driver::RawOutcome> {
                Err(std::io::Error::other("not run"))
            }
            fn audio_server_pids(&self) -> std::io::Result<Vec<u32>> {
                Ok(Vec::new())
            }
            fn process_gone(&self, _: u32) -> bool {
                true
            }
        }
        let payload = || DriverPayload {
            source: PathBuf::from("/Sound-Babound.app/Contents/PlugIns/SoundBaboundMic.driver"),
            manifest: "sound-babound-mic-manifest 1\n",
        };
        // A backend but no payload.
        assert_eq!(
            start_driver_runner(Some(Box::new(NoBackend)), None, never),
            Err(FailReason::NoPayload)
        );
        // The runner's thread could not be spawned: its io error is the detail.
        assert_eq!(
            start_driver_runner(Some(Box::new(NoBackend)), Some(payload()), |_, _| {
                Err(std::io::Error::other("no threads left"))
            }),
            Err(FailReason::NoThread("no threads left".to_owned()))
        );
        // Both present and the runner started: the payload is handed over.
        let mut handed = None;
        assert_eq!(
            start_driver_runner(Some(Box::new(NoBackend)), Some(payload()), |_, p| {
                handed = Some(p.source);
                Ok(())
            }),
            Ok(())
        );
        assert_eq!(handed, Some(payload().source));
    }

    #[test]
    fn a_driver_runner_that_cannot_start_ends_the_attempt() {
        use crate::config::MicConfig;
        use crate::install::flow::{InstallState, OfferNote};

        // What `start_driver_install` sends when the runner cannot start:
        // the button is offered again, with the reason.
        let target = MicConfig::default().target();
        let mut driver = DriverFlow::new();
        let Some(Effect::Run(attempt)) =
            driver.start(target.clone(), false, Presence::Absent, true)
        else {
            panic!("the click starts an attempt");
        };
        let now = Instant::now();
        for step in unstarted_runner(FailReason::DriverUnavailable) {
            assert!(driver.event(DriverEvent { attempt, step }, now).is_empty());
        }
        assert_eq!(
            driver.view().state,
            InstallState::Offer {
                note: OfferNote::Failed(FailReason::DriverUnavailable)
            }
        );
        assert!(!driver.attempt_running());
        assert!(
            driver
                .start(target, false, Presence::Absent, true)
                .is_some()
        );
    }

    #[test]
    fn the_background_step_wakes_for_either_installs_deadline() {
        use crate::config::MicConfig;
        use crate::install::driver_flow::{Cleanup, RestartRequest};
        use crate::install::flow::DEVICE_WAIT;

        let now = Instant::now();
        let target = MicConfig::default().target();
        let mut vbcable = InstallFlow::new();
        let mut driver = DriverFlow::new();
        assert_eq!(installs_due(&vbcable, &driver), None);
        assert!(!installs_fast(&vbcable, &driver));

        // The VB-CABLE setup runs: its slow warning is due in minutes.
        let Some(Effect::Run(vb_attempt)) = vbcable.start(target.clone(), false) else {
            panic!("the click starts an attempt");
        };
        vbcable.event(
            InstallEvent {
                attempt: vb_attempt,
                step: Step::Installing,
            },
            now,
        );
        let slow = vbcable.next_due();
        assert!(slow.is_some_and(|at| at > now + DEVICE_WAIT));
        assert_eq!(installs_due(&vbcable, &driver), slow);

        // The driver was committed: its window ends sooner, and wins.
        let Some(Effect::Run(attempt)) = driver.start(target, false, Presence::Absent, true) else {
            panic!("the click starts an attempt");
        };
        driver.event(
            DriverEvent {
                attempt,
                step: DriverStep::Committed {
                    pid: Some(9),
                    restart: RestartRequest::Requested,
                    cleanup: Cleanup::Done,
                },
            },
            now,
        );
        let window = Some(now + DEVICE_WAIT);
        assert_eq!(installs_due(&vbcable, &driver), window);
        assert!(installs_fast(&vbcable, &driver));

        let mut tracker = PresenceTracker::new(true);
        tracker.set_target(MicConfig::default().target());
        let late = Some(now + Duration::from_secs(3600));
        let (request, _) =
            schedule_background(&mut tracker, late, installs_due(&vbcable, &driver), now);
        let request = request.expect("a new target's lookup is due at once");
        tracker.finished(request.id, request.generation, &Ok(None), now);
        tracker.set_fast(installs_fast(&vbcable, &driver));
        // The fast lookup comes before the window's end.
        let (_, next) =
            schedule_background(&mut tracker, late, installs_due(&vbcable, &driver), now);
        assert!(next.is_some_and(|at| at < now + DEVICE_WAIT), "{next:?}");
        // Without a lookup due sooner, the driver's window is the wake-up.
        let mut off = PresenceTracker::new(false);
        assert_eq!(
            schedule_background(&mut off, late, installs_due(&vbcable, &driver), now),
            (None, window)
        );
    }

    #[test]
    fn the_background_deadline_is_the_earliest_of_its_parts() {
        let now = Instant::now();
        let at = |ms| Some(now + Duration::from_millis(ms));
        assert_eq!(background_deadline(None, None, None), None);
        assert_eq!(background_deadline(at(30), at(20), at(10)), at(10));
        assert_eq!(background_deadline(at(30), at(10), at(20)), at(10));
        assert_eq!(background_deadline(at(10), None, at(20)), at(10));
        assert_eq!(background_deadline(None, at(20), None), at(20));
        assert_eq!(background_deadline(None, None, at(5)), at(5));
    }

    #[test]
    fn the_background_step_requests_the_due_lookup_and_wakes_for_the_presence() {
        use crate::config::MicConfig;
        use crate::presence::{PRESENCE_INTERVAL, PRESENCE_STALE};

        let now = Instant::now();
        let late = Some(now + Duration::from_secs(60));
        let mut tracker = PresenceTracker::new(true);
        tracker.set_target(MicConfig::default().target());
        // A new target: the lookup is due at once and goes in flight. The
        // presence is unknown until its answer, which wakes the loop, so the
        // later deadlines stand.
        let (request, next) = schedule_background(&mut tracker, late, late, now);
        let request = request.expect("a new target's lookup is due at once");
        assert_eq!(next, late);
        // In flight: nothing more is requested.
        assert_eq!(schedule_background(&mut tracker, late, None, now).0, None);
        // Answered: the next lookup is the next wake-up.
        tracker.finished(request.id, request.generation, &Ok(None), now);
        let due = now + PRESENCE_INTERVAL;
        assert_eq!(
            schedule_background(&mut tracker, late, late, now),
            (None, Some(due))
        );
        // At that wake-up the lookup goes out, and with a known presence the
        // loop wakes again when it would turn stale.
        let (request, next) = schedule_background(&mut tracker, late, late, due);
        assert!(request.is_some());
        assert_eq!(next, Some(due + PRESENCE_STALE));
        // Earlier mic and install deadlines still win.
        let soon = Some(now + Duration::from_millis(10));
        assert_eq!(schedule_background(&mut tracker, soon, late, now).1, soon);
        assert_eq!(schedule_background(&mut tracker, late, soon, now).1, soon);
        // A tracker that does not apply adds nothing.
        let mut off = PresenceTracker::new(false);
        assert_eq!(schedule_background(&mut off, None, None, now), (None, None));
    }

    #[test]
    fn presence_changes_show_within_five_seconds_whatever_the_mic_and_window() {
        let limit = Duration::from_secs(5);
        for mic_on in [false, true] {
            for window_shown in [false, true] {
                let start = Instant::now();
                let appears = start + Duration::from_millis(3_250);
                let disappears = start + Duration::from_millis(17_700);
                let device_at = |at: Instant| at >= appears && at < disappears;
                let seen = run_loop(
                    mic_on,
                    window_shown,
                    device_at,
                    start,
                    start + Duration::from_secs(30),
                );
                let case = format!("mic on {mic_on}, window shown {window_shown}");
                assert!(
                    first_seen(&seen, start, Presence::Absent) < appears,
                    "{case}"
                );
                let present = first_seen(&seen, appears, Presence::Present);
                assert!(
                    present - appears <= limit,
                    "{case}: {:?}",
                    present - appears
                );
                let absent = first_seen(&seen, disappears, Presence::Absent);
                assert!(
                    absent - disappears <= limit,
                    "{case}: {:?}",
                    absent - disappears
                );
            }
        }
    }

    #[test]
    fn the_window_state_follows_existence_and_minimization() {
        assert_eq!(window_state(false, None), WindowState::None);
        assert_eq!(window_state(false, Some(true)), WindowState::None);
        assert_eq!(window_state(true, Some(true)), WindowState::Minimized);
        assert_eq!(window_state(true, Some(false)), WindowState::Visible);
        // A platform that cannot tell (Wayland) counts as visible.
        assert_eq!(window_state(true, None), WindowState::Visible);
    }
}
