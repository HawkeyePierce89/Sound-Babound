//! The main window's missing-device block, pure.
//!
//! "Mic to call" needs a virtual audio cable. While the configured device is
//! absent, the window explains what is missing above the list and the
//! settings page. [`block`] decides whether the block shows and what it
//! says, [`install_lines`] what it says of an install from the window, and
//! [`PostInstallNote`] is the note once the installed device is there; the
//! view only draws them.

use crate::config::DeviceTarget;
use crate::install::flow::{InstallState, InstallView, OfferNote, Unconfirmed};
use crate::platform::DeviceSetup;
use crate::presence::Presence;
use crate::window::style::CardTone;

/// What every platform block starts with: what is missing and why.
pub const INTRO: &str = "Mic to call needs a virtual audio cable: the app plays into it, and \
                         the call app records from it as its microphone.";

/// The Windows block's vendor line, before the link.
pub const VB_CABLE_TEXT: &str = "VB-CABLE, a virtual audio cable by VB-Audio, provides it. \
                                 It is donationware:";

/// The vendor page's link text.
pub const VB_CABLE_LINK_TEXT: &str = "www.vb-cable.com";

/// The vendor page.
pub const VB_CABLE_URL: &str = "https://www.vb-cable.com";

/// What installing asks for.
pub const VB_CABLE_APPROVAL: &str = "Windows will ask for administrator approval, and a restart \
                                     of Windows may be needed.";

/// What the one-click install does once it is done.
pub const VB_CABLE_ENABLES: &str = "Installing it turns \"Mic to call\" on when it is done.";

/// What happens after a manual install from the vendor page: the app turns
/// nothing on by itself then.
pub const VB_CABLE_MANUAL: &str = "Once it is installed, \"Mic to call\" can be turned on.";

/// The one-click install button.
pub const INSTALL_BUTTON: &str = "Install VB-CABLE";

/// The link offered instead of the button.
pub const DOWNLOAD_LINK_TEXT: &str = "Download VB-CABLE from www.vb-cable.com";

/// The install is extracting and verifying the pack.
pub const PREPARING: &str = "Preparing the installation…";

/// The elevation prompt is up.
pub const AWAITING_APPROVAL: &str = "Waiting for Windows approval…";

/// What Windows may ask after the elevation prompt.
pub const DEVICE_SOFTWARE_NOTE: &str =
    "Windows may also ask whether to install the device software: allow it.";

/// The setup program runs.
pub const INSTALLING: &str = "Installing VB-CABLE…";

/// The setup exited; Windows has not added the device yet.
pub const FINISHING: &str = "Finishing: waiting for Windows to add the VB-CABLE device…";

/// The setup exited with 0, but the device did not show up in time. It
/// never says "installed": only the note does, once the device is seen.
/// The block's vendor link line stays above it.
pub const RESTART_NEEDED: &str = "Setup finished, but Sound-Babound hasn't detected VB-CABLE. \
                                  Restart Windows. If the device is still missing, use the \
                                  VB-Audio download page.";

/// The setup has been running for [`SETUP_SLOW_AFTER`] without exiting.
///
/// [`SETUP_SLOW_AFTER`]: crate::install::flow::SETUP_SLOW_AFTER
pub const SETUP_SLOW: &str =
    "Setup is taking unusually long. It is still running; wait for it to finish.";

/// Another install runs, an earlier attempt's setup still does, or another
/// user holds the machine-wide installation guard (which reads as busy).
pub const ALREADY_RUNNING: &str = "An installation is already running, or another user may \
                                   hold the installation guard. Wait for it to finish, then \
                                   try again.";

/// The post-install note.
pub const NOTE_TEXT: &str =
    "VB-CABLE is installed. In your call app, choose \"CABLE Output\" as the microphone.";

/// The macOS block's driver line.
pub const DRIVER_TEXT: &str = "Sound-Babound Mic, the app's own audio driver, provides it. It \
                               comes with the app.";

/// What installing the driver asks for.
pub const DRIVER_APPROVAL: &str = "macOS will ask for an administrator password, and all audio \
                                   on the Mac stops for a moment while the audio service \
                                   restarts.";

/// What the one-click driver install does once it is done.
pub const DRIVER_ENABLES: &str = "Installing it turns \"Mic to call\" on when it is done.";

/// The driver's one-click install button.
pub const DRIVER_INSTALL_BUTTON: &str = "Install Sound-Babound Mic";

/// The text of the administrator authorization dialog.
// Only the macOS elevation wrapper shows it (and the tests check it).
#[allow(dead_code)]
pub const DRIVER_PROMPT: &str = "Sound-Babound wants to install its audio driver, Sound-Babound \
                                 Mic, so that call apps can use it as a microphone.";

/// The authorization dialog is up, or the privileged installer runs.
pub const AUTHORIZING: &str = "Waiting for administrator approval, then installing \
                               Sound-Babound Mic…";

/// The driver was committed; the audio service's restart is awaited.
pub const CONFIRMING_RESTART: &str =
    "Driver files were copied. Waiting for the macOS audio service to restart…";

/// The audio service restarted; the device is awaited.
pub const DETECTING_DRIVER: &str =
    "The macOS audio service restarted. Waiting for the Sound-Babound Mic device…";

/// Both restart commands of the audio service failed. Never says the
/// driver works.
pub const RESTART_FAILED_TEXT: &str = "Driver files were copied, but the macOS audio service \
                                       could not be restarted. Restart the Mac to finish.";

/// The audio service's replacement was not seen. Never says the driver
/// works.
pub const REPLACEMENT_UNCONFIRMED_TEXT: &str = "Driver files were copied, but Sound-Babound \
                                                could not confirm that the macOS audio service \
                                                restarted. Restart the Mac to finish.";

/// The device did not show up after the restart. Never says the driver
/// works.
pub const DEVICE_NOT_DETECTED_TEXT: &str = "Driver files were copied, but Sound-Babound hasn't \
                                            detected the Sound-Babound Mic device. Restart the \
                                            Mac to finish.";

/// The administrator authorization was denied.
pub const DENIED_TEXT: &str =
    "The administrator authorization was denied, so nothing was installed.";

/// A reinstall's rollback failed: no driver is in place.
pub const NOTHING_IN_PLACE_TEXT: &str = "The installation failed while replacing the installed \
                                         driver, and no driver is in place now. Try installing \
                                         again.";

