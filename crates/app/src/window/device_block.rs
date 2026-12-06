//! The main window's missing-device block, pure.
//!
//! "Mic to call" needs a virtual audio cable. While the configured device is
//! absent, the window explains what is missing above the list and the
//! settings page. [`block`] decides whether the block shows and what it
//! says, [`install_lines`] what it says of an install from the window, and
//! [`PostInstallNote`] is the note once the installed device is there; the
//! view only draws them.

use crate::config::DeviceTarget;
use crate::install::flow::{InstallState, InstallView, OfferNote};
use crate::platform::DeviceSetup;
use crate::presence::Presence;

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
}

/// A line the block shows of the install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusLine {
    pub text: String,
    /// Drawn as a problem (a failure).
    pub problem: bool,
}

/// What the block shows of an install, above its button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallLines {
    pub lines: Vec<StatusLine>,
    /// Whether the install button takes a click: not while an attempt runs.
    pub button_enabled: bool,
}

/// The install's lines for `view`.
pub fn install_lines(view: &InstallView) -> InstallLines {
    let line = |text: &str| StatusLine {
        text: text.to_owned(),
        problem: false,
    };
    let lines = match &view.state {
        InstallState::Offer {
            note: OfferNote::None,
        }
        | InstallState::Installed { .. } => Vec::new(),
        InstallState::Offer {
            note: OfferNote::Failed(reason),
        } => vec![StatusLine {
            text: failed_text(reason),
            problem: true,
        }],
        InstallState::Offer {
            note: OfferNote::Exited(code),
        }
        | InstallState::Exited { code, .. } => vec![StatusLine {
            text: failed_text(&format!("VB-CABLE setup exited with code {code}")),
            problem: true,
        }],
        InstallState::Offer {
            note: OfferNote::AlreadyRunning,
        } => vec![line(ALREADY_RUNNING)],
        InstallState::Preparing => vec![line(PREPARING)],
        InstallState::AwaitingApproval => {
            vec![line(AWAITING_APPROVAL), line(DEVICE_SOFTWARE_NOTE)]
        }
        InstallState::Installing { .. } => vec![line(INSTALLING)],
        InstallState::SetupSlow => vec![line(SETUP_SLOW)],
        InstallState::WaitingForDevice { .. } => vec![line(FINISHING)],
        InstallState::RestartNeeded => vec![line(RESTART_NEEDED)],
        // The driver's states and notes get their lines in Task 4.
        InstallState::Offer {
            note:
                OfferNote::Denied
                | OfferNote::Unknown(_)
                | OfferNote::NotCommitted(_)
                | OfferNote::NoPrivileges
                | OfferNote::NothingInPlace,
        }
        | InstallState::Authorizing
        | InstallState::ConfirmingRestart { .. }
        | InstallState::DetectingDriver { .. }
        | InstallState::DriverNotConfirmed(_) => Vec::new(),
    };
    InstallLines {
        lines,
        button_enabled: !view.running,
    }
}

/// What the block offers to get the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// The one-click install ([`INSTALL_BUTTON`]).
    Button,
    /// A link to the vendor page ([`VB_CABLE_URL`]).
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
/// platform's way to get it.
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
    Some(match setup {
        DeviceSetup::Hint(hint) => BlockView::Platform {
            lines: vec![intro, Line::Text(capitalized(hint))],
            offer: None,
        },
        DeviceSetup::VbCable => {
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

    #[test]
    fn capitalized_makes_a_sentence() {
        assert_eq!(capitalized("install it"), "Install it.");
        assert_eq!(capitalized("Done."), "Done.");
        assert_eq!(capitalized(""), "");
    }
}
