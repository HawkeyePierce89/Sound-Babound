//! The main window's missing-device block, pure.
//!
//! "Mic to call" needs a virtual audio cable. While the configured device is
//! absent, the window explains what is missing above the list and the
//! settings page. [`block`] decides whether the block shows and what it
//! says, [`install_lines`] what it says of an install from the window, and
//! [`PostInstallNote`] is the note once the installed device is there; the
//! view only draws them. Every text is a catalogue entry, rendered in the
//! language the view passes; codes, steps' wire words and the installer's
//! own output stay as they are.

use crate::config::DeviceTarget;
use crate::config_edit::EditFailure;
use crate::install::driver::{TxStep, UnknownCause};
use crate::install::flow::{InstallState, InstallView, OfferNote, Unconfirmed};
use crate::lang::Lang;
use crate::platform::DeviceSetup;
use crate::presence::Presence;
use crate::text::Text;
use crate::window::style::CardTone;

/// The vendor page.
pub const VB_CABLE_URL: &str = "https://www.vb-cable.com";

/// The line for a driver transaction that stopped before its commit, at
/// `step`.
pub fn driver_failed_text(step: TxStep) -> Text {
    Text::BlockNotCommitted { step }
}

/// The line for a driver install whose result is unknown, for `cause`.
pub fn commit_unknown_text(cause: &UnknownCause) -> Text {
    Text::BlockCommitUnknown {
        cause: Box::new(cause.text()),
    }
}

/// The install button's text for `setup`.
pub fn install_button_text(setup: &DeviceSetup) -> Text {
    match setup {
        DeviceSetup::Driver { .. } => Text::BlockInstallDriver,
        DeviceSetup::VbCable | DeviceSetup::Hint(_) => Text::BlockInstallVbCable,
    }
}

/// Whether the install button for `setup` can start an install while the
/// device is in `presence`: the driver install starts only for an absent
/// device (`DriverFlow::start`), so its button is disabled otherwise (a
/// block shown for an unconfirmed install while the presence is unknown);
/// VB-CABLE's does not depend on the presence.
pub fn startable(setup: &DeviceSetup, presence: Presence) -> bool {
    match setup {
        DeviceSetup::Driver { .. } => presence == Presence::Absent,
        DeviceSetup::VbCable | DeviceSetup::Hint(_) => true,
    }
}

/// The post-install note's text for `setup`.
pub fn note_text(setup: &DeviceSetup) -> Text {
    match setup {
        DeviceSetup::Driver { .. } => Text::NoteDriverInstalled,
        DeviceSetup::VbCable | DeviceSetup::Hint(_) => Text::NoteVbCableInstalled,
    }
}

/// The line for a failed install, for `reason`.
pub fn failed_text(reason: Text) -> Text {
    Text::BlockInstallFailed {
        reason: Box::new(reason),
    }
}

/// The line under the note when turning the mic on after the install
/// failed, for `error`.
pub fn enable_failed_text(error: &EditFailure) -> Text {
    Text::NoteEnableFailed {
        error: Box::new(error.text()),
    }
}

/// The note shown once an install from the window found its device, until
/// it is dismissed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PostInstallNote {
    /// Why turning "Mic to call" on afterwards failed, if it did.
    pub enable_error: Option<EditFailure>,
    /// The mic is on, but the app may not use the microphone
    /// ([`Text::NoteMicAccessDenied`]).
    pub capture_denied: bool,
}

impl PostInstallNote {
    /// The note's lines for `setup` in `lang`: the text, then the denied
    /// microphone access (a warning) and the failed auto-enable (a
    /// problem), each when it applies.
    pub fn lines(&self, setup: &DeviceSetup, lang: Lang) -> NoteLines {
        NoteLines {
            text: note_text(setup).render(lang),
            denied: self
                .capture_denied
                .then(|| Text::NoteMicAccessDenied.render(lang)),
            failed: self
                .enable_error
                .as_ref()
                .map(|error| enable_failed_text(error).render(lang)),
        }
    }
}

/// The post-install note's lines, rendered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteLines {
    pub text: String,
    pub denied: Option<String>,
    pub failed: Option<String>,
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

