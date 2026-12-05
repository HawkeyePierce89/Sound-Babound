//! Tray mode: a menu bar / notification area icon whose menu lists the
//! sounds, plus global hotkeys.
//!
//! All UI objects live on the main thread inside the tao event loop. Menu
//! and hotkey events, and the virtual mic worker's replies, are forwarded
//! into the loop as user events through an [`EventLoopProxy`]; what they do
//! is decided by [`actions`], the [`Controller`] and [`WithVirtualMic`].

use std::fs::File;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use babound_engine::{Engine, MicStatus};
use global_hotkey::{GlobalHotKeyEvent, HotKeyState};
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder};

use crate::actions::{self, Action, AudioControl, MENU_OPEN};
use crate::controller::{ConfigState, Controller, HotkeyGeneration, Hotkeys};
use crate::instance::{self, Election, Instance};
use crate::lifecycle::{Shutdown, ShutdownSteps};
use crate::tray::{TrayEntry, TrayHost, TrayModel, tray_mic_status};
use crate::virtual_mic::{DeviceReply, DeviceWorker, WithVirtualMic};
use crate::{paths, platform};

/// Tooltip of the tray icon.
const TOOLTIP: &str = "Sound-Babound";

/// How often the mic status line is refreshed while the mic is enabled.
const MIC_POLL: Duration = Duration::from_secs(1);

/// How often a master gain the engine rejected is sent again.
const GAIN_RETRY: Duration = Duration::from_millis(100);

/// The engine, with the virtual device the app creates itself on Linux,
/// which a worker thread creates and unloads.
type TrayAudio = WithVirtualMic<Engine, DeviceWorker>;

/// Events forwarded into the event loop.
#[derive(Debug)]
enum UserEvent {
    Menu(MenuId),
    /// A hotkey press, stamped with the suspension generation current when
    /// it was forwarded.
    HotKey {
        id: u32,
        generation: u64,
    },
    /// A reply from the virtual mic worker thread.
    Device(DeviceReply),
    /// A second launch asked to show the app, with its activation token.
    Show {
        token: Option<String>,
    },
    /// The tray's "Open Sound-Babound" was clicked.
    Open,
}

