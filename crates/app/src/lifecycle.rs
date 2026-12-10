//! The window lifecycle and the shutdown sequence, as pure decisions.
//!
//! - [`close_decision`]: what closing the window does.
//! - [`open_ops`]: the window operations that show the app (a launch, a
//!   second launch's show request, a tray or Dock click).
//! - [`HideOps`]: what hiding the window tears down. Hiding destroys the
//!   window on every platform; tray playback keeps running.
//! - [`Shutdown`]: the one idempotent shutdown, run over [`ShutdownSteps`]
//!   in a fixed order.
//!
//! The shell carries the operations out; nothing here touches a window.

/// What closing the window does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseDecision {
    /// Hide the window; the app keeps running in the tray.
    Hide,
    /// Quit the app.
    Quit,
}

/// What closing the window does, from the committed `minimize_to_tray`
/// (true for a missing key and for the fallback board). Pure.
pub fn close_decision(minimize_to_tray: bool) -> CloseDecision {
    if minimize_to_tray {
        CloseDecision::Hide
    } else {
        CloseDecision::Quit
    }
}

/// The main window, as the shell sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowState {
    /// No window (never opened, or hidden, which destroys it).
    None,
    /// A window that is not minimized; it may be behind other windows.
    Visible,
    /// A minimized window.
    Minimized,
}

/// The windowing platform, for what showing a window takes there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenPlatform {
    #[allow(dead_code)] // Only macOS constructs it.
    MacOs,
    #[allow(dead_code)] // Only Windows constructs it.
    Windows,
    #[allow(dead_code)] // Only Linux (and other OSes) construct it.
    X11,
    /// Native Wayland: no app can unminimize or focus its own window; the
    /// compositor decides, given an activation token.
    #[allow(dead_code)] // Only Linux constructs it.
    Wayland,
}

/// One operation of showing the app, carried out in order by the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowOp {
    /// macOS: switch to the `Regular` activation policy (a Dock and
    /// Cmd+Tab entry while a window exists).
    SetRegular,
    /// macOS: activate the app.
    Activate,
    /// Create the window, with the activation token if there is one.
    Create { token: Option<String> },
    /// Native Wayland: destroy the existing window and create it again with
    /// the token, the only way to have the compositor activate it.
    Recreate { token: String },
    /// Unminimize the existing window.
    Unminimize,
    /// Focus the existing window.
    Focus,
    /// Windows and X11: request the user's attention if the window did not
    /// get the focus (the OS may refuse a background process the focus).
    RequestAttentionIfUnfocused,
    /// Native Wayland: request the user's attention.
    RequestAttention,
}

/// The operations that show the app, given the window's state, the
/// platform and the launch's activation token. Pure; never empty.
///
/// - macOS: `SetRegular` and `Activate` first.
/// - No window: create one, with the token.
/// - An existing window: unminimize it, then focus it. A visible window
///   is unminimized too: the shell's idea of minimized can be stale, and
///   unminimizing a window that is not minimized does nothing.
/// - Windows and X11: request attention when the focus is not gained.
/// - Native Wayland: an existing window is created again with the token if
///   there is one, otherwise it requests attention; the focus is left to
///   the compositor.
pub fn open_ops(window: WindowState, platform: OpenPlatform, token: Option<&str>) -> Vec<WindowOp> {
    let mut ops = Vec::new();
    if platform == OpenPlatform::MacOs {
        ops.extend([WindowOp::SetRegular, WindowOp::Activate]);
    }
    match (window, platform) {
        (WindowState::None, _) => ops.push(WindowOp::Create {
            token: token.map(str::to_string),
        }),
        (WindowState::Visible | WindowState::Minimized, OpenPlatform::Wayland) => {
            ops.push(match token {
                Some(token) => WindowOp::Recreate {
                    token: token.to_string(),
                },
                None => WindowOp::RequestAttention,
            });
        }
        (WindowState::Visible | WindowState::Minimized, _) => {
            ops.extend([WindowOp::Unminimize, WindowOp::Focus]);
        }
    }
    if matches!(platform, OpenPlatform::Windows | OpenPlatform::X11) {
        ops.push(WindowOp::RequestAttentionIfUnfocused);
    }
    ops
}