/// The install's lines for `view`, each a catalogue text with its kind.
fn install_line_texts(view: &InstallView) -> Vec<(Text, LineKind)> {
    let progress = |text| (text, LineKind::Progress);
    let warning = |text| (text, LineKind::Warning);
    let problem = |text| (text, LineKind::Problem);
    match &view.state {
        InstallState::Offer {
            note: OfferNote::None,
        }
        | InstallState::Installed { .. } => Vec::new(),
        InstallState::Offer {
            note: OfferNote::Failed(reason),
        } => vec![problem(failed_text(reason.text()))],
        InstallState::Offer {
            note: OfferNote::Exited(code),
        }
        | InstallState::Exited { code, .. } => {
            vec![problem(failed_text(Text::BlockSetupExited { code: *code }))]
        }
        InstallState::Offer {
            note: OfferNote::AlreadyRunning,
        } => vec![warning(Text::BlockAlreadyRunning)],
        InstallState::Preparing => vec![progress(Text::BlockPreparing)],
        InstallState::AwaitingApproval => vec![
            progress(Text::BlockAwaitingApproval),
            (Text::BlockDeviceSoftwareNote, LineKind::Info),
        ],
        InstallState::Installing { .. } => vec![progress(Text::BlockInstalling)],
        InstallState::SetupSlow => vec![warning(Text::BlockSetupSlow)],
        InstallState::WaitingForDevice { .. } => vec![progress(Text::BlockFinishing)],
        InstallState::RestartNeeded => vec![warning(Text::BlockRestartNeeded)],
        InstallState::Offer {
            note: OfferNote::Denied,
        } => vec![problem(Text::BlockDenied)],
        InstallState::Offer {
            note: OfferNote::Unknown(cause),
        } => vec![problem(commit_unknown_text(cause))],
        InstallState::Offer {
            note: OfferNote::NotCommitted(step),
        } => vec![problem(driver_failed_text(*step))],
        InstallState::Offer {
            note: OfferNote::NoPrivileges,
        } => vec![problem(Text::BlockNoPrivileges)],
        InstallState::Offer {
            note: OfferNote::NothingInPlace,
        } => vec![problem(Text::BlockNothingInPlace)],
        InstallState::Authorizing => vec![progress(Text::BlockAuthorizing)],
        InstallState::ConfirmingRestart { .. } => vec![progress(Text::BlockConfirmingRestart)],
        InstallState::DetectingDriver { .. } => vec![progress(Text::BlockDetectingDriver)],
        InstallState::DriverNotConfirmed(unconfirmed) => vec![warning(match unconfirmed {
            Unconfirmed::RestartFailed => Text::BlockRestartFailed,
            Unconfirmed::ReplacementUnconfirmed => Text::BlockReplacementUnconfirmed,
            Unconfirmed::DeviceNotDetected => Text::BlockDeviceNotDetected,
        })],
    }
}

/// The install's lines for `view`, rendered in `lang`.
pub fn install_lines(view: &InstallView, lang: Lang) -> InstallLines {
    let lines = install_line_texts(view)
        .into_iter()
        .map(|(text, kind)| StatusLine::new(text.render(lang), kind))
        .collect();
    InstallLines {
        lines,
        button_enabled: !view.running,
    }
}

/// What the block offers to get the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// The one-click install ([`install_button_text`]).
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