/// Runs the tray app until "Quit".
///
/// Startup: elect the single instance first (a second launch asks the
/// running one to show itself and returns), create the default config if
/// missing, start the engine, then
/// start the [`Controller`], which loads the config (the built-in default
/// config is used if the file is unreadable or malformed) and applies its
/// master gain and mic settings (creating the Linux virtual device first
/// when the mic is enabled), then run the event loop. The tray and the
/// hotkeys are created once the loop has started. The config path is kept
/// even after a fallback, so "Reload config" works and a fixed file can be
/// reloaded.
pub fn run() -> Result<()> {
    let token = platform::launch_activation_token();
    let (guard, listener) = match instance::elect_here(token.as_deref())? {
        Election::Owner { guard, listener } => (guard, listener),
        Election::Delivered => {
            tracing::info!("Sound-Babound is already running; asked it to show itself");
            return Ok(());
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

    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    platform::prepare_event_loop(&mut event_loop);
    // Replies sent before the loop runs wait in its queue. A send fails
    // only once the loop has ended, when nothing is left to tell.
    let reply_proxy = event_loop.create_proxy();
    let worker = DeviceWorker::spawn(platform::create_virtual_mic, move |reply| {
        let _ = reply_proxy.send_event(UserEvent::Device(reply));
    })?;
    let audio: TrayAudio = WithVirtualMic::new(engine, worker);
    let controller = Controller::start(config_path, audio, platform::microphone_access)?;
    // Before the loop runs: the tray and the hotkeys only appear in it.
    forward_events(event_loop.create_proxy(), controller.hotkey_generation());
    let show_proxy = event_loop.create_proxy();
    let instance = Instance::serve(guard, listener, std::process::id(), move |token| {
        show_proxy.send_event(UserEvent::Show { token }).is_ok()
    })?;

    let mut app = TrayApp {
        controller,
        tray: None,
        mic_label: String::new(),
        next_mic_poll: None,
        instance: Some(instance),
        shutdown: Shutdown::new(),
    };
    app.mic_label = app.current_mic_label();
    event_loop.run(move |event, _target, control_flow| {
        match event {
            Event::NewEvents(StartCause::Init) => {
                *control_flow = ControlFlow::Wait;
                if let Err(err) = app.init() {
                    tracing::error!("{err:#}");
                    app.quit(control_flow, 1);
                }
            }
            Event::UserEvent(UserEvent::Menu(id)) => {
                if let Some(action) = app.controller.map().for_menu_id(id.as_ref()) {
                    app.dispatch(action, control_flow);
                }
            }
            Event::UserEvent(UserEvent::HotKey { id, generation }) => {
                if !app.controller.accepts_hotkey(generation) {
                    tracing::debug!(id, generation, "stale hotkey press dropped");
                } else if let Some(action) = app.controller.map().for_hotkey(id) {
                    app.dispatch(action, control_flow);
                }
            }
            Event::UserEvent(UserEvent::Device(reply)) => app.on_device_reply(reply),
            Event::UserEvent(UserEvent::Show { token }) => tracing::info!(
                token = token.is_some(),
                "another launch asked to show the app; it has no window yet"
            ),
            Event::UserEvent(UserEvent::Open) => {
                tracing::info!("\"Open Sound-Babound\" clicked; the app has no window yet");
            }
            _ => {}
        }
        app.schedule_wake(control_flow);
    })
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

/// When a master gain the engine rejected is retried next: `None` with
/// nothing pending. Pure.
fn gain_retry_deadline(pending: bool, now: Instant) -> Option<Instant> {
    pending.then(|| now + GAIN_RETRY)
}

/// The earlier of two optional deadlines. Pure.
fn earliest(a: Option<Instant>, b: Option<Instant>) -> Option<Instant> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// The event loop's control flow for the next wake-up deadline.
fn control_flow_for(next: Option<Instant>) -> ControlFlow {
    next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil)
}

/// The loop event of a menu click. Pure. "Open Sound-Babound" is the show
/// request [`UserEvent::Open`]; every other item goes to the board's
/// [`ActionMap`](actions::ActionMap).
fn menu_event(id: MenuId) -> UserEvent {
    if id.as_ref() == MENU_OPEN {
        UserEvent::Open
    } else {
        UserEvent::Menu(id)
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

/// The tao tray icon, showing a [`TrayModel`].
struct TaoTray {
    icon: TrayIcon,
    /// The model the menu shows.
    model: TrayModel,
    /// The menu's items, one per entry of `model` (`None` for a separator).
    items: Vec<Option<MenuItem>>,
}

impl TaoTray {
    /// Creates the tray icon with the menu of `model`.
    fn create(model: &TrayModel) -> Result<TaoTray> {
        let (menu, items) = build_menu(model)?;
        let builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(TOOLTIP);
        let icon = platform::with_tray_icon(builder)?
            .build()
            .context("failed to create the tray icon")?;
        Ok(TaoTray {
            icon,
            model: model.clone(),
            items,
        })
    }
}

impl TrayHost for TaoTray {
    /// Updates texts and enabled states in place while the entries keep
    /// their ids and order (a mic status change, the mic toggle), so an open
    /// menu is not replaced; otherwise builds a new menu.
    fn set_model(&mut self, model: &TrayModel) {
        if *model == self.model {
            return;
        }
        if self.model.same_shape(model) {
            for ((old, new), item) in self
                .model
                .entries
                .iter()
                .zip(&model.entries)
                .zip(&self.items)
            {
                if let (TrayEntry::Item(old), TrayEntry::Item(new), Some(item)) = (old, new, item) {
                    if old.text != new.text {
                        item.set_text(&new.text);
                    }
                    if old.enabled != new.enabled {
                        item.set_enabled(new.enabled);
                    }
                }
            }
        } else {
            match build_menu(model) {
                Ok((menu, items)) => {
                    self.icon.set_menu(Some(Box::new(menu)));
                    self.items = items;
                }
                Err(err) => {
                    tracing::error!("{err:#}; the tray menu was not updated");
                    return;
                }
            }
        }
        self.model = model.clone();
    }
}

/// Builds the tray menu of `model`, with its items in entry order (`None`
/// for a separator).
fn build_menu(model: &TrayModel) -> Result<(Menu, Vec<Option<MenuItem>>)> {
    let menu = Menu::new();
    let mut items = Vec::with_capacity(model.entries.len());
    for entry in &model.entries {
        match entry {
            TrayEntry::Separator => {
                menu.append(&PredefinedMenuItem::separator())?;
                items.push(None);
            }
            TrayEntry::Item(entry) => {
                let item = match &entry.id {
                    Some(id) => MenuItem::with_id(id.as_str(), &entry.text, entry.enabled, None),
                    None => MenuItem::new(&entry.text, entry.enabled, None),
                };
                menu.append(&item)?;
                items.push(Some(item));
            }
        }
    }
    Ok((menu, items))
}

/// Everything the event loop owns.
struct TrayApp {
    /// The committed config, the audio (taken on quit) and the hotkeys.
    controller: Controller<TrayAudio>,
    /// Kept alive for as long as the icon should be shown.
    tray: Option<TaoTray>,
    /// The text the mic status line shows.
    mic_label: String,
    /// When the mic status line is refreshed next; `None` with the mic off.
    next_mic_poll: Option<Instant>,
    /// The single-instance lock and listener; taken on quit.
    instance: Option<Instance<File>>,
    /// The shutdown, run once by the first quit.
    shutdown: Shutdown,
}

impl TrayApp {
    /// Creates the tray icon and registers the hotkeys. Runs once the event
    /// loop has started, as the tray requires on macOS.
    fn init(&mut self) -> Result<()> {
        self.tray = Some(TaoTray::create(&self.tray_model())?);
        self.controller.install_hotkeys(Hotkeys::start());
        tracing::info!(
            sounds = self.controller.map().sound_items().len(),
            hotkeys = self.controller.hotkey_count(),
            refused = self.controller.refused().len(),
            "tray ready"
        );
        Ok(())
    }

    fn dispatch(&mut self, action: Action, control_flow: &mut ControlFlow) {
        tracing::debug!(?action, "action");
        match action {
            Action::Play(id) => self.controller.play(id),
            Action::StopAll => {
                if let Some(audio) = self.controller.audio()
                    && !audio.control().stop_all()
                {
                    tracing::warn!("engine command queue is full; stop all dropped");
                }
            }
            Action::ToggleMic => self.toggle_mic(),
            Action::Reload => self.reload(),
            Action::OpenConfigFolder => open_config_folder(),
            Action::Quit => self.quit(control_flow, 0),
        }
    }

    /// Re-reads the config and swaps hotkeys, menu and sounds. On any error
    /// the previous config stays in effect. Playing voices continue.
    fn reload(&mut self) {
        match self.controller.reload() {
            Ok(_invalidated) => {
                let map = self.controller.map();
                tracing::info!(
                    sounds = map.sound_items().len(),
                    hotkeys = self.controller.hotkey_count(),
                    refused = self.controller.refused().len(),
                    master_gain = map.master_gain(),
                    "config reloaded"
                );
            }
            Err(err) => tracing::error!("{err:#}; keeping the previous config"),
        }
        // Also after a failure: a file that no longer loads disables the
        // mic toggle.
        self.refresh_mic_status();
    }

    /// The tray menu for the committed board and the current status line.
    fn tray_model(&self) -> TrayModel {
        let broken = matches!(self.controller.config_state(), ConfigState::Broken { .. });
        TrayModel::new(self.controller.map(), &self.mic_label, broken)
    }

    /// Shows the current [`TrayModel`] in the tray (unchanged entries stay).
    fn refresh_tray(&mut self) {
        let model = self.tray_model();
        if let Some(tray) = &mut self.tray {
            tray.set_model(&model);
        }
    }

    /// Flips the mic, saves it and applies it, then updates the tray. A
    /// failed save changes nothing.
    fn toggle_mic(&mut self) {
        if let Err(err) = self.controller.toggle_mic() {
            tracing::error!("{err:#}; the mic setting is unchanged");
        }
        self.refresh_mic_status();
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

    /// The status line's text for the engine's current mic status.
    fn current_mic_label(&self) -> String {
        actions::mic_status_label(&self.mic_status(), platform::virtual_mic_not_found())
    }

    /// Updates the status line and the rest of the tray. A changed status
    /// is logged; one to an active mic sink also logs how to use it.
    fn refresh_mic_status(&mut self) {
        let status = self.mic_status();
        let label = actions::mic_status_label(&status, platform::virtual_mic_not_found());
        if label != self.mic_label {
            tracing::info!("{label}");
            if matches!(status, MicStatus::Active { .. }) {
                tracing::info!("{}", platform::virtual_mic_hint());
            }
            self.mic_label = label;
        }
        self.refresh_tray();
    }

    /// Retries a rejected master gain, refreshes the mic status when due
    /// and sets the event loop to wake for the next of both: the gain retry
    /// while one is pending, and the mic refresh while the mic is enabled or
    /// while a retired virtual device waits for a mic stream that did not
    /// stop in time. Leaves an exit alone.
    fn schedule_wake(&mut self, control_flow: &mut ControlFlow) {
        if matches!(control_flow, ControlFlow::ExitWithCode(_)) {
            return;
        }
        let Some(audio) = self.controller.audio() else {
            return;
        };
        let now = Instant::now();
        let (refresh, next) = mic_poll(
            self.controller.map().mic().enabled || audio.has_retired_device(),
            self.next_mic_poll,
            now,
        );
        if refresh {
            if let Some(audio) = self.controller.audio_mut() {
                audio.release_retired();
                if let Err(err) = audio.resume_mic() {
                    tracing::error!("{err:#}; the mic path did not start");
                }
            }
            self.controller.recheck_capture();
            self.restore_virtual_mic();
            self.refresh_mic_status();
        }
        self.next_mic_poll = next;
        let gain = gain_retry_deadline(self.controller.retry_gain(), now);
        *control_flow = control_flow_for(earliest(next, gain));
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

    /// Runs the one shutdown ([`Shutdown`], idempotent: a second quit does
    /// nothing) and leaves the event loop with `code`.
    fn quit(&mut self, control_flow: &mut ControlFlow, code: i32) {
        let TrayApp {
            controller,
            tray,
            instance,
            shutdown,
            ..
        } = self;
        shutdown.run(&mut TrayShutdown {
            controller,
            tray,
            instance,
            control_flow,
            code,
        });
    }
}

/// The old tray's shutdown steps. It has no window, audition or hotkey
/// capture, so those steps only do the tray's part.
struct TrayShutdown<'a> {
    controller: &'a mut Controller<TrayAudio>,
    tray: &'a mut Option<TaoTray>,
    instance: &'a mut Option<Instance<File>>,
    control_flow: &'a mut ControlFlow,
    code: i32,
}

impl ShutdownSteps for TrayShutdown<'_> {
    /// Later launches get `QUITTING`; edits and reloads are refused.
    fn stop_accepting(&mut self) {
        if let Some(instance) = self.instance.as_ref() {
            instance.begin_shutdown();
        }
        self.controller.begin_shutdown();
    }

    fn settle_writes(&mut self) {
        self.controller.settle_writes();
    }

    /// No capture in the old tray; the hotkeys are unregistered.
    fn cancel_capture_and_hotkeys(&mut self) {
        self.controller.unregister_hotkeys();
    }

    /// No auditions in the old tray.
    fn stop_audition(&mut self) {}

    /// No window in the old tray; the icon is removed.
    fn close_window_and_tray(&mut self) {
        *self.tray = None;
    }

    /// Shuts the engine down, then drops the virtual device (or leaves it
    /// loaded if a mic stream did not stop in time).
    fn shutdown_audio(&mut self) {
        if let Some(audio) = self.controller.take_audio() {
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
        *self.control_flow = ControlFlow::ExitWithCode(self.code);
    }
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
    fn the_open_item_posts_a_show_request_and_the_rest_go_to_the_board() {
        assert!(matches!(
            menu_event(MenuId::new(MENU_OPEN)),
            UserEvent::Open
        ));
        for id in [actions::MENU_QUIT, actions::MENU_TOGGLE_MIC, "sound-3"] {
            match menu_event(MenuId::new(id)) {
                UserEvent::Menu(menu) => assert_eq!(menu.as_ref(), id),
                other => panic!("{id}: {other:?}"),
            }
        }
    }
}