/// One step of hiding the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HideOp {
    /// Stop the audition and reap its child.
    StopAudition,
    /// End a requested or armed hotkey capture, resuming the hotkeys once.
    EndCapture,
    /// Drop the window's drafts (names and hotkeys being edited).
    DropDrafts,
    /// Forget the window's async tags (a file picker or a probe whose
    /// result would now land on no window).
    ForgetAsyncTags,
    /// Destroy the window, its GL surface and its context.
    DestroyWindow,
    /// macOS: switch back to the `Accessory` activation policy.
    SetAccessory,
}

/// What hiding the window does, carried out by the shell's [`HideSteps`].
pub trait HideSteps {
    fn stop_audition(&mut self);
    /// Ends the capture, if any; returns whether the hotkeys must be
    /// resumed (`HotkeyCapture::end(CaptureEnd::Hide)`).
    fn end_capture(&mut self) -> bool;
    /// Registers the latest committed bindings again
    /// (`Controller::resume`).
    fn resume_hotkeys(&mut self);
    fn drop_drafts(&mut self);
    fn forget_async_tags(&mut self);
    fn destroy_window(&mut self);
    fn set_accessory(&mut self);
}

/// Hiding the window: the steps for one platform. Pure. Tray playback,
/// the hotkeys (once resumed) and the engine keep running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HideOps {
    ops: Vec<HideOp>,
}

impl HideOps {
    pub fn new(platform: OpenPlatform) -> HideOps {
        let mut ops = vec![
            HideOp::StopAudition,
            HideOp::EndCapture,
            HideOp::DropDrafts,
            HideOp::ForgetAsyncTags,
            HideOp::DestroyWindow,
        ];
        if platform == OpenPlatform::MacOs {
            ops.push(HideOp::SetAccessory);
        }
        HideOps { ops }
    }

    #[cfg(test)]
    pub fn ops(&self) -> &[HideOp] {
        &self.ops
    }

    /// Carries the steps out in order. An ended capture resumes the
    /// hotkeys exactly once.
    pub fn run(&self, steps: &mut impl HideSteps) {
        for op in &self.ops {
            match op {
                HideOp::StopAudition => steps.stop_audition(),
                HideOp::EndCapture => {
                    if steps.end_capture() {
                        steps.resume_hotkeys();
                    }
                }
                HideOp::DropDrafts => steps.drop_drafts(),
                HideOp::ForgetAsyncTags => steps.forget_async_tags(),
                HideOp::DestroyWindow => steps.destroy_window(),
                HideOp::SetAccessory => steps.set_accessory(),
            }
        }
    }
}

/// The steps of the shutdown, carried out by the shell. [`Shutdown`] calls
/// them once each, in the order they are declared.
pub trait ShutdownSteps {
    /// 1. Stop accepting edits and show requests: the instance listener
    ///    answers `QUITTING` from now on.
    fn stop_accepting(&mut self);
    /// 2. Settle the accepted writes. They are synchronous; a pending
    ///    master gain retry is dropped.
    fn settle_writes(&mut self);
    /// 3. Cancel the hotkey capture without a resume, and unregister the
    ///    hotkeys.
    fn cancel_capture_and_hotkeys(&mut self);
    /// 4. Stop the audition and reap its child.
    fn stop_audition(&mut self);
    /// 5. Destroy the window and stop the tray (the Linux GTK thread
    ///    quits).
    fn close_window_and_tray(&mut self);
    /// 6. Shut the audio down: `WithVirtualMic::shutdown`, bounded, with
    ///    the Linux stale-device rule.
    fn shutdown_audio(&mut self);
    /// 7. Remove the instance endpoint and release its lock, last.
    fn release_instance(&mut self);
    /// 8. Leave the event loop.
    fn exit_loop(&mut self);
}