/// A line of the block, rendered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    Text(String),
    /// Text followed by a link to `url`.
    TextWithLink {
        text: String,
        link: String,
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
pub fn custom_not_found(pattern: &str) -> Text {
    Text::BlockCustomNotFound {
        pattern: pattern.to_owned(),
    }
}

/// The block for `target` while the device is in `presence`, or nothing,
/// rendered in `lang`.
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
    setup: &DeviceSetup,
    offer: Offer,
    install: InstallActivity,
    lang: Lang,
) -> Option<BlockView> {
    if presence != Presence::Absent && install == InstallActivity::Idle {
        return None;
    }
    let text = |text: Text| Line::Text(text.render(lang));
    if target.explicit {
        let lines = if presence == Presence::Absent {
            vec![
                text(Text::BlockIntro),
                text(custom_not_found(&target.pattern)),
            ]
        } else {
            Vec::new()
        };
        return Some(BlockView::Custom { lines });
    }
    let intro = text(Text::BlockIntro);
    Some(match (setup, offer) {
        // Without an installable driver, macOS gives its hint like the
        // platforms that install nothing.
        (DeviceSetup::Hint(hint), _) | (DeviceSetup::Driver { hint }, Offer::Link) => {
            BlockView::Platform {
                lines: vec![intro, Line::Text(capitalized(&hint.render(lang)))],
                offer: None,
            }
        }
        (DeviceSetup::Driver { .. }, Offer::Button) => BlockView::Platform {
            lines: vec![
                intro,
                text(Text::BlockDriverLine),
                text(Text::BlockDriverApproval),
                text(Text::BlockEnablesWhenDone),
            ],
            offer: Some(Offer::Button),
        },
        (DeviceSetup::VbCable, _) => {
            let after = match offer {
                Offer::Button => Text::BlockEnablesWhenDone,
                Offer::Link => Text::BlockVbCableManual,
            };
            BlockView::Platform {
                lines: vec![
                    intro,
                    Line::TextWithLink {
                        text: Text::BlockVbCableLine.render(lang),
                        link: Text::BlockVbCableLink.render(lang),
                        url: VB_CABLE_URL,
                    },
                    text(Text::BlockVbCableApproval),
                    text(after),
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
    use crate::install::OsError;
    use crate::install::driver::{Excerpt, TxStep, UnknownCause};
    use crate::install::fail::FailReason;
    use crate::test_support::en;

    // The English renderings the tests before the localization checked;
    // the Russian ones call the module's functions with `Lang::Ru`.

    fn block(
        target: &DeviceTarget,
        presence: Presence,
        setup: DeviceSetup,
        offer: Offer,
        install: InstallActivity,
    ) -> Option<BlockView> {
        super::block(target, presence, &setup, offer, install, Lang::En)
    }

    fn install_lines(view: &InstallView) -> InstallLines {
        super::install_lines(view, Lang::En)
    }

    fn install_button_text(setup: DeviceSetup) -> &'static str {
        en(super::install_button_text(&setup))
    }

    fn note_text(setup: DeviceSetup) -> &'static str {
        en(super::note_text(&setup))
    }

    fn startable(setup: DeviceSetup, presence: Presence) -> bool {
        super::startable(&setup, presence)
    }

    fn default_target() -> DeviceTarget {
        DeviceTarget {
            pattern: "CABLE Input".to_string(),
            prefer: None,
            explicit: false,
        }
    }

    const MAC_HINT: Text = Text::MicHintMacos;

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
        assert!(text.starts_with(en(Text::BlockIntro)));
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
                    Line::Text(en(Text::BlockIntro).to_string()),
                    Line::Text(
                        "Install the Sound-Babound Mic driver (scripts/install-driver-macos.sh), \
                         then choose \"Sound-Babound Mic\" as the microphone in the call app."
                            .to_string()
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
        assert!(text.starts_with(en(Text::BlockIntro)));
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
            text: en(Text::BlockVbCableLine).to_owned(),
            link: en(Text::BlockVbCableLink).to_owned(),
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
        assert!(text.contains(en(Text::BlockVbCableManual)));
        assert!(!text.contains(en(Text::BlockEnablesWhenDone)));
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
            (InstallState::Preparing, &[en(Text::BlockPreparing)]),
            (
                InstallState::AwaitingApproval,
                &[
                    en(Text::BlockAwaitingApproval),
                    en(Text::BlockDeviceSoftwareNote),
                ],
            ),
            (
                InstallState::Installing {
                    slow_at: std::time::Instant::now(),
                },
                &[en(Text::BlockInstalling)],
            ),
            (InstallState::SetupSlow, &[en(Text::BlockSetupSlow)]),
            (
                InstallState::WaitingForDevice { until },
                &[en(Text::BlockFinishing)],
            ),
            (InstallState::RestartNeeded, &[en(Text::BlockRestartNeeded)]),
            (
                InstallState::Offer {
                    note: OfferNote::AlreadyRunning,
                },
                &[en(Text::BlockAlreadyRunning)],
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
                note: OfferNote::Failed(FailReason::Extract(OsError::os(
                    "VB-CABLE setup exited with code 3",
                ))),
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
        assert!(
            !en(Text::BlockRestartNeeded)
                .to_lowercase()
                .contains("installed")
        );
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
            text: en(Text::BlockVbCableLine).to_owned(),
            link: en(Text::BlockVbCableLink).to_owned(),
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
                note: OfferNote::Failed(FailReason::Extract(OsError::os("x"))),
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
        hint: Text::MicHintMacos,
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
                    Line::Text(en(Text::BlockIntro).to_string()),
                    Line::Text(en(Text::BlockDriverLine).to_string()),
                    Line::Text(en(Text::BlockDriverApproval).to_string()),
                    Line::Text(en(Text::BlockEnablesWhenDone).to_string()),
                ],
                offer: Some(Offer::Button),
            }
        );
        assert!(en(Text::BlockDriverApproval).contains("administrator password"));
        assert!(en(Text::BlockDriverApproval).contains("all audio on the Mac stops for a moment"));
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
                    Line::Text(en(Text::BlockIntro).to_string()),
                    Line::Text(
                        "Install the Sound-Babound Mic driver (scripts/install-driver-macos.sh), then choose \
                         \"Sound-Babound Mic\" as the microphone in the call app."
                            .to_string()
                    ),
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
            (InstallState::Authorizing, en(Text::BlockAuthorizing)),
            (
                InstallState::ConfirmingRestart { until },
                en(Text::BlockConfirmingRestart),
            ),
            (
                InstallState::DetectingDriver { until },
                en(Text::BlockDetectingDriver),
            ),
            (
                InstallState::DriverNotConfirmed(Unconfirmed::RestartFailed),
                en(Text::BlockRestartFailed),
            ),
            (
                InstallState::DriverNotConfirmed(Unconfirmed::ReplacementUnconfirmed),
                en(Text::BlockReplacementUnconfirmed),
            ),
            (
                InstallState::DriverNotConfirmed(Unconfirmed::DeviceNotDetected),
                en(Text::BlockDeviceNotDetected),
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
            (en(Text::BlockRestartFailed), "could not be restarted"),
            (
                en(Text::BlockReplacementUnconfirmed),
                "could not confirm that the macOS audio service restarted",
            ),
            (en(Text::BlockDeviceNotDetected), "hasn't detected"),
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
                offer(OfferNote::Failed(FailReason::Extract(OsError::os(
                    "disk full",
                )))),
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
                offer(OfferNote::Unknown(UnknownCause::UnexpectedOutput {
                    excerpt: "exit 1".to_owned(),
                })),
                vec![Problem],
                CardTone::Danger,
            ),
            (
                offer(OfferNote::NotCommitted(TxStep::Copy)),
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
                StatusLine::new(en(Text::BlockAwaitingApproval), LineKind::Progress),
                StatusLine::new(en(Text::BlockDeviceSoftwareNote), LineKind::Info),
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
            (OfferNote::Denied, en(Text::BlockDenied).to_owned()),
            (
                OfferNote::Unknown(UnknownCause::UnexpectedOutput {
                    excerpt: "exit 1".to_owned(),
                }),
                "The installer's result is unknown, so it is not known whether the driver files \
                 were copied: unexpected installer output: exit 1"
                    .to_owned(),
            ),
            (
                OfferNote::NotCommitted(TxStep::Signature),
                "The installation stopped at the signature step. Nothing was changed: an \
                 installed driver was left as it was."
                    .to_owned(),
            ),
            (
                OfferNote::NoPrivileges,
                en(Text::BlockNoPrivileges).to_owned(),
            ),
            (
                OfferNote::NothingInPlace,
                en(Text::BlockNothingInPlace).to_owned(),
            ),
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
        assert!(en(Text::BlockNoPrivileges).contains("administrator rights"));
        assert!(en(Text::BlockNoPrivileges).contains("nothing was installed"));
        let copy = en(driver_failed_text(TxStep::Copy));
        assert!(copy.contains("copy step"), "{copy}");
        assert!(
            copy.contains("an installed driver was left as it was"),
            "{copy}"
        );
        let unknown = en(commit_unknown_text(&UnknownCause::NoResult));
        assert!(unknown.contains("not known whether the driver files were copied"));
        assert!(
            unknown.ends_with("the installer gave no result"),
            "{unknown}"
        );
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
        assert_eq!(install_button_text(DRIVER), en(Text::BlockInstallDriver));
        assert_eq!(
            install_button_text(DeviceSetup::VbCable),
            en(Text::BlockInstallVbCable)
        );
        assert_eq!(note_text(DRIVER), en(Text::NoteDriverInstalled));
        assert_eq!(
            note_text(DeviceSetup::VbCable),
            en(Text::NoteVbCableInstalled)
        );
        assert!(
            en(Text::NoteDriverInstalled)
                .contains("choose \"Sound-Babound Mic\" as the microphone")
        );
        assert_eq!(en(Text::BlockInstallDriver), "Install Sound-Babound Mic");
        // The authorization dialog's text, in both languages: it names the
        // app and the driver.
        let prompt = |lang| Text::DriverPrompt.render(lang);
        assert_eq!(
            prompt(Lang::En),
            "Sound-Babound wants to install its audio driver, Sound-Babound Mic, so that call \
             apps can use it as a microphone."
        );
        assert!(prompt(Lang::En).contains("driver"));
        assert!(prompt(Lang::Ru).contains("Sound-Babound"));
        assert!(prompt(Lang::Ru).contains("«Sound-Babound Mic»"));
        assert!(prompt(Lang::Ru).contains("драйвер"));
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
                offer(OfferNote::Failed(FailReason::Extract(OsError::os(
                    "no install folder: denied",
                )))),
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
                offer(OfferNote::Unknown(UnknownCause::Exited {
                    code: 1,
                    excerpt: Excerpt::Line("execution error".to_owned()),
                })),
                one(
                    "The installer's result is unknown, so it is not known whether the driver \
                     files were copied: the installer exited with code 1: execution error",
                    LineKind::Problem,
                ),
            ),
            (
                offer(OfferNote::NotCommitted(TxStep::Copy)),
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
            enable_failed_text(&EditFailure::Refused(
                crate::controller::Refusal::ShuttingDown
            ))
            .render(Lang::En),
            "\"Mic to call\" could not be turned on: the app is quitting"
        );
    }

    /// Every install state's and note's lines in Russian, independent
    /// literals, with the same kinds as the English ones.
    #[test]
    fn every_install_state_and_note_reads_in_russian() {
        let until = std::time::Instant::now();
        let lines = |state: InstallState, lang| -> Vec<(String, LineKind)> {
            super::install_lines(&view_of(state, false), lang)
                .lines
                .into_iter()
                .map(|line| (line.text, line.kind))
                .collect()
        };
        let offer = |note| InstallState::Offer { note };
        let one = |text: &str, kind| vec![(text.to_string(), kind)];
        let exited = "Установка не удалась: установщик VB-CABLE завершился с кодом 3";
        let cases = [
            (offer(OfferNote::None), Vec::new()),
            (InstallState::Installed { enable: None }, Vec::new()),
            (
                offer(OfferNote::Failed(FailReason::NoFolder(OsError::os(
                    "denied",
                )))),
                one(
                    "Установка не удалась: нет папки для установки: denied",
                    LineKind::Problem,
                ),
            ),
            (offer(OfferNote::Exited(3)), one(exited, LineKind::Problem)),
            (
                InstallState::Exited { code: 3, until },
                one(exited, LineKind::Problem),
            ),
            (
                offer(OfferNote::AlreadyRunning),
                one(
                    "Установка уже выполняется, или защиту установки может удерживать другой \
                     пользователь. Дождитесь её завершения и попробуйте снова.",
                    LineKind::Warning,
                ),
            ),
            (
                InstallState::Preparing,
                one("Подготовка к установке…", LineKind::Progress),
            ),
            (
                InstallState::AwaitingApproval,
                vec![
                    (
                        "Ожидание подтверждения Windows…".to_owned(),
                        LineKind::Progress,
                    ),
                    (
                        "Windows может также спросить, устанавливать ли программное \
                         обеспечение устройства: разрешите это."
                            .to_owned(),
                        LineKind::Info,
                    ),
                ],
            ),
            (
                InstallState::Installing { slow_at: until },
                one("Установка VB-CABLE…", LineKind::Progress),
            ),
            (
                InstallState::SetupSlow,
                one(
                    "Установщик работает необычно долго. Он ещё выполняется; дождитесь его \
                     завершения.",
                    LineKind::Warning,
                ),
            ),
            (
                InstallState::WaitingForDevice { until },
                one(
                    "Завершение: ожидание, пока Windows добавит устройство VB-CABLE…",
                    LineKind::Progress,
                ),
            ),
            (
                InstallState::RestartNeeded,
                one(
                    "Установщик завершил работу, но Sound-Babound не обнаружил VB-CABLE. \
                     Перезагрузите Windows. Если устройства по-прежнему нет, воспользуйтесь \
                     страницей загрузки VB-Audio.",
                    LineKind::Warning,
                ),
            ),
            (
                offer(OfferNote::Denied),
                one(
                    "В подтверждении администратора отказано, поэтому ничего не установлено.",
                    LineKind::Problem,
                ),
            ),
            (
                offer(OfferNote::Unknown(UnknownCause::Exited {
                    code: 1,
                    excerpt: Excerpt::Line("execution error".to_owned()),
                })),
                one(
                    "Результат установщика неизвестен, поэтому неизвестно, были ли \
                     скопированы файлы драйвера: установщик завершился с кодом 1: execution \
                     error",
                    LineKind::Problem,
                ),
            ),
            (
                offer(OfferNote::NotCommitted(TxStep::Copy)),
                one(
                    "Установка остановилась на шаге «копирование». Ничего не изменено: \
                     установленный драйвер оставлен как был.",
                    LineKind::Problem,
                ),
            ),
            (
                offer(OfferNote::NoPrivileges),
                one(
                    "Установщик не получил прав администратора, поэтому ничего не \
                     установлено.",
                    LineKind::Problem,
                ),
            ),
            (
                offer(OfferNote::NothingInPlace),
                one(
                    "Установка не удалась при замене установленного драйвера, и сейчас \
                     драйвера нет. Попробуйте установить его снова.",
                    LineKind::Problem,
                ),
            ),
            (
                InstallState::Authorizing,
                one(
                    "Ожидание подтверждения администратора, затем установка Sound-Babound \
                     Mic…",
                    LineKind::Progress,
                ),
            ),
            (
                InstallState::ConfirmingRestart { until },
                one(
                    "Файлы драйвера скопированы. Ожидание перезапуска аудиослужбы macOS…",
                    LineKind::Progress,
                ),
            ),
            (
                InstallState::DetectingDriver { until },
                one(
                    "Аудиослужба macOS перезапустилась. Ожидание устройства Sound-Babound Mic…",
                    LineKind::Progress,
                ),
            ),
            (
                InstallState::DriverNotConfirmed(Unconfirmed::RestartFailed),
                one(
                    "Файлы драйвера скопированы, но аудиослужбу macOS не удалось \
                     перезапустить. Чтобы завершить установку, перезагрузите Mac.",
                    LineKind::Warning,
                ),
            ),
            (
                InstallState::DriverNotConfirmed(Unconfirmed::ReplacementUnconfirmed),
                one(
                    "Файлы драйвера скопированы, но Sound-Babound не смог подтвердить, что \
                     аудиослужба macOS перезапустилась. Чтобы завершить установку, \
                     перезагрузите Mac.",
                    LineKind::Warning,
                ),
            ),
            (
                InstallState::DriverNotConfirmed(Unconfirmed::DeviceNotDetected),
                one(
                    "Файлы драйвера скопированы, но Sound-Babound не обнаружил устройство \
                     Sound-Babound Mic. Чтобы завершить установку, перезагрузите Mac.",
                    LineKind::Warning,
                ),
            ),
        ];
        for (state, expected) in cases {
            let case = format!("{state:?}");
            let kinds = |lines: Vec<(String, LineKind)>| -> Vec<LineKind> {
                lines.into_iter().map(|(_, kind)| kind).collect()
            };
            assert_eq!(
                kinds(lines(state.clone(), Lang::En)),
                kinds(expected.clone()),
                "{case}"
            );
            assert_eq!(lines(state, Lang::Ru), expected, "{case}");
        }
    }

    #[test]
    fn the_russian_not_confirmed_texts_never_claim_a_working_driver() {
        for (text, step) in [
            (
                Text::BlockRestartFailed,
                "аудиослужбу macOS не удалось перезапустить",
            ),
            (
                Text::BlockReplacementUnconfirmed,
                "не смог подтвердить, что аудиослужба macOS перезапустилась",
            ),
            (Text::BlockDeviceNotDetected, "не обнаружил устройство"),
        ] {
            let text = text.render(Lang::Ru);
            assert!(text.starts_with("Файлы драйвера скопированы"), "{text}");
            assert!(text.contains(step), "{text}");
            assert!(text.contains("перезагрузите Mac"), "{text}");
            let lower = text.to_lowercase();
            for claim in ["установлен ", "установлен.", "работает", "готов"]
            {
                assert!(!lower.contains(claim), "{text}");
            }
        }
    }

    #[test]
    fn the_russian_driver_approval_keeps_both_warnings() {
        let approval = Text::BlockDriverApproval.render(Lang::Ru);
        assert!(approval.contains("пароль администратора"), "{approval}");
        assert!(
            approval.contains("весь звук на Mac ненадолго прервётся"),
            "{approval}"
        );
        let view = super::block(
            &mac_target(),
            Presence::Absent,
            &DRIVER,
            Offer::Button,
            InstallActivity::Idle,
            Lang::Ru,
        )
        .expect("shown");
        assert!(view.lines().contains(&Line::Text(approval)));
    }

    #[test]
    fn the_russian_failure_facts_match_the_english_ones() {
        let no_privileges = Text::BlockNoPrivileges.render(Lang::Ru);
        assert!(no_privileges.contains("прав администратора"));
        assert!(no_privileges.contains("ничего не установлено"));
        let step = driver_failed_text(TxStep::Copy).render(Lang::Ru);
        assert!(step.contains("«копирование»"), "{step}");
        assert!(
            step.contains("установленный драйвер оставлен как был"),
            "{step}"
        );
        // A recognized step is named in Russian, never by its wire word.
        for tx in TxStep::ALL {
            let text = driver_failed_text(tx).render(Lang::Ru);
            assert!(!text.contains(tx.as_str()), "{text}");
            assert!(
                driver_failed_text(tx)
                    .render(Lang::En)
                    .contains(&format!("the {} step", tx.as_str()))
            );
        }
        let restart = Text::BlockRestartNeeded.render(Lang::Ru);
        assert!(restart.contains("Перезагрузите Windows"), "{restart}");
        assert!(!restart.contains("установлен "), "{restart}");
    }

    /// Every unknown cause, in Russian, still says that it is unknown
    /// whether the files were copied, and keeps the installer's own output
    /// and codes as they are.
    #[test]
    fn the_russian_unknown_lines_say_the_copy_is_unknown() {
        for (cause, kept) in [
            (
                UnknownCause::Exited {
                    code: 2,
                    excerpt: Excerpt::Line("boom".to_owned()),
                },
                vec!["2", "boom"],
            ),
            (
                UnknownCause::Exited {
                    code: 2,
                    excerpt: Excerpt::NoOutput,
                },
                vec!["2", "нет вывода"],
            ),
            (
                UnknownCause::Signal {
                    excerpt: Excerpt::Line("killed".to_owned()),
                },
                vec!["killed"],
            ),
            (UnknownCause::NoResult, vec![]),
            (
                UnknownCause::UnexpectedOutput {
                    excerpt: "SBOSA1 what".to_owned(),
                },
                vec!["SBOSA1 what"],
            ),
            (
                UnknownCause::UnreadableResult {
                    excerpt: "SBTX1 committed x".to_owned(),
                },
                vec!["SBTX1 committed x"],
            ),
            (
                UnknownCause::AuthorizationFailed {
                    code: "-60008".to_owned(),
                    excerpt: "no rights".to_owned(),
                },
                vec!["-60008", "no rights"],
            ),
            (UnknownCause::RunnerEnded, vec![]),
        ] {
            let text = commit_unknown_text(&cause).render(Lang::Ru);
            assert!(
                text.starts_with(
                    "Результат установщика неизвестен, поэтому неизвестно, были ли \
                     скопированы файлы драйвера: "
                ),
                "{text}"
            );
            for kept in kept {
                assert!(text.contains(kept), "{kept} missing from {text}");
            }
        }
    }

    #[test]
    fn the_russian_blocks_and_note() {
        let render = |setup: &DeviceSetup, offer| {
            super::block(
                &default_target(),
                Presence::Absent,
                setup,
                offer,
                InstallActivity::Idle,
                Lang::Ru,
            )
            .expect("shown")
        };
        let intro = "Для «Микрофона в звонок» нужен виртуальный аудиокабель: приложение \
                     воспроизводит в него звук, а приложение для звонков записывает из него, \
                     как из микрофона.";
        assert_eq!(
            render(&DeviceSetup::VbCable, Offer::Button),
            BlockView::Platform {
                lines: vec![
                    Line::Text(intro.to_owned()),
                    Line::TextWithLink {
                        text: "Его даёт VB-CABLE, виртуальный аудиокабель от VB-Audio. Он \
                               распространяется как donationware:"
                            .to_owned(),
                        link: "www.vb-cable.com".to_owned(),
                        url: VB_CABLE_URL,
                    },
                    Line::Text(
                        "Windows попросит подтверждения администратора, и может понадобиться \
                         перезагрузка Windows."
                            .to_owned()
                    ),
                    Line::Text(
                        "Когда установка закончится, «Микрофон в звонок» включится.".to_owned()
                    ),
                ],
                offer: Some(Offer::Button),
            }
        );
        let link = render(&DeviceSetup::VbCable, Offer::Link);
        assert_eq!(
            link.lines().last(),
            Some(&Line::Text(
                "Когда он будет установлен, «Микрофон в звонок» можно будет включить.".to_owned()
            ))
        );
        assert_eq!(
            render(&DRIVER, Offer::Button).lines()[1..],
            [
                Line::Text(
                    "Его даёт Sound-Babound Mic, собственный аудиодрайвер приложения. Он \
                     поставляется вместе с приложением."
                        .to_owned()
                ),
                Line::Text(Text::BlockDriverApproval.render(Lang::Ru)),
                Line::Text("Когда установка закончится, «Микрофон в звонок» включится.".to_owned()),
            ]
        );
        // The hint is capitalized as a Russian sentence.
        assert_eq!(
            render(&DRIVER, Offer::Link).lines()[1],
            Line::Text(
                "Установите драйвер Sound-Babound Mic (scripts/install-driver-macos.sh), затем \
                 выберите «Sound-Babound Mic» в качестве микрофона в приложении для звонков."
                    .to_owned()
            )
        );
        let custom = super::block(
            &DeviceTarget {
                pattern: "Speakers".to_owned(),
                prefer: None,
                explicit: true,
            },
            Presence::Absent,
            &DeviceSetup::VbCable,
            Offer::Button,
            InstallActivity::Idle,
            Lang::Ru,
        )
        .expect("shown");
        assert_eq!(
            custom.lines()[1],
            Line::Text(
                "Не найдено устройство вывода, в названии которого есть «Speakers». Это \
                 виртуальное устройство, которое указано в [mic] virtual_device в конфигурации."
                    .to_owned()
            )
        );
        assert_eq!(
            super::install_button_text(&DRIVER).render(Lang::Ru),
            "Установить Sound-Babound Mic"
        );
        assert_eq!(
            super::install_button_text(&DeviceSetup::VbCable).render(Lang::Ru),
            "Установить VB-CABLE"
        );
        let note = PostInstallNote {
            enable_error: Some(crate::test_support::read_only_config()),
            capture_denied: true,
        };
        assert_eq!(
            note.lines(&DRIVER, Lang::Ru),
            NoteLines {
                text: "Sound-Babound Mic установлен. В приложении для звонков выберите \
                       «Sound-Babound Mic» в качестве микрофона."
                    .to_owned(),
                denied: Some(
                    "У Sound-Babound нет доступа к вашему микрофону, поэтому в звонке слышны \
                     только звуки. Разрешите доступ в Системных настройках: \
                     Конфиденциальность и безопасность, Микрофон."
                        .to_owned()
                ),
                failed: Some(
                    "Не удалось включить «Микрофон в звонок»: не удалось записать \
                     конфигурацию /cfg/config.toml: read-only file system"
                        .to_owned()
                ),
            }
        );
        assert_eq!(
            note.lines(&DeviceSetup::VbCable, Lang::En),
            NoteLines {
                text: en(Text::NoteVbCableInstalled).to_owned(),
                denied: Some(en(Text::NoteMicAccessDenied).to_owned()),
                failed: Some(format!(
                    "\"Mic to call\" could not be turned on: {}",
                    crate::test_support::READ_ONLY_TEXT
                )),
            }
        );
        assert_eq!(
            PostInstallNote::default()
                .lines(&DeviceSetup::VbCable, Lang::Ru)
                .text,
            "VB-CABLE установлен. В приложении для звонков выберите «CABLE Output» в качестве \
             микрофона."
        );
    }

    /// Each platform's setup hint, in both languages.
    #[test]
    fn each_platform_s_setup_hint_in_both_languages() {
        for (hint, english, russian) in [
            (
                Text::MicHintMacos,
                "install the Sound-Babound Mic driver (scripts/install-driver-macos.sh), then \
                 choose \"Sound-Babound Mic\" as the microphone in the call app",
                "установите драйвер Sound-Babound Mic (scripts/install-driver-macos.sh), затем \
                 выберите «Sound-Babound Mic» в качестве микрофона в приложении для звонков",
            ),
            (
                Text::MicHintWindows,
                "install VB-CABLE from the Sound-Babound window (or from www.vb-cable.com), then \
                 choose \"CABLE Output\" as the microphone in the call app",
                "установите VB-CABLE из окна Sound-Babound (или с www.vb-cable.com), затем \
                 выберите «CABLE Output» в качестве микрофона в приложении для звонков",
            ),
            (
                Text::MicHintLinux,
                "choose \"Sound-Babound Mic\" as the microphone in the call app",
                "выберите «Sound-Babound Mic» в качестве микрофона в приложении для звонков",
            ),
            (
                Text::MicHintOther,
                "set [mic] virtual_device to a virtual audio cable's playback device",
                "укажите в [mic] virtual_device устройство воспроизведения виртуального \
                 аудиокабеля",
            ),
        ] {
            assert_eq!(hint.render(Lang::En), english);
            assert_eq!(hint.render(Lang::Ru), russian);
            for (lang, text) in [(Lang::En, english), (Lang::Ru, russian)] {
                let view = super::block(
                    &default_target(),
                    Presence::Absent,
                    &DeviceSetup::Hint(hint.clone()),
                    Offer::Link,
                    InstallActivity::Idle,
                    lang,
                )
                .expect("shown");
                assert_eq!(view.lines()[1], Line::Text(capitalized(text)));
            }
        }
    }
}