/// The privileged installer did not run with administrator rights.
pub const DRIVER_NO_PRIVILEGES_TEXT: &str =
    "The installer did not get administrator rights, so nothing was installed.";

/// The driver's post-install note.
pub const DRIVER_NOTE_TEXT: &str = "Sound-Babound Mic is installed. In your call app, choose \
                                    \"Sound-Babound Mic\" as the microphone.";

/// The line under the note while the app may not use the microphone: the
/// call still gets the sounds.
pub const MIC_ACCESS_DENIED_NOTE: &str = "Sound-Babound has no access to your microphone, so \
                                          the call hears only the sounds. Allow it in System \
                                          Settings, Privacy & Security, Microphone.";

/// The line for a driver transaction that stopped before its commit, at
/// `step`.
pub fn driver_failed_text(step: &str) -> String {
    format!(
        "The installation stopped at the {step} step. Nothing was changed: an installed driver \
         was left as it was."
    )
}

/// The line for a driver install whose result is unknown, with its
/// diagnostic.
pub fn commit_unknown_text(diagnostic: &str) -> String {
    format!(
        "The installer's result is unknown, so it is not known whether the driver files were \
         copied: {diagnostic}"
    )
}

/// The install button's text for `setup`.
pub fn install_button_text(setup: DeviceSetup) -> &'static str {
    match setup {
        DeviceSetup::Driver { .. } => DRIVER_INSTALL_BUTTON,
        DeviceSetup::VbCable | DeviceSetup::Hint(_) => INSTALL_BUTTON,
    }
}

/// Whether the install button for `setup` can start an install while the
/// device is in `presence`: the driver install starts only for an absent
/// device (`DriverFlow::start`), so its button is disabled otherwise (a
/// block shown for an unconfirmed install while the presence is unknown);
/// VB-CABLE's does not depend on the presence.
pub fn startable(setup: DeviceSetup, presence: Presence) -> bool {
    match setup {
        DeviceSetup::Driver { .. } => presence == Presence::Absent,
        DeviceSetup::VbCable | DeviceSetup::Hint(_) => true,
    }
}

/// The post-install note's text for `setup`.
pub fn note_text(setup: DeviceSetup) -> &'static str {
    match setup {
        DeviceSetup::Driver { .. } => DRIVER_NOTE_TEXT,
        DeviceSetup::VbCable | DeviceSetup::Hint(_) => NOTE_TEXT,
    }
}

/// The line for a failed install, with its reason.
pub fn failed_text(reason: &str) -> String {
    format!("The installation failed: {reason}")
}

/// The line under the note when turning the mic on after the install
/// failed.
pub fn enable_failed_text(error: &str) -> String {
    format!("\"Mic to call\" could not be turned on: {error}")
}

/// The note shown once an install from the window found its device, until
/// it is dismissed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PostInstallNote {
    /// Why turning "Mic to call" on afterwards failed, if it did.
    pub enable_error: Option<String>,
    /// The mic is on, but the app may not use the microphone
    /// ([`MIC_ACCESS_DENIED_NOTE`]).
    pub capture_denied: bool,
}

/// What a status line of the block is, which decides its marker and colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// The one line that names the step now running.
    Progress,
    /// A line that accompanies the step, such as the device-software note.
    Info,
    /// A warning: the slow setup, a restart needed, a driver not confirmed,
    /// an install already running.
    Warning,
    /// A failure.
    Problem,
}

/// A line the block shows of the install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusLine {
    pub text: String,
    /// Drawn as a problem (a failure): exactly when `kind` is
    /// [`LineKind::Problem`].
    pub problem: bool,
    pub kind: LineKind,
}

impl StatusLine {
    /// A line of `kind`, with the problem flag that goes with it.
    pub fn new(text: impl Into<String>, kind: LineKind) -> Self {
        StatusLine {
            text: text.into(),
            problem: kind == LineKind::Problem,
            kind,
        }
    }
}

/// What the block shows of an install, above its button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallLines {
    pub lines: Vec<StatusLine>,
    /// Whether the install button takes a click: not while an attempt runs.
    pub button_enabled: bool,
}

impl InstallLines {
    /// The tone of the block's card: danger while a line shows a failure,
    /// otherwise warn while one shows a warning, otherwise accent (the
    /// offer, a link-only, hint-only or custom block, an install in
    /// progress).
    pub fn tone(&self) -> CardTone {
        let has = |kind| self.lines.iter().any(|line| line.kind == kind);
        if has(LineKind::Problem) {
            CardTone::Danger
        } else if has(LineKind::Warning) {
            CardTone::Warn
        } else {
            CardTone::Accent
        }
    }
}

/// The install's lines for `view`.
pub fn install_lines(view: &InstallView) -> InstallLines {
    let progress = |text: &str| StatusLine::new(text, LineKind::Progress);
    let warning = |text: &str| StatusLine::new(text, LineKind::Warning);
    let problem = |text: String| StatusLine::new(text, LineKind::Problem);
    let lines = match &view.state {
        InstallState::Offer {
            note: OfferNote::None,
        }
        | InstallState::Installed { .. } => Vec::new(),
        InstallState::Offer {
            note: OfferNote::Failed(reason),
        } => vec![problem(failed_text(reason))],
        InstallState::Offer {
            note: OfferNote::Exited(code),
        }
        | InstallState::Exited { code, .. } => vec![problem(failed_text(&format!(
            "VB-CABLE setup exited with code {code}"
        )))],
        InstallState::Offer {
            note: OfferNote::AlreadyRunning,
        } => vec![warning(ALREADY_RUNNING)],
        InstallState::Preparing => vec![progress(PREPARING)],
        InstallState::AwaitingApproval => vec![
            progress(AWAITING_APPROVAL),
            StatusLine::new(DEVICE_SOFTWARE_NOTE, LineKind::Info),
        ],
        InstallState::Installing { .. } => vec![progress(INSTALLING)],
        InstallState::SetupSlow => vec![warning(SETUP_SLOW)],
        InstallState::WaitingForDevice { .. } => vec![progress(FINISHING)],
        InstallState::RestartNeeded => vec![warning(RESTART_NEEDED)],
        InstallState::Offer {
            note: OfferNote::Denied,
        } => vec![problem(DENIED_TEXT.to_owned())],
        InstallState::Offer {
            note: OfferNote::Unknown(diagnostic),
        } => vec![problem(commit_unknown_text(diagnostic))],
        InstallState::Offer {
            note: OfferNote::NotCommitted(step),
        } => vec![problem(driver_failed_text(step))],
        InstallState::Offer {
            note: OfferNote::NoPrivileges,
        } => vec![problem(DRIVER_NO_PRIVILEGES_TEXT.to_owned())],
        InstallState::Offer {
            note: OfferNote::NothingInPlace,
        } => vec![problem(NOTHING_IN_PLACE_TEXT.to_owned())],
        InstallState::Authorizing => vec![progress(AUTHORIZING)],
        InstallState::ConfirmingRestart { .. } => vec![progress(CONFIRMING_RESTART)],
        InstallState::DetectingDriver { .. } => vec![progress(DETECTING_DRIVER)],
        InstallState::DriverNotConfirmed(unconfirmed) => vec![warning(match unconfirmed {
            Unconfirmed::RestartFailed => RESTART_FAILED_TEXT,
            Unconfirmed::ReplacementUnconfirmed => REPLACEMENT_UNCONFIRMED_TEXT,
            Unconfirmed::DeviceNotDetected => DEVICE_NOT_DETECTED_TEXT,
        })],
    };
    InstallLines {
        lines,
        button_enabled: !view.running,
    }
}

