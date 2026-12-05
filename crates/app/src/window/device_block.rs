//! The main window's missing-device block, pure.
//!
//! "Mic to call" needs a virtual audio cable. While the configured device is
//! absent, the window explains what is missing above the list and the
//! settings page. [`block`] decides whether the block shows and what it
//! says; the view only draws the [`BlockView`].

use crate::config::DeviceTarget;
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
    /// An install is running (preparing, waiting for approval, installing
    /// or waiting for the device).
    #[allow(dead_code)]
    Running,
    /// The install finished, but the device needs a restart of Windows.
    #[allow(dead_code)]
    RestartNeeded,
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
/// custom block, which names it and offers nothing; otherwise the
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
        return Some(BlockView::Custom {
            lines: vec![
                Line::Text(INTRO.to_string()),
                Line::Text(custom_not_found(&target.pattern)),
            ],
        });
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

    #[test]
    fn capitalized_makes_a_sentence() {
        assert_eq!(capitalized("install it"), "Install it.");
        assert_eq!(capitalized("Done."), "Done.");
        assert_eq!(capitalized(""), "");
    }
}
