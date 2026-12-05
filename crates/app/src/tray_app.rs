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

use crate::actions::{
    self, Action, ActionMap, AudioControl, MENU_OPEN_CONFIG, MENU_QUIT, MENU_RELOAD, MENU_STOP_ALL,
    MENU_TOGGLE_MIC,
};
use crate::controller::{Controller, HotkeyGeneration, Hotkeys};
use crate::instance::{self, Election, Instance};
use crate::lifecycle::{Shutdown, ShutdownSteps};
use crate::virtual_mic::{DeviceReply, DeviceWait, DeviceWorker, WithVirtualMic};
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
        mic_items: None,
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

/// The tray's mic status: the virtual mic's wait state while the mic path
/// waits for its device, otherwise the engine's status (asked only then).
/// Pure.
///
/// A device being created (or a stopped mic stream that has yet to end)
/// shows as starting; a failed create shows as not found for its pattern,
/// which makes the mic poll retry it.
fn tray_mic_status(wait: Option<DeviceWait<'_>>, engine: impl FnOnce() -> MicStatus) -> MicStatus {
    match wait {
        Some(DeviceWait::Pending) => MicStatus::Starting,
        Some(DeviceWait::Unavailable(pattern)) => MicStatus::NotFound(pattern.to_string()),
        None => engine(),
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

/// Sends menu clicks and hotkey presses into the event loop. Each press is
/// stamped with the suspension generation of the moment, so the loop can
/// drop a press made before a suspension.
fn forward_events(proxy: EventLoopProxy<UserEvent>, generation: HotkeyGeneration) {
    // The handlers must be `Sync`; the proxy only promises `Send`.
    let menu_proxy = Mutex::new(proxy.clone());
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        if let Ok(proxy) = menu_proxy.lock() {
            let _ = proxy.send_event(UserEvent::Menu(event.id));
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

/// The menu items whose text follows the mic state.
struct MicItems {
    /// The disabled status line.
    status: MenuItem,
    /// "Mic to call: on/off".
    toggle: MenuItem,
}

/// Builds the tray menu: the sounds, the mic status and toggle, then the
/// fixed items. `mic_label` is the status line's text.
fn build_menu(map: &ActionMap, mic_label: &str) -> Result<(Menu, MicItems)> {
    let menu = Menu::new();
    if map.sound_items().is_empty() {
        menu.append(&MenuItem::new("No sounds configured", false, None))?;
    }
    for (id, label, enabled) in sound_entries(map) {
        menu.append(&MenuItem::with_id(id, label, enabled, None))?;
    }
    menu.append(&PredefinedMenuItem::separator())?;
    let mic = MicItems {
        status: MenuItem::new(mic_label, false, None),
        toggle: MenuItem::with_id(
            MENU_TOGGLE_MIC,
            actions::mic_toggle_label(map.mic().enabled),
            true,
            None,
        ),
    };
    menu.append(&mic.status)?;
    menu.append(&mic.toggle)?;
    menu.append(&PredefinedMenuItem::separator())?;
    for (id, label) in [
        (MENU_STOP_ALL, "Stop all"),
        (MENU_RELOAD, "Reload config"),
        (MENU_OPEN_CONFIG, "Open config folder"),
    ] {
        menu.append(&MenuItem::with_id(id, label, true, None))?;
    }
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&MenuItem::with_id(MENU_QUIT, "Quit", true, None))?;
    Ok((menu, mic))
}

/// The sound items of the menu, in display order: `(menu id, label,
/// enabled)`. A sound that cannot play is listed disabled. Pure.
fn sound_entries(map: &ActionMap) -> Vec<(&str, &str, bool)> {
    map.sound_items()
        .iter()
        .map(|item| {
            (
                item.menu_id.as_str(),
                item.label.as_str(),
                item.unplayable.is_none(),
            )
        })
        .collect()
}

/// Everything the event loop owns.
struct TrayApp {
    /// The committed config, the audio (taken on quit) and the hotkeys.
    controller: Controller<TrayAudio>,
    /// Kept alive for as long as the icon should be shown.
    tray: Option<TrayIcon>,
    /// The current menu's mic items; `None` until the tray exists.
    mic_items: Option<MicItems>,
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
        let (menu, mic_items) = build_menu(self.controller.map(), &self.mic_label)?;
        self.mic_items = Some(mic_items);
        let builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(TOOLTIP);
        let tray = platform::with_tray_icon(builder)?
            .build()
            .context("failed to create the tray icon")?;
        self.tray = Some(tray);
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
                self.rebuild_menu();
                self.refresh_mic_status();
            }
            Err(err) => tracing::error!("{err:#}; keeping the previous config"),
        }
    }

    /// Replaces the tray menu with one built from the current board.
    fn rebuild_menu(&mut self) {
        let Some(tray) = &self.tray else {
            return;
        };
        match build_menu(self.controller.map(), &self.mic_label) {
            Ok((menu, mic_items)) => {
                tray.set_menu(Some(Box::new(menu)));
                self.mic_items = Some(mic_items);
            }
            Err(err) => tracing::error!("{err:#}; the tray menu was not updated"),
        }
    }

    /// Flips the mic, saves it and applies it, then updates both mic items.
    /// A failed save changes nothing.
    fn toggle_mic(&mut self) {
        match self.controller.toggle_mic() {
            Ok(enabled) => {
                if let Some(items) = &self.mic_items {
                    items.toggle.set_text(actions::mic_toggle_label(enabled));
                }
            }
            Err(err) => tracing::error!("{err:#}; the mic setting is unchanged"),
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

    /// Updates the status line, only if its text changed. A change is
    /// logged; one to an active mic sink also logs how to use it.
    fn refresh_mic_status(&mut self) {
        let status = self.mic_status();
        let label = actions::mic_status_label(&status, platform::virtual_mic_not_found());
        if label == self.mic_label {
            return;
        }
        tracing::info!("{label}");
        if matches!(status, MicStatus::Active { .. }) {
            tracing::info!("{}", platform::virtual_mic_hint());
        }
        if let Some(items) = &self.mic_items {
            items.status.set_text(&label);
        }
        self.mic_label = label;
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
    tray: &'a mut Option<TrayIcon>,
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
    use global_hotkey::hotkey::{Code, HotKey, Modifiers};

    use super::*;

    fn key(code: Code) -> HotKey {
        HotKey::new(Some(Modifiers::SHIFT), code)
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

    #[test]
    fn the_menu_lists_the_sound_list_by_id_with_unplayable_sounds_disabled() {
        let raw = crate::config::parse(
            "[[sound]]\nname = \"Gone\"\npath = \"builtin:nope\"\n\
             [[sound]]\nname = \"Bell\"\npath = \"builtin:bell\"\nhotkey = \"Shift+1\"\n\
             [[sound]]\nname = \"Chime\"\npath = \"builtin:demo\"\n",
        )
        .unwrap();
        let board = crate::actions::Soundboard::load(&raw, std::path::Path::new("/cfg"));
        let map = board.map();
        let entries = sound_entries(map);
        let labels: Vec<&str> = entries.iter().map(|(_, label, _)| *label).collect();
        let mut expected: Vec<&str> = crate::config::listed_builtins()
            .iter()
            .map(|builtin| builtin.label)
            .collect();
        expected.extend(["Gone", "Chime"]);
        assert_eq!(labels, expected);
        for ((id, _, enabled), item) in entries.iter().zip(map.sound_items()) {
            assert_eq!(*id, format!("sound-{}", item.id));
            assert_eq!(map.for_menu_id(id), Some(Action::Play(item.id)));
            assert_eq!(*enabled, item.label != "Gone", "{}", item.label);
        }
        // The canonical Bell row holds the entry's hotkey.
        let bell = map
            .sound_items()
            .iter()
            .find(|item| item.label == "Bell")
            .unwrap();
        assert_eq!(
            map.for_hotkey(key(Code::Digit1).id()),
            Some(Action::Play(bell.id))
        );
    }
}