/// What the block offers to get the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// The one-click install ([`INSTALL_BUTTON`], or
    /// [`DRIVER_INSTALL_BUTTON`] for the driver).
    Button,
    /// A link to the vendor page ([`VB_CABLE_URL`]); for the driver, no
    /// installable driver: the block gives the platform's hint.
    Link,
}

/// The offer: the button when a pack is embedded and the machine can run
/// its setup, otherwise the vendor page.
pub fn offer(pack_embedded: bool, one_click_supported: bool) -> Offer {
    if pack_embedded && one_click_supported {
        Offer::Button
    } else {
        Offer::Link
    }
}

/// Where an install from the window stands, as far as the block cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InstallActivity {
    /// No install is running or waiting for a restart.
    #[default]
    Idle,
    /// An install is running (preparing, waiting for approval, installing,
    /// or waiting for the device after the setup exited).
    Running,
    /// The install finished, but the device needs a restart of Windows.
    RestartNeeded,
}

/// Where the install in `state` stands, as far as the block cares.
pub fn activity(state: &InstallState) -> InstallActivity {
    match state {
        InstallState::Offer { .. } | InstallState::Installed { .. } => InstallActivity::Idle,
        InstallState::Preparing
        | InstallState::AwaitingApproval
        | InstallState::Installing { .. }
        | InstallState::SetupSlow
        | InstallState::WaitingForDevice { .. }
        | InstallState::Exited { .. }
        | InstallState::Authorizing
        | InstallState::ConfirmingRestart { .. }
        | InstallState::DetectingDriver { .. } => InstallActivity::Running,
        InstallState::RestartNeeded | InstallState::DriverNotConfirmed(_) => {
            InstallActivity::RestartNeeded
        }
    }
}

/// A line of the block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    Text(String),
    /// Text followed by a link to `url`.
    TextWithLink {
        text: &'static str,
        link: &'static str,
        url: &'static str,
    },
}

/// The block to draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockView {
    /// The configured pattern is the user's own: nothing to offer.
    Custom { lines: Vec<Line> },
    /// The platform's virtual device: its hint, or VB-CABLE with an offer.
    Platform {
        lines: Vec<Line>,
        offer: Option<Offer>,
    },
}

impl BlockView {
    /// The block's lines, in order.
    pub fn lines(&self) -> &[Line] {
        match self {
            BlockView::Custom { lines } | BlockView::Platform { lines, .. } => lines,
        }
    }

    /// What the block offers, if anything.
    pub fn offer(&self) -> Option<Offer> {
        match self {
            BlockView::Custom { .. } => None,
            BlockView::Platform { offer, .. } => *offer,
        }
    }
}

/// The text of the custom block for `pattern`.
pub fn custom_not_found(pattern: &str) -> String {
    format!(
        "No output device with \"{pattern}\" in its name was found. It is the virtual device \
         that [mic] virtual_device in the config names."
    )
}

/// The block for `target` while the device is in `presence`, or nothing.
///
/// It shows while the device is absent, or while an install from the window
/// is running or needs a restart; never while the presence is unknown
/// unless an install runs. A pattern the config sets itself gives the
/// custom block, which names it while it is absent and offers nothing (it
/// shows otherwise only for an install started before the pattern was set,
/// whose status lines the view draws in any block); otherwise the
/// platform's block explains what is missing and why, then gives the
/// platform's way to get it: its hint, VB-CABLE with the button or the
/// link, or the driver with the button (the hint when the bundle carries no
/// installable driver).
pub fn block(
    target: &DeviceTarget,
    presence: Presence,
    setup: DeviceSetup,
    offer: Offer,
    install: InstallActivity,
) -> Option<BlockView> {
    if presence != Presence::Absent && install == InstallActivity::Idle {
        return None;
    }
    if target.explicit {
        let lines = if presence == Presence::Absent {
            vec![
                Line::Text(INTRO.to_string()),
                Line::Text(custom_not_found(&target.pattern)),
            ]
        } else {
            Vec::new()
        };
        return Some(BlockView::Custom { lines });
    }
    let intro = Line::Text(INTRO.to_string());
    Some(match (setup, offer) {
        // Without an installable driver, macOS gives its hint like the
        // platforms that install nothing.
        (DeviceSetup::Hint(hint), _) | (DeviceSetup::Driver { hint }, Offer::Link) => {
            BlockView::Platform {
                lines: vec![intro, Line::Text(capitalized(hint))],
                offer: None,
            }
        }
        (DeviceSetup::Driver { .. }, Offer::Button) => BlockView::Platform {
            lines: vec![
                intro,
                Line::Text(DRIVER_TEXT.to_string()),
                Line::Text(DRIVER_APPROVAL.to_string()),
                Line::Text(DRIVER_ENABLES.to_string()),
            ],
            offer: Some(Offer::Button),
        },
        (DeviceSetup::VbCable, _) => {
            let after = match offer {
                Offer::Button => VB_CABLE_ENABLES,
                Offer::Link => VB_CABLE_MANUAL,
            };
            BlockView::Platform {
                lines: vec![
                    intro,
                    Line::TextWithLink {
                        text: VB_CABLE_TEXT,
                        link: VB_CABLE_LINK_TEXT,
                        url: VB_CABLE_URL,
                    },
                    Line::Text(VB_CABLE_APPROVAL.to_string()),
                    Line::Text(after.to_string()),
                ],
                offer: Some(offer),
            }
        }
    })
}