/// The one shutdown, idempotent: the first [`run`](Shutdown::run) carries
/// every step out, a later one does nothing.
#[derive(Debug, Default)]
pub struct Shutdown {
    done: bool,
}

impl Shutdown {
    pub fn new() -> Shutdown {
        Shutdown::default()
    }

    /// Runs the shutdown over `steps`; returns false if it already ran.
    pub fn run(&mut self, steps: &mut impl ShutdownSteps) -> bool {
        if self.done {
            return false;
        }
        self.done = true;
        steps.stop_accepting();
        steps.settle_writes();
        steps.cancel_capture_and_hotkeys();
        steps.stop_audition();
        steps.close_window_and_tray();
        steps.shutdown_audio();
        steps.release_instance();
        steps.exit_loop();
        true
    }

    /// Whether the shutdown has run.
    pub fn has_run(&self) -> bool {
        self.done
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::ffi::OsStr;
    use std::rc::Rc;

    use super::*;
    use crate::hotkey_capture::{CaptureEnd, CaptureTarget, HotkeyCapture};
    use crate::sound_list::SoundId;
    use crate::window::audition::{AuditionSpawner, AuditionVolume, Auditions, RunningAudition};

    #[test]
    fn closing_hides_with_minimize_to_tray_and_quits_without() {
        assert_eq!(close_decision(true), CloseDecision::Hide);
        assert_eq!(close_decision(false), CloseDecision::Quit);
    }

    #[test]
    fn a_missing_minimize_to_tray_key_and_the_fallback_board_hide() {
        let missing = crate::config::parse("").unwrap();
        assert_eq!(
            close_decision(missing.minimize_to_tray),
            CloseDecision::Hide
        );
        let off = crate::config::parse("minimize_to_tray = false\n").unwrap();
        assert_eq!(close_decision(off.minimize_to_tray), CloseDecision::Quit);
        let fallback = crate::actions::fallback_board().unwrap();
        assert_eq!(
            close_decision(fallback.map().minimize_to_tray()),
            CloseDecision::Hide
        );
    }

    fn create(token: Option<&str>) -> WindowOp {
        WindowOp::Create {
            token: token.map(str::to_string),
        }
    }

    #[test]
    fn open_with_no_window_creates_one_with_the_token() {
        use WindowOp::*;
        for token in [None, Some("tok")] {
            assert_eq!(
                open_ops(WindowState::None, OpenPlatform::MacOs, token),
                [SetRegular, Activate, create(token)]
            );
            for platform in [OpenPlatform::Windows, OpenPlatform::X11] {
                assert_eq!(
                    open_ops(WindowState::None, platform, token),
                    [create(token), RequestAttentionIfUnfocused]
                );
            }
            assert_eq!(
                open_ops(WindowState::None, OpenPlatform::Wayland, token),
                [create(token)]
            );
        }
    }

    #[test]
    fn open_with_a_window_behind_others_or_minimized_unminimizes_then_focuses() {
        use WindowOp::*;
        for window in [WindowState::Visible, WindowState::Minimized] {
            assert_eq!(
                open_ops(window, OpenPlatform::MacOs, None),
                [SetRegular, Activate, Unminimize, Focus]
            );
            for platform in [OpenPlatform::Windows, OpenPlatform::X11] {
                // The token does not matter outside Wayland.
                for token in [None, Some("tok")] {
                    assert_eq!(
                        open_ops(window, platform, token),
                        [Unminimize, Focus, RequestAttentionIfUnfocused]
                    );
                }
            }
        }
    }

    #[test]
    fn open_on_wayland_recreates_with_a_token_and_otherwise_requests_attention() {
        for window in [WindowState::Visible, WindowState::Minimized] {
            assert_eq!(
                open_ops(window, OpenPlatform::Wayland, Some("tok")),
                [WindowOp::Recreate {
                    token: "tok".to_string()
                }]
            );
            assert_eq!(
                open_ops(window, OpenPlatform::Wayland, None),
                [WindowOp::RequestAttention]
            );
        }
    }

    #[test]
    fn open_never_yields_an_empty_list() {
        for window in [
            WindowState::None,
            WindowState::Visible,
            WindowState::Minimized,
        ] {
            for platform in [
                OpenPlatform::MacOs,
                OpenPlatform::Windows,
                OpenPlatform::X11,
                OpenPlatform::Wayland,
            ] {
                for token in [None, Some("tok")] {
                    assert!(!open_ops(window, platform, token).is_empty());
                }
            }
        }
    }

    #[test]
    fn hide_switches_macos_back_to_accessory_only() {
        use HideOp::*;
        let common = [
            StopAudition,
            EndCapture,
            DropDrafts,
            ForgetAsyncTags,
            DestroyWindow,
        ];
        for platform in [
            OpenPlatform::Windows,
            OpenPlatform::X11,
            OpenPlatform::Wayland,
        ] {
            assert_eq!(HideOps::new(platform).ops(), common);
        }
        let mut macos = common.to_vec();
        macos.push(SetAccessory);
        assert_eq!(HideOps::new(OpenPlatform::MacOs).ops(), macos);
    }

    /// Children killed by the fake spawner.
    type Killed = Rc<RefCell<Vec<u64>>>;

    struct FakeChild {
        id: u64,
        killed: Killed,
    }

    impl RunningAudition for FakeChild {
        fn kill(&mut self) {
            self.killed.borrow_mut().push(self.id);
        }
    }

    struct FakeSpawner {
        killed: Killed,
    }

    impl AuditionSpawner for FakeSpawner {
        fn spawn(
            &mut self,
            id: u64,
            _target: &OsStr,
            _volume: AuditionVolume,
        ) -> Result<Box<dyn RunningAudition>, crate::window::audition::SpawnError> {
            Ok(Box::new(FakeChild {
                id,
                killed: Rc::clone(&self.killed),
            }))
        }
    }

    /// A window's state, hidden through the real audition and capture
    /// state machines, recording the steps.
    struct FakeWindow {
        auditions: Auditions<FakeSpawner>,
        capture: HotkeyCapture,
        resumes: usize,
        drafts: Vec<String>,
        tags: Vec<u64>,
        window: bool,
        log: Vec<HideOp>,
    }

    impl FakeWindow {
        fn new(killed: &Killed) -> FakeWindow {
            FakeWindow {
                auditions: Auditions::new(FakeSpawner {
                    killed: Rc::clone(killed),
                }),
                capture: HotkeyCapture::new(),
                resumes: 0,
                drafts: vec!["draft name".to_string()],
                tags: vec![7],
                window: true,
                log: Vec::new(),
            }
        }
    }

    impl HideSteps for FakeWindow {
        fn stop_audition(&mut self) {
            self.log.push(HideOp::StopAudition);
            self.auditions.stop();
        }
        fn end_capture(&mut self) -> bool {
            self.log.push(HideOp::EndCapture);
            self.capture.end(CaptureEnd::Hide).is_some()
        }
        fn resume_hotkeys(&mut self) {
            self.resumes += 1;
        }
        fn drop_drafts(&mut self) {
            self.log.push(HideOp::DropDrafts);
            self.drafts.clear();
        }
        fn forget_async_tags(&mut self) {
            self.log.push(HideOp::ForgetAsyncTags);
            self.tags.clear();
        }
        fn destroy_window(&mut self) {
            self.log.push(HideOp::DestroyWindow);
            self.window = false;
        }
        fn set_accessory(&mut self) {
            self.log.push(HideOp::SetAccessory);
        }
    }

    #[test]
    fn hide_stops_the_audition_and_ends_the_capture_with_one_resume() {
        let killed = Killed::default();
        let mut window = FakeWindow::new(&killed);
        window
            .auditions
            .play(
                SoundId(3),
                OsStr::new("builtin:rimshot"),
                AuditionVolume {
                    master: 1.0,
                    gain: 1.0,
                },
            )
            .unwrap();
        let _ = window.capture.request(CaptureTarget::StopAll);
        let ops = HideOps::new(OpenPlatform::MacOs);

        ops.run(&mut window);

        assert_eq!(window.log, ops.ops());
        assert_eq!(*killed.borrow(), [0]);
        assert_eq!(window.auditions.playing(), None);
        assert_eq!(window.capture.target(), None);
        assert_eq!(window.resumes, 1);
        assert!(window.drafts.is_empty());
        assert!(window.tags.is_empty());
        assert!(!window.window);
    }

    #[test]
    fn hide_without_an_audition_or_a_capture_resumes_nothing() {
        let killed = Killed::default();
        let mut window = FakeWindow::new(&killed);
        HideOps::new(OpenPlatform::Windows).run(&mut window);
        assert!(killed.borrow().is_empty());
        assert_eq!(window.resumes, 0);
        assert!(!window.window);
        assert!(!window.log.contains(&HideOp::SetAccessory));
    }

    #[test]
    fn hide_resumes_an_armed_capture_once() {
        let killed = Killed::default();
        let mut window = FakeWindow::new(&killed);
        let effects = window.capture.request(CaptureTarget::StopAll);
        let [crate::hotkey_capture::CaptureEffect::Suspend(id)] = effects[..] else {
            panic!("unexpected effects {effects:?}");
        };
        assert!(window.capture.ack(id));
        HideOps::new(OpenPlatform::X11).run(&mut window);
        assert_eq!(window.resumes, 1);
        assert!(!window.capture.is_armed());
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Step {
        StopAccepting,
        SettleWrites,
        CancelCaptureAndHotkeys,
        StopAudition,
        CloseWindowAndTray,
        ShutdownAudio,
        ReleaseInstance,
        ExitLoop,
    }

    #[derive(Default)]
    struct Recording(Vec<Step>);

    impl ShutdownSteps for Recording {
        fn stop_accepting(&mut self) {
            self.0.push(Step::StopAccepting);
        }
        fn settle_writes(&mut self) {
            self.0.push(Step::SettleWrites);
        }
        fn cancel_capture_and_hotkeys(&mut self) {
            self.0.push(Step::CancelCaptureAndHotkeys);
        }
        fn stop_audition(&mut self) {
            self.0.push(Step::StopAudition);
        }
        fn close_window_and_tray(&mut self) {
            self.0.push(Step::CloseWindowAndTray);
        }
        fn shutdown_audio(&mut self) {
            self.0.push(Step::ShutdownAudio);
        }
        fn release_instance(&mut self) {
            self.0.push(Step::ReleaseInstance);
        }
        fn exit_loop(&mut self) {
            self.0.push(Step::ExitLoop);
        }
    }

    #[test]
    fn the_shutdown_runs_every_step_in_order() {
        let mut steps = Recording::default();
        let mut shutdown = Shutdown::new();
        assert!(!shutdown.has_run());
        assert!(shutdown.run(&mut steps));
        assert!(shutdown.has_run());
        assert_eq!(
            steps.0,
            [
                Step::StopAccepting,
                Step::SettleWrites,
                Step::CancelCaptureAndHotkeys,
                Step::StopAudition,
                Step::CloseWindowAndTray,
                Step::ShutdownAudio,
                Step::ReleaseInstance,
                Step::ExitLoop,
            ]
        );
    }

    #[test]
    fn a_second_shutdown_does_nothing() {
        let mut shutdown = Shutdown::new();
        let mut first = Recording::default();
        assert!(shutdown.run(&mut first));
        let mut second = Recording::default();
        assert!(!shutdown.run(&mut second));
        assert!(second.0.is_empty());
        assert_eq!(first.0.len(), 8);
    }
}