/// `text` as a sentence: its first letter upper case and a final full stop.
/// The platform hints are written to follow a colon.
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    let mut out: String = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    };
    if !out.is_empty() && !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_target() -> DeviceTarget {
        DeviceTarget {
            pattern: "CABLE Input".to_string(),
            prefer: None,
            explicit: false,
        }
    }

    const MAC_HINT: &str = "install BlackHole 2ch, then choose it as the microphone";

    fn text_of(view: &BlockView) -> String {
        view.lines()
            .iter()
            .map(|line| match line {
                Line::Text(text) => text.clone(),
                Line::TextWithLink { text, link, .. } => format!("{text} {link}"),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_offer_needs_a_pack_and_an_x64_machine() {
        assert_eq!(offer(true, true), Offer::Button);
        assert_eq!(offer(false, true), Offer::Link);
        assert_eq!(offer(true, false), Offer::Link);
        assert_eq!(offer(false, false), Offer::Link);
    }

    #[test]
    fn hidden_while_present_or_unknown_without_an_install() {
        for presence in [Presence::Present, Presence::Unknown] {
            for setup in [DeviceSetup::VbCable, DeviceSetup::Hint(MAC_HINT)] {
                assert_eq!(
                    block(
                        &default_target(),
                        presence,
                        setup,
                        Offer::Button,
                        InstallActivity::Idle
                    ),
                    None
                );
            }
        }
    }

    #[test]
    fn shown_while_unknown_or_present_during_an_install() {
        for install in [InstallActivity::Running, InstallActivity::RestartNeeded] {
            for presence in [Presence::Unknown, Presence::Present, Presence::Absent] {
                let view = block(
                    &default_target(),
                    presence,
                    DeviceSetup::VbCable,
                    Offer::Button,
                    install,
                );
                assert!(view.is_some(), "{install:?} {presence:?}");
            }
        }
    }

    #[test]
    fn an_explicit_pattern_equal_to_the_default_gives_the_custom_block() {
        let target = DeviceTarget {
            explicit: true,
            ..default_target()
        };
        let view = block(
            &target,
            Presence::Absent,
            DeviceSetup::VbCable,
            Offer::Button,
            InstallActivity::Idle,
        )
        .expect("shown");
        assert!(matches!(view, BlockView::Custom { .. }));
        assert_eq!(view.offer(), None);
        let text = text_of(&view);
        assert!(text.starts_with(INTRO));
        assert!(text.contains("No output device with \"CABLE Input\" in its name"));
        assert!(!text.contains("VB-CABLE"));
    }

    #[test]
    fn an_explicit_pattern_names_itself_only_while_absent() {
        let target = DeviceTarget {
            pattern: "Speakers".to_string(),
            prefer: None,
            explicit: true,
        };
        // Shown for an install started before the pattern was set, without
        // calling a present device missing.
        for presence in [Presence::Present, Presence::Unknown] {
            let view = block(
                &target,
                presence,
                DeviceSetup::VbCable,
                Offer::Button,
                InstallActivity::Running,
            )
            .expect("shown");
            assert_eq!(
                view,
                BlockView::Custom { lines: Vec::new() },
                "{presence:?}"
            );
        }
        let view = block(
            &target,
            Presence::Absent,
            DeviceSetup::VbCable,
            Offer::Button,
            InstallActivity::Running,
        )
        .expect("shown");
        assert!(text_of(&view).contains("No output device with \"Speakers\" in its name"));
    }

    #[test]
    fn the_hint_block_shows_the_platform_hint_as_a_sentence() {
        let view = block(
            &default_target(),
            Presence::Absent,
            DeviceSetup::Hint(MAC_HINT),
            Offer::Link,
            InstallActivity::Idle,
        )
        .expect("shown");
        assert_eq!(
            view,
            BlockView::Platform {
                lines: vec![
                    Line::Text(INTRO.to_string()),
                    Line::Text(
                        "Install BlackHole 2ch, then choose it as the microphone.".to_string()
                    ),
                ],
                offer: None,
            }
        );
    }

    #[test]
    fn the_windows_block_with_the_button() {
        let view = block(
            &default_target(),
            Presence::Absent,
            DeviceSetup::VbCable,
            Offer::Button,
            InstallActivity::Idle,
        )
        .expect("shown");
        assert_eq!(view.offer(), Some(Offer::Button));
        let text = text_of(&view);
        assert!(text.starts_with(INTRO));
        for part in [
            "VB-CABLE",
            "VB-Audio",
            "donationware",
            "www.vb-cable.com",
            "administrator approval",
            "restart of Windows",
            "turns \"Mic to call\" on when it is done",
        ] {
            assert!(text.contains(part), "{part} missing from {text}");
        }
        assert!(view.lines().contains(&Line::TextWithLink {
            text: VB_CABLE_TEXT,
            link: VB_CABLE_LINK_TEXT,
            url: VB_CABLE_URL,
        }));
    }

    #[test]
    fn the_windows_block_with_the_link() {
        let view = block(
            &default_target(),
            Presence::Absent,
            DeviceSetup::VbCable,
            offer(false, true),
            InstallActivity::Idle,
        )
        .expect("shown");
        assert_eq!(view.offer(), Some(Offer::Link));
        let text = text_of(&view);
        assert!(text.contains("donationware"));
        assert!(text.contains(VB_CABLE_MANUAL));
        assert!(!text.contains(VB_CABLE_ENABLES));
        let not_x64 = block(
            &default_target(),
            Presence::Absent,
            DeviceSetup::VbCable,
            offer(true, false),
            InstallActivity::Idle,
        );
        assert_eq!(not_x64, Some(view));
    }

    fn view_of(state: InstallState, running: bool) -> InstallView {
        InstallView { state, running }
    }

    fn texts(lines: &InstallLines) -> Vec<&str> {
        lines.lines.iter().map(|line| line.text.as_str()).collect()
    }

    #[test]
    fn every_install_state_has_its_lines() {
        let until = std::time::Instant::now();
        let cases: [(InstallState, &[&str]); 7] = [
            (InstallState::Preparing, &[PREPARING]),
            (
                InstallState::AwaitingApproval,
                &[AWAITING_APPROVAL, DEVICE_SOFTWARE_NOTE],
            ),
            (
                InstallState::Installing {
                    slow_at: std::time::Instant::now(),
                },
                &[INSTALLING],
            ),
            (InstallState::SetupSlow, &[SETUP_SLOW]),
            (InstallState::WaitingForDevice { until }, &[FINISHING]),
            (InstallState::RestartNeeded, &[RESTART_NEEDED]),
            (
                InstallState::Offer {
                    note: OfferNote::AlreadyRunning,
                },
                &[ALREADY_RUNNING],
            ),
        ];
        for (state, expected) in cases {
            let lines = install_lines(&view_of(state.clone(), false));
            assert_eq!(texts(&lines), expected, "{state:?}");
            assert!(lines.lines.iter().all(|line| !line.problem));
        }
        assert!(texts(&install_lines(&InstallView::default())).is_empty());
        assert!(
            texts(&install_lines(&view_of(
                InstallState::Installed { enable: None },
                false
            )))
            .is_empty()
        );
    }

    #[test]
    fn a_failure_shows_its_reason_as_a_problem() {
        let lines = install_lines(&view_of(
            InstallState::Offer {
                note: OfferNote::Failed("VB-CABLE setup exited with code 3".to_owned()),
            },
            false,
        ));
        assert_eq!(
            lines.lines,
            [StatusLine {
                text: "The installation failed: VB-CABLE setup exited with code 3".to_owned(),
                problem: true,
                kind: LineKind::Problem,
            }]
        );
        assert!(lines.button_enabled);
    }

    #[test]
    fn a_non_zero_exit_shows_its_code_as_a_problem() {
        let until = std::time::Instant::now();
        for (state, running) in [
            (InstallState::Exited { code: 3, until }, true),
            (
                InstallState::Offer {
                    note: OfferNote::Exited(3),
                },
                false,
            ),
        ] {
            let lines = install_lines(&view_of(state.clone(), running));
            assert_eq!(
                lines.lines,
                [StatusLine {
                    text: "The installation failed: VB-CABLE setup exited with code 3".to_owned(),
                    problem: true,
                    kind: LineKind::Problem,
                }],
                "{state:?}"
            );
            assert_eq!(lines.button_enabled, !running, "{state:?}");
        }
    }

    #[test]
    fn the_slow_setup_warning_says_it_still_runs() {
        let lines = install_lines(&view_of(InstallState::SetupSlow, true));
        assert_eq!(
            lines.lines,
            [StatusLine {
                text: "Setup is taking unusually long. It is still running; wait for it to \
                       finish."
                    .to_owned(),
                problem: false,
                kind: LineKind::Warning,
            }]
        );
        assert!(!lines.button_enabled);
    }

    /// The restart text never claims the install: "installed" is only the
    /// note's, once the device is seen.
    #[test]
    fn the_restart_text_points_to_a_restart_and_the_vendor_page() {
        let lines = install_lines(&view_of(InstallState::RestartNeeded, false));
        assert_eq!(
            texts(&lines),
            [
                "Setup finished, but Sound-Babound hasn't detected VB-CABLE. Restart Windows. If \
              the device is still missing, use the VB-Audio download page."
            ]
        );
        assert!(!RESTART_NEEDED.to_lowercase().contains("installed"));
        assert!(lines.button_enabled);
        // The block above it keeps the vendor link.
        let view = block(
            &default_target(),
            Presence::Absent,
            DeviceSetup::VbCable,
            Offer::Button,
            activity(&InstallState::RestartNeeded),
        )
        .expect("shown");
        assert!(view.lines().contains(&Line::TextWithLink {
            text: VB_CABLE_TEXT,
            link: VB_CABLE_LINK_TEXT,
            url: VB_CABLE_URL,
        }));
    }

    #[test]
    fn the_busy_text_names_another_user_s_guard() {
        let lines = install_lines(&view_of(
            InstallState::Offer {
                note: OfferNote::AlreadyRunning,
            },
            false,
        ));
        assert_eq!(
            texts(&lines),
            [
                "An installation is already running, or another user may hold the installation \
              guard. Wait for it to finish, then try again."
            ]
        );
        assert!(lines.lines.iter().all(|line| !line.problem));
        assert!(lines.button_enabled);
    }

    #[test]
    fn the_button_is_disabled_while_an_attempt_runs() {
        assert!(
            !install_lines(&view_of(
                InstallState::Installing {
                    slow_at: std::time::Instant::now(),
                },
                true
            ))
            .button_enabled
        );
        assert!(install_lines(&view_of(InstallState::RestartNeeded, false)).button_enabled);
    }

    #[test]
    fn the_activity_of_every_state() {
        let until = std::time::Instant::now();
        for state in [
            InstallState::Preparing,
            InstallState::AwaitingApproval,
            InstallState::Installing {
                slow_at: std::time::Instant::now(),
            },
            InstallState::SetupSlow,
            InstallState::WaitingForDevice { until },
            InstallState::Exited { code: 1, until },
        ] {
            assert_eq!(activity(&state), InstallActivity::Running, "{state:?}");
        }
        assert_eq!(
            activity(&InstallState::RestartNeeded),
            InstallActivity::RestartNeeded
        );
        for state in [
            InstallState::Offer {
                note: OfferNote::None,
            },
            InstallState::Offer {
                note: OfferNote::Failed("x".to_owned()),
            },
            InstallState::Offer {
                note: OfferNote::Exited(1),
            },
            InstallState::Offer {
                note: OfferNote::AlreadyRunning,
            },
            InstallState::Installed { enable: None },
        ] {
            assert_eq!(activity(&state), InstallActivity::Idle, "{state:?}");
        }
    }

    const DRIVER: DeviceSetup = DeviceSetup::Driver {
        hint: "install the Sound-Babound Mic driver",
    };

    #[test]
    fn only_an_absent_device_lets_the_driver_install_start() {
        assert!(startable(DRIVER, Presence::Absent));
        assert!(!startable(DRIVER, Presence::Unknown));
        assert!(!startable(DRIVER, Presence::Present));
        for presence in [Presence::Absent, Presence::Unknown, Presence::Present] {
            assert!(startable(DeviceSetup::VbCable, presence), "{presence:?}");
        }
    }

    fn mac_target() -> DeviceTarget {
        DeviceTarget {
            pattern: "Sound-Babound Mic".to_string(),
            prefer: None,
            explicit: false,
        }
    }

    #[test]
    fn the_driver_block_with_the_button() {
        let view = block(
            &mac_target(),
            Presence::Absent,
            DRIVER,
            Offer::Button,
            InstallActivity::Idle,
        )
        .expect("shown");
        assert_eq!(
            view,
            BlockView::Platform {
                lines: vec![
                    Line::Text(INTRO.to_string()),
                    Line::Text(DRIVER_TEXT.to_string()),
                    Line::Text(DRIVER_APPROVAL.to_string()),
                    Line::Text(DRIVER_ENABLES.to_string()),
                ],
                offer: Some(Offer::Button),
            }
        );
        assert!(DRIVER_APPROVAL.contains("administrator password"));
        assert!(DRIVER_APPROVAL.contains("all audio on the Mac stops for a moment"));
        assert!(!text_of(&view).contains("VB-CABLE"));
    }

    #[test]
    fn the_driver_block_without_a_payload_gives_the_hint_and_offers_nothing() {
        let view = block(
            &mac_target(),
            Presence::Absent,
            DRIVER,
            Offer::Link,
            InstallActivity::Idle,
        )
        .expect("shown");
        assert_eq!(
            view,
            BlockView::Platform {
                lines: vec![
                    Line::Text(INTRO.to_string()),
                    Line::Text("Install the Sound-Babound Mic driver.".to_string()),
                ],
                offer: None,
            }
        );
    }

    #[test]
    fn the_driver_block_hides_and_shows_like_the_others() {
        for presence in [Presence::Present, Presence::Unknown] {
            assert_eq!(
                block(
                    &mac_target(),
                    presence,
                    DRIVER,
                    Offer::Button,
                    InstallActivity::Idle
                ),
                None
            );
            for install in [InstallActivity::Running, InstallActivity::RestartNeeded] {
                assert!(
                    block(&mac_target(), presence, DRIVER, Offer::Button, install).is_some(),
                    "{presence:?} {install:?}"
                );
            }
        }
        // An explicit pattern gives the custom block, with nothing offered.
        let explicit = DeviceTarget {
            explicit: true,
            ..mac_target()
        };
        let view = block(
            &explicit,
            Presence::Absent,
            DRIVER,
            Offer::Button,
            InstallActivity::Idle,
        )
        .expect("shown");
        assert!(matches!(view, BlockView::Custom { .. }));
        assert_eq!(view.offer(), None);
    }

    #[test]
    fn every_driver_state_has_its_lines() {
        let until = std::time::Instant::now();
        let cases: [(InstallState, &str); 6] = [
            (InstallState::Authorizing, AUTHORIZING),
            (
                InstallState::ConfirmingRestart { until },
                CONFIRMING_RESTART,
            ),
            (InstallState::DetectingDriver { until }, DETECTING_DRIVER),
            (
                InstallState::DriverNotConfirmed(Unconfirmed::RestartFailed),
                RESTART_FAILED_TEXT,
            ),
            (
                InstallState::DriverNotConfirmed(Unconfirmed::ReplacementUnconfirmed),
                REPLACEMENT_UNCONFIRMED_TEXT,
            ),
            (
                InstallState::DriverNotConfirmed(Unconfirmed::DeviceNotDetected),
                DEVICE_NOT_DETECTED_TEXT,
            ),
        ];
        for (state, expected) in cases {
            let lines = install_lines(&view_of(state.clone(), false));
            assert_eq!(texts(&lines), [expected], "{state:?}");
            assert!(lines.lines.iter().all(|line| !line.problem), "{state:?}");
        }
    }

    /// The not-confirmed texts say the files were copied, name what was not
    /// confirmed and advise a restart of the Mac, never that the driver
    /// works.
    #[test]
    fn the_not_confirmed_texts_never_claim_a_working_driver() {
        for (text, step) in [
            (RESTART_FAILED_TEXT, "could not be restarted"),
            (
                REPLACEMENT_UNCONFIRMED_TEXT,
                "could not confirm that the macOS audio service restarted",
            ),
            (DEVICE_NOT_DETECTED_TEXT, "hasn't detected"),
        ] {
            assert!(text.starts_with("Driver files were copied"), "{text}");
            assert!(text.contains(step), "{text}");
            assert!(text.contains("Restart the Mac"), "{text}");
            let lower = text.to_lowercase();
            for claim in ["installed", "works", "ready"] {
                assert!(!lower.contains(claim), "{text}");
            }
        }
    }

    /// Every VB-CABLE and driver state, with its lines' kinds and the
    /// card's tone. The texts are the existing ones; only the kinds are new.
    #[test]
    fn every_install_state_has_its_line_kinds_and_card_tone() {
        use LineKind::{Info, Problem, Progress, Warning};
        let now = std::time::Instant::now();
        let offer = |note| InstallState::Offer { note };
        let cases: Vec<(InstallState, Vec<LineKind>, CardTone)> = vec![
            // VB-CABLE.
            (offer(OfferNote::None), vec![], CardTone::Accent),
            (InstallState::Preparing, vec![Progress], CardTone::Accent),
            (
                InstallState::AwaitingApproval,
                vec![Progress, Info],
                CardTone::Accent,
            ),
            (
                InstallState::Installing { slow_at: now },
                vec![Progress],
                CardTone::Accent,
            ),
            (InstallState::SetupSlow, vec![Warning], CardTone::Warn),
            (
                InstallState::WaitingForDevice { until: now },
                vec![Progress],
                CardTone::Accent,
            ),
            (
                InstallState::Exited {
                    code: 3,
                    until: now,
                },
                vec![Problem],
                CardTone::Danger,
            ),
            (
                InstallState::Installed { enable: None },
                vec![],
                CardTone::Accent,
            ),
            (InstallState::RestartNeeded, vec![Warning], CardTone::Warn),
            (
                offer(OfferNote::Failed("disk full".to_owned())),
                vec![Problem],
                CardTone::Danger,
            ),
            (offer(OfferNote::Exited(3)), vec![Problem], CardTone::Danger),
            (
                offer(OfferNote::AlreadyRunning),
                vec![Warning],
                CardTone::Warn,
            ),
            // The driver.
            (InstallState::Authorizing, vec![Progress], CardTone::Accent),
            (
                InstallState::ConfirmingRestart { until: now },
                vec![Progress],
                CardTone::Accent,
            ),
            (
                InstallState::DetectingDriver { until: now },
                vec![Progress],
                CardTone::Accent,
            ),
            (
                InstallState::DriverNotConfirmed(Unconfirmed::RestartFailed),
                vec![Warning],
                CardTone::Warn,
            ),
            (
                InstallState::DriverNotConfirmed(Unconfirmed::ReplacementUnconfirmed),
                vec![Warning],
                CardTone::Warn,
            ),
            (
                InstallState::DriverNotConfirmed(Unconfirmed::DeviceNotDetected),
                vec![Warning],
                CardTone::Warn,
            ),
            (offer(OfferNote::Denied), vec![Problem], CardTone::Danger),
            (
                offer(OfferNote::Unknown("exit 1".to_owned())),
                vec![Problem],
                CardTone::Danger,
            ),
            (
                offer(OfferNote::NotCommitted("copy".to_owned())),
                vec![Problem],
                CardTone::Danger,
            ),
            (
                offer(OfferNote::NoPrivileges),
                vec![Problem],
                CardTone::Danger,
            ),
            (
                offer(OfferNote::NothingInPlace),
                vec![Problem],
                CardTone::Danger,
            ),
        ];
        for (state, kinds, tone) in cases {
            for running in [false, true] {
                let lines = install_lines(&view_of(state.clone(), running));
                let got: Vec<LineKind> = lines.lines.iter().map(|line| line.kind).collect();
                assert_eq!(got, kinds, "{state:?}");
                assert_eq!(lines.tone(), tone, "{state:?}");
                for line in &lines.lines {
                    assert_eq!(line.problem, line.kind == Problem, "{state:?}");
                }
            }
        }
    }

    #[test]
    fn the_awaiting_approval_lines_are_the_step_then_the_note() {
        let lines = install_lines(&view_of(InstallState::AwaitingApproval, true));
        assert_eq!(
            lines.lines,
            [
                StatusLine::new(AWAITING_APPROVAL, LineKind::Progress),
                StatusLine::new(DEVICE_SOFTWARE_NOTE, LineKind::Info),
            ]
        );
    }

    #[test]
    fn the_card_tone_takes_the_worst_line() {
        let tone = |kinds: &[LineKind]| {
            InstallLines {
                lines: kinds
                    .iter()
                    .map(|kind| StatusLine::new("x", *kind))
                    .collect(),
                button_enabled: true,
            }
            .tone()
        };
        assert_eq!(tone(&[]), CardTone::Accent);
        assert_eq!(
            tone(&[LineKind::Progress, LineKind::Info]),
            CardTone::Accent
        );
        assert_eq!(tone(&[LineKind::Info, LineKind::Warning]), CardTone::Warn);
        assert_eq!(
            tone(&[LineKind::Warning, LineKind::Problem, LineKind::Progress]),
            CardTone::Danger
        );
        for kind in [
            LineKind::Progress,
            LineKind::Info,
            LineKind::Warning,
            LineKind::Problem,
        ] {
            let line = StatusLine::new("x", kind);
            assert_eq!(line.problem, kind == LineKind::Problem);
        }
    }

    #[test]
    fn every_driver_note_is_a_problem_line() {
        let cases = [
            (OfferNote::Denied, DENIED_TEXT.to_owned()),
            (
                OfferNote::Unknown("exit 1".to_owned()),
                commit_unknown_text("exit 1"),
            ),
            (
                OfferNote::NotCommitted("signature".to_owned()),
                driver_failed_text("signature"),
            ),
            (
                OfferNote::NoPrivileges,
                DRIVER_NO_PRIVILEGES_TEXT.to_owned(),
            ),
            (OfferNote::NothingInPlace, NOTHING_IN_PLACE_TEXT.to_owned()),
        ];
        for (note, text) in cases {
            let lines = install_lines(&view_of(InstallState::Offer { note: note.clone() }, false));
            assert_eq!(
                lines.lines,
                [StatusLine {
                    text,
                    problem: true,
                    kind: LineKind::Problem,
                }],
                "{note:?}"
            );
            assert!(lines.button_enabled, "{note:?}");
            assert_eq!(
                activity(&InstallState::Offer { note: note.clone() }),
                InstallActivity::Idle,
                "{note:?}"
            );
        }
        assert!(DRIVER_NO_PRIVILEGES_TEXT.contains("administrator rights"));
        assert!(DRIVER_NO_PRIVILEGES_TEXT.contains("nothing was installed"));
        assert!(driver_failed_text("copy").contains("copy step"));
        assert!(driver_failed_text("copy").contains("an installed driver was left as it was"));
        let unknown = commit_unknown_text("no result");
        assert!(unknown.contains("not known whether the driver files were copied"));
        assert!(unknown.ends_with("no result"));
    }

    #[test]
    fn the_activity_of_every_driver_state() {
        let until = std::time::Instant::now();
        for state in [
            InstallState::Authorizing,
            InstallState::ConfirmingRestart { until },
            InstallState::DetectingDriver { until },
        ] {
            assert_eq!(activity(&state), InstallActivity::Running, "{state:?}");
            assert!(!install_lines(&view_of(state, true)).button_enabled);
        }
        for unconfirmed in [
            Unconfirmed::RestartFailed,
            Unconfirmed::ReplacementUnconfirmed,
            Unconfirmed::DeviceNotDetected,
        ] {
            let state = InstallState::DriverNotConfirmed(unconfirmed);
            assert_eq!(activity(&state), InstallActivity::RestartNeeded);
            assert!(install_lines(&view_of(state, false)).button_enabled);
        }
    }

    /// A committed attempt that left staging behind shows exactly what one
    /// that cleaned up shows: no extra line.
    #[test]
    fn a_cleanup_leftover_adds_no_line() {
        use crate::install::driver_flow::{
            Cleanup, DriverEvent, DriverFlow, DriverStep, RestartRequest,
        };
        let lines_after = |cleanup, pid, restart| {
            let mut flow = DriverFlow::new();
            assert!(
                flow.start(mac_target(), false, Presence::Absent, true)
                    .is_some()
            );
            let now = std::time::Instant::now();
            flow.event(
                DriverEvent {
                    attempt: 1,
                    step: DriverStep::Committed {
                        pid,
                        restart,
                        cleanup,
                    },
                },
                now,
            );
            install_lines(&flow.view())
        };
        for (pid, restart) in [
            (Some(7), RestartRequest::Requested),
            (None, RestartRequest::Requested),
            (Some(7), RestartRequest::BothFailed),
        ] {
            let left_over = lines_after(Cleanup::LeftOver, pid, restart);
            assert_eq!(left_over.lines.len(), 1, "{pid:?} {restart:?}");
            assert_eq!(left_over, lines_after(Cleanup::Done, pid, restart));
        }
    }

    #[test]
    fn the_button_and_the_note_follow_the_setup() {
        assert_eq!(install_button_text(DRIVER), DRIVER_INSTALL_BUTTON);
        assert_eq!(install_button_text(DeviceSetup::VbCable), INSTALL_BUTTON);
        assert_eq!(note_text(DRIVER), DRIVER_NOTE_TEXT);
        assert_eq!(note_text(DeviceSetup::VbCable), NOTE_TEXT);
        assert!(DRIVER_NOTE_TEXT.contains("choose \"Sound-Babound Mic\" as the microphone"));
        assert_eq!(DRIVER_INSTALL_BUTTON, "Install Sound-Babound Mic");
        assert!(DRIVER_PROMPT.contains("Sound-Babound"));
        assert!(DRIVER_PROMPT.contains("driver"));
        assert!(!PostInstallNote::default().capture_denied);
    }

    #[test]
    fn capitalized_makes_a_sentence() {
        assert_eq!(capitalized("install it"), "Install it.");
        assert_eq!(capitalized("Done."), "Done.");
        assert_eq!(capitalized(""), "");
    }

    #[test]
    fn every_failure_note_and_warning_reads_as_today() {
        use crate::install::flow::{InstallState, InstallView};

        let lines = |state: InstallState| -> Vec<(String, LineKind)> {
            install_lines(&InstallView {
                state,
                running: false,
            })
            .lines
            .into_iter()
            .map(|line| (line.text, line.kind))
            .collect()
        };
        let offer = |note| InstallState::Offer { note };
        let one = |text: &str, kind| vec![(text.to_string(), kind)];
        let cases = [
            (offer(OfferNote::None), Vec::new()),
            (
                offer(OfferNote::Failed("no install folder: denied".into())),
                one(
                    "The installation failed: no install folder: denied",
                    LineKind::Problem,
                ),
            ),
            (
                offer(OfferNote::Exited(3)),
                one(
                    "The installation failed: VB-CABLE setup exited with code 3",
                    LineKind::Problem,
                ),
            ),
            (
                InstallState::Exited {
                    code: 1603,
                    until: std::time::Instant::now(),
                },
                one(
                    "The installation failed: VB-CABLE setup exited with code 1603",
                    LineKind::Problem,
                ),
            ),
            (
                offer(OfferNote::AlreadyRunning),
                one(
                    "An installation is already running, or another user may hold the \
                     installation guard. Wait for it to finish, then try again.",
                    LineKind::Warning,
                ),
            ),
            (
                offer(OfferNote::Denied),
                one(
                    "The administrator authorization was denied, so nothing was installed.",
                    LineKind::Problem,
                ),
            ),
            (
                offer(OfferNote::Unknown("osascript exited with 1".into())),
                one(
                    "The installer's result is unknown, so it is not known whether the driver \
                     files were copied: osascript exited with 1",
                    LineKind::Problem,
                ),
            ),
            (
                offer(OfferNote::NotCommitted("copy".into())),
                one(
                    "The installation stopped at the copy step. Nothing was changed: an \
                     installed driver was left as it was.",
                    LineKind::Problem,
                ),
            ),
            (
                offer(OfferNote::NoPrivileges),
                one(
                    "The installer did not get administrator rights, so nothing was installed.",
                    LineKind::Problem,
                ),
            ),
            (
                offer(OfferNote::NothingInPlace),
                one(
                    "The installation failed while replacing the installed driver, and no \
                     driver is in place now. Try installing again.",
                    LineKind::Problem,
                ),
            ),
            (
                InstallState::SetupSlow,
                one(
                    "Setup is taking unusually long. It is still running; wait for it to \
                     finish.",
                    LineKind::Warning,
                ),
            ),
            (
                InstallState::RestartNeeded,
                one(
                    "Setup finished, but Sound-Babound hasn't detected VB-CABLE. Restart \
                     Windows. If the device is still missing, use the VB-Audio download page.",
                    LineKind::Warning,
                ),
            ),
            (
                InstallState::DriverNotConfirmed(Unconfirmed::RestartFailed),
                one(
                    "Driver files were copied, but the macOS audio service could not be \
                     restarted. Restart the Mac to finish.",
                    LineKind::Warning,
                ),
            ),
            (
                InstallState::DriverNotConfirmed(Unconfirmed::ReplacementUnconfirmed),
                one(
                    "Driver files were copied, but Sound-Babound could not confirm that the \
                     macOS audio service restarted. Restart the Mac to finish.",
                    LineKind::Warning,
                ),
            ),
            (
                InstallState::DriverNotConfirmed(Unconfirmed::DeviceNotDetected),
                one(
                    "Driver files were copied, but Sound-Babound hasn't detected the \
                     Sound-Babound Mic device. Restart the Mac to finish.",
                    LineKind::Warning,
                ),
            ),
        ];
        for (state, expected) in cases {
            let case = format!("{state:?}");
            assert_eq!(lines(state), expected, "{case}");
        }
        assert_eq!(
            enable_failed_text("the app is quitting"),
            "\"Mic to call\" could not be turned on: the app is quitting"
        );
    }
}
