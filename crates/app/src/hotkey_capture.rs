//! Capturing a hotkey in the main window, and showing one.
//!
//! [`HotkeyCapture`] is the pure state machine of one hotkey field taking a
//! key press. While a field captures, every global hotkey is unregistered
//! (the controller's suspension), so the press reaches the window instead
//! of playing a sound:
//!
//! 1. A click on a field [`requests`](HotkeyCapture::request) a capture,
//!    which yields [`CaptureEffect::Suspend`]: the owner calls
//!    `Controller::suspend` (unregister every hotkey, bump the suspension
//!    generation) and posts `Ack(id)` through the event loop. That event is
//!    queued behind any hotkey event already in the loop, so a press made
//!    before the suspension is handled (and dropped, see
//!    `controller::hotkey_is_current`) before the field arms.
//! 2. The field [arms](HotkeyCapture::ack) only on the matching ack; keys
//!    before it are ignored.
//! 3. Every way out ([`CaptureEnd`]: set, clear, cancel, focus loss, view
//!    switch, hide, reload, removal of the target) yields exactly one
//!    [`Resume`]: the owner applies the edit first, if any, then calls
//!    `Controller::resume`, which registers the latest committed bindings.
//!    Once [`shut down`](HotkeyCapture::shutdown), nothing resumes and a
//!    late ack is discarded.
//!
//! [`hotkey_label`] spells a config hotkey for the window, and
//! [`draft_problem`] checks a captured hotkey against Stop all and every
//! other committed binding.

use global_hotkey::hotkey::{Code, HotKey, Modifiers};

use crate::hotkeys::{hotkey_spec, parse_hotkey};
use crate::platform::HotkeyStyle;
use crate::sound_list::SoundId;
use crate::window::keys::KeyCapture;

/// The field a capture is aimed at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaptureTarget {
    /// The hotkey of a sound row.
    Sound(SoundId),
    /// The Stop all hotkey in the settings view.
    StopAll,
}

/// The identity of one capture request. Ids are never reused, so an ack
/// for an ended request is recognized as stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CaptureId(pub u64);

/// Where the capture is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureState {
    /// No field captures.
    Idle,
    /// A field asked; the hotkeys are being suspended and the field waits
    /// for the ack ("Waiting…").
    Requested {
        id: CaptureId,
        target: CaptureTarget,
    },
    /// The ack came: the next key press goes to the field ("Press a key…").
    Armed {
        id: CaptureId,
        target: CaptureTarget,
    },
}

/// What the owner must do for the capture, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureEffect {
    /// Suspend the hotkeys (`Controller::suspend`), then post
    /// `Ack(id)` through the event loop.
    Suspend(CaptureId),
    /// Register the latest committed bindings again
    /// (`Controller::resume`).
    Resume,
}

/// Tells the owner to register the latest committed bindings again
/// (`Controller::resume`), after applying the capture's edit, if any.
#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resume;

/// Why a capture ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureEnd {
    /// A hotkey was pressed.
    Set,
    /// Escape cleared the field.
    Clear,
    /// The field was clicked again, or somewhere else was.
    Cancel,
    /// The window lost the focus.
    FocusLost,
    /// The view switched (list and settings).
    ViewSwitch,
    /// The window was hidden.
    Hide,
    /// The config was reloaded: every sound has a fresh id.
    Reload,
    /// The target's row was removed.
    TargetRemoved,
}

/// A key press that ended a capture with a change to save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Captured {
    pub target: CaptureTarget,
    /// The new hotkey in the config syntax; `None` clears it.
    pub hotkey: Option<String>,
    /// `None` only while shutting down.
    pub resume: Option<Resume>,
}

/// The capture state machine; see the module docs. Pure.
#[derive(Debug)]
pub struct HotkeyCapture {
    state: CaptureState,
    next_id: u64,
    shutting_down: bool,
}

impl Default for HotkeyCapture {
    fn default() -> HotkeyCapture {
        HotkeyCapture::new()
    }
}

impl HotkeyCapture {
    pub fn new() -> HotkeyCapture {
        HotkeyCapture {
            state: CaptureState::Idle,
            next_id: 1,
            shutting_down: false,
        }
    }

    pub fn state(&self) -> CaptureState {
        self.state
    }

    /// The field being captured, requested or armed.
    pub fn target(&self) -> Option<CaptureTarget> {
        match self.state {
            CaptureState::Idle => None,
            CaptureState::Requested { target, .. } | CaptureState::Armed { target, .. } => {
                Some(target)
            }
        }
    }

    /// Whether the next key press goes to the field.
    pub fn is_armed(&self) -> bool {
        matches!(self.state, CaptureState::Armed { .. })
    }

    /// A click on `target`'s field. With no capture, it requests one
    /// (`[Suspend]`). A click on the field being captured cancels it
    /// (`[Resume]`). A click on another field ends the current capture and
    /// requests a new one (`[Resume, Suspend]`). Nothing once shutting down.
    pub fn request(&mut self, target: CaptureTarget) -> Vec<CaptureEffect> {
        if self.shutting_down {
            return Vec::new();
        }
        let mut effects = Vec::new();
        if let Some(current) = self.target() {
            if self.end(CaptureEnd::Cancel).is_some() {
                effects.push(CaptureEffect::Resume);
            }
            if current == target {
                return effects;
            }
        }
        let id = CaptureId(self.next_id);
        self.next_id += 1;
        self.state = CaptureState::Requested { id, target };
        effects.push(CaptureEffect::Suspend(id));
        effects
    }

    /// The suspension's ack came back through the loop. Arms the field if
    /// `id` is the pending request; returns whether it did. An ack for an
    /// ended request, or after the shutdown, is discarded.
    pub fn ack(&mut self, id: CaptureId) -> bool {
        match self.state {
            CaptureState::Requested {
                id: pending,
                target,
            } if pending == id && !self.shutting_down => {
                self.state = CaptureState::Armed { id, target };
                true
            }
            _ => false,
        }
    }

    /// A key press in the armed field (see `keys::capture_text`). A set or
    /// a clear ends the capture and returns the change to save; anything
    /// else, or a press before the ack, changes nothing.
    pub fn key(&mut self, key: KeyCapture) -> Option<Captured> {
        let CaptureState::Armed { target, .. } = self.state else {
            return None;
        };
        let (hotkey, reason) = match key {
            KeyCapture::Set(text) => (Some(text), CaptureEnd::Set),
            KeyCapture::Clear => (None, CaptureEnd::Clear),
            KeyCapture::Ignore => return None,
        };
        Some(Captured {
            target,
            hotkey,
            resume: self.end(reason),
        })
    }

    /// Ends the capture, if there is one. Returns the one [`Resume`] of
    /// that capture, or `None` with no capture or once shutting down.
    pub fn end(&mut self, reason: CaptureEnd) -> Option<Resume> {
        let target = self.target()?;
        tracing::debug!(?target, ?reason, "hotkey capture ended");
        self.state = CaptureState::Idle;
        (!self.shutting_down).then_some(Resume)
    }

    /// `target`'s row was removed: ends a capture aimed at it.
    pub fn target_removed(&mut self, target: CaptureTarget) -> Option<Resume> {
        if self.target() == Some(target) {
            self.end(CaptureEnd::TargetRemoved)
        } else {
            None
        }
    }

    /// The shutdown: cancels a pending or armed capture without a resume
    /// (the hotkeys are being unregistered for good), and from now on
    /// refuses requests and discards acks.
    pub fn shutdown(&mut self) {
        self.shutting_down = true;
        self.state = CaptureState::Idle;
    }
}

/// Spells the config hotkey `spec` for the window. Pure.
///
/// - [`HotkeyStyle::Symbols`]: the modifiers as `⌃⌥⇧⌘` (in that order, the
///   macOS menu order), then the key, e.g. `⇧⌘1`;
/// - [`HotkeyStyle::Text`]: `Ctrl+Alt+Shift+<meta>+Key`, e.g.
///   `Ctrl+Shift+1`, with the Cmd/Super modifier under the platform's name.
///
/// `CmdOrCtrl` is spelled as the platform registers it (Cmd on macOS, Ctrl
/// elsewhere). A spec that does not parse is shown as written (its problem
/// is shown beside it); a blank one gives an empty label.
pub fn hotkey_label(spec: &str, style: HotkeyStyle) -> String {
    let Some(spec) = hotkey_spec(Some(spec)) else {
        return String::new();
    };
    match parse_hotkey(spec) {
        Ok(hotkey) => hotkey_label_of(hotkey, style),
        Err(_) => spec.to_owned(),
    }
}

/// The label of a parsed hotkey; see [`hotkey_label`]. Pure.
pub fn hotkey_label_of(hotkey: HotKey, style: HotkeyStyle) -> String {
    let mods = hotkey.mods;
    let meta = mods.contains(Modifiers::META);
    let held = [
        (mods.contains(Modifiers::CONTROL), "⌃", "Ctrl"),
        (mods.contains(Modifiers::ALT), "⌥", "Alt"),
        (mods.contains(Modifiers::SHIFT), "⇧", "Shift"),
        (meta, "⌘", ""),
    ];
    match style {
        HotkeyStyle::Symbols => {
            let mut label: String = held
                .iter()
                .filter(|(on, _, _)| *on)
                .map(|(_, symbol, _)| *symbol)
                .collect();
            label.push_str(&key_label(hotkey.key, true));
            label
        }
        HotkeyStyle::Text { meta: meta_name } => {
            let mut parts: Vec<String> = held
                .iter()
                .filter(|(on, _, _)| *on)
                .map(|(_, _, name)| if name.is_empty() { meta_name } else { name })
                .map(str::to_owned)
                .collect();
            parts.push(key_label(hotkey.key, false));
            parts.join("+")
        }
    }
}

/// The key part of a label: letters and digits bare, punctuation as its
/// character, a few keys as their macOS symbols in the symbol style, and
/// every other key under its code name.
fn key_label(key: Code, symbols: bool) -> String {
    let fixed = match key {
        Code::Minus => "-",
        Code::Equal => "=",
        Code::BracketLeft => "[",
        Code::BracketRight => "]",
        Code::Backslash => "\\",
        Code::Semicolon => ";",
        Code::Quote => "'",
        Code::Backquote => "`",
        Code::Comma => ",",
        Code::Period => ".",
        Code::Slash => "/",
        Code::Space => "Space",
        Code::ArrowUp if symbols => "↑",
        Code::ArrowDown if symbols => "↓",
        Code::ArrowLeft if symbols => "←",
        Code::ArrowRight if symbols => "→",
        Code::ArrowUp => "Up",
        Code::ArrowDown => "Down",
        Code::ArrowLeft => "Left",
        Code::ArrowRight => "Right",
        Code::Enter if symbols => "↩",
        Code::Tab if symbols => "⇥",
        Code::Backspace if symbols => "⌫",
        Code::Delete if symbols => "⌦",
        Code::Escape if symbols => "⎋",
        Code::Home if symbols => "↖",
        Code::End if symbols => "↘",
        Code::PageUp if symbols => "⇞",
        Code::PageDown if symbols => "⇟",
        Code::Escape => "Esc",
        _ => "",
    };
    if !fixed.is_empty() {
        return fixed.to_owned();
    }
    let name = key.to_string();
    for prefix in ["Key", "Digit"] {
        if let Some(rest) = name.strip_prefix(prefix)
            && rest.len() == 1
        {
            return rest.to_owned();
        }
    }
    if let Some(rest) = name.strip_prefix("Numpad")
        && rest.len() == 1
    {
        return format!("Num{rest}");
    }
    name
}

/// Why a hotkey cannot be saved, shown on its field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyProblem {
    /// The hotkey does not parse (the parser's message).
    Invalid(String),
    /// Another field already has the same hotkey (Stop all when both
    /// would).
    Duplicate(CaptureTarget),
}

/// Checks the hotkey `draft` for `target` against the committed bindings
/// (Stop all and every sound row, as `(field, spec)`), by parsed hotkey id,
/// so different spellings of one hotkey clash. Pure.
///
/// A blank draft (no hotkey) has no problem. A draft that does not parse is
/// [`HotkeyProblem::Invalid`]. A clash names the other field, Stop all
/// first. `target`'s own committed binding and committed specs that do not
/// parse are skipped.
pub fn draft_problem<'a>(
    target: CaptureTarget,
    draft: &str,
    committed: impl IntoIterator<Item = (CaptureTarget, &'a str)>,
) -> Option<HotkeyProblem> {
    let draft = hotkey_spec(Some(draft))?;
    let id = match parse_hotkey(draft) {
        Ok(hotkey) => hotkey.id(),
        Err(err) => return Some(HotkeyProblem::Invalid(err)),
    };
    let mut clash = None;
    for (other, spec) in committed {
        if other == target {
            continue;
        }
        let Some(spec) = hotkey_spec(Some(spec)) else {
            continue;
        };
        if parse_hotkey(spec).is_ok_and(|hotkey| hotkey.id() == id) {
            if other == CaptureTarget::StopAll {
                return Some(HotkeyProblem::Duplicate(other));
            }
            clash.get_or_insert(other);
        }
    }
    clash.map(HotkeyProblem::Duplicate)
}

/// The problem of the committed Stop all hotkey on its own field: `None`
/// for none or a valid one, [`HotkeyProblem::Invalid`] for one that does
/// not parse (the tray then has no Stop all hotkey). Pure.
pub fn stop_all_problem(spec: Option<&str>) -> Option<HotkeyProblem> {
    let spec = hotkey_spec(spec)?;
    parse_hotkey(spec).err().map(HotkeyProblem::Invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYMBOLS: HotkeyStyle = HotkeyStyle::Symbols;
    const LINUX: HotkeyStyle = HotkeyStyle::Text { meta: "Super" };
    const WINDOWS: HotkeyStyle = HotkeyStyle::Text { meta: "Win" };

    fn sound(n: u64) -> CaptureTarget {
        CaptureTarget::Sound(SoundId(n))
    }

    /// A capture on `target`, requested and acknowledged.
    fn armed(target: CaptureTarget) -> HotkeyCapture {
        let mut capture = HotkeyCapture::new();
        let [CaptureEffect::Suspend(id)] = capture.request(target)[..] else {
            panic!("a request from idle suspends once");
        };
        assert!(capture.ack(id));
        capture
    }

    fn pending_id(capture: &HotkeyCapture) -> CaptureId {
        match capture.state() {
            CaptureState::Requested { id, .. } => id,
            state => panic!("not requested: {state:?}"),
        }
    }

    // --- The state machine -------------------------------------------------

    #[test]
    fn a_request_suspends_and_arms_only_on_its_ack() {
        let mut capture = HotkeyCapture::new();
        let effects = capture.request(sound(1));
        let id = pending_id(&capture);
        assert_eq!(effects, [CaptureEffect::Suspend(id)]);
        assert!(!capture.is_armed());
        // A key before the ack is not taken.
        assert_eq!(capture.key(KeyCapture::Set("Ctrl+Shift+1".into())), None);
        assert!(!capture.ack(CaptureId(id.0 + 1)), "another id does not arm");
        assert!(!capture.is_armed());
        assert!(capture.ack(id));
        assert_eq!(
            capture.state(),
            CaptureState::Armed {
                id,
                target: sound(1)
            }
        );
        assert!(!capture.ack(id), "a second ack changes nothing");
    }

    #[test]
    fn a_set_key_ends_the_capture_with_its_hotkey_and_one_resume() {
        let mut capture = armed(sound(1));
        assert_eq!(capture.key(KeyCapture::Ignore), None);
        assert!(capture.is_armed(), "an ignored key keeps waiting");
        assert_eq!(
            capture.key(KeyCapture::Set("Ctrl+Shift+1".into())),
            Some(Captured {
                target: sound(1),
                hotkey: Some("Ctrl+Shift+1".into()),
                resume: Some(Resume),
            })
        );
        assert_eq!(capture.state(), CaptureState::Idle);
        assert_eq!(capture.key(KeyCapture::Clear), None);
        assert_eq!(capture.end(CaptureEnd::Cancel), None, "already ended");
    }

    #[test]
    fn escape_clears_with_one_resume() {
        let mut capture = armed(CaptureTarget::StopAll);
        assert_eq!(
            capture.key(KeyCapture::Clear),
            Some(Captured {
                target: CaptureTarget::StopAll,
                hotkey: None,
                resume: Some(Resume),
            })
        );
        assert_eq!(capture.end(CaptureEnd::FocusLost), None);
    }

    #[test]
    fn every_way_out_resumes_exactly_once_whether_pending_or_armed() {
        let reasons = [
            CaptureEnd::Set,
            CaptureEnd::Clear,
            CaptureEnd::Cancel,
            CaptureEnd::FocusLost,
            CaptureEnd::ViewSwitch,
            CaptureEnd::Hide,
            CaptureEnd::Reload,
            CaptureEnd::TargetRemoved,
        ];
        for reason in reasons {
            for arm in [false, true] {
                let mut capture = if arm {
                    armed(sound(1))
                } else {
                    let mut capture = HotkeyCapture::new();
                    let _ = capture.request(sound(1));
                    capture
                };
                assert_eq!(capture.end(reason), Some(Resume), "{reason:?}, {arm}");
                assert_eq!(capture.end(reason), None, "{reason:?}, {arm}: twice");
                assert_eq!(capture.state(), CaptureState::Idle);
            }
        }
        assert_eq!(HotkeyCapture::new().end(CaptureEnd::Hide), None, "idle");
    }

    #[test]
    fn a_late_ack_after_an_end_is_discarded() {
        let mut capture = HotkeyCapture::new();
        let _ = capture.request(sound(1));
        let id = pending_id(&capture);
        assert_eq!(capture.end(CaptureEnd::Hide), Some(Resume));
        assert!(!capture.ack(id));
        assert_eq!(capture.state(), CaptureState::Idle);
    }

    #[test]
    fn clicking_the_field_again_cancels_and_another_field_moves_the_capture() {
        let mut capture = armed(sound(1));
        assert_eq!(capture.request(sound(1)), [CaptureEffect::Resume]);
        assert_eq!(capture.state(), CaptureState::Idle);

        let mut capture = HotkeyCapture::new();
        let _ = capture.request(sound(1));
        let first = pending_id(&capture);
        let effects = capture.request(CaptureTarget::StopAll);
        let second = pending_id(&capture);
        assert_ne!(first, second);
        assert_eq!(
            effects,
            [CaptureEffect::Resume, CaptureEffect::Suspend(second)]
        );
        assert!(!capture.ack(first), "the first request's ack is stale");
        assert!(capture.ack(second));
        assert_eq!(capture.target(), Some(CaptureTarget::StopAll));
    }

    #[test]
    fn removing_the_target_ends_only_its_capture() {
        let mut capture = armed(sound(1));
        assert_eq!(capture.target_removed(sound(2)), None);
        assert!(capture.is_armed());
        assert_eq!(capture.target_removed(sound(1)), Some(Resume));
        assert_eq!(capture.state(), CaptureState::Idle);
    }

    #[test]
    fn shutdown_cancels_without_a_resume_and_discards_a_late_ack() {
        // Pending: the ack arrives after the shutdown.
        let mut capture = HotkeyCapture::new();
        let _ = capture.request(sound(1));
        let id = pending_id(&capture);
        capture.shutdown();
        assert_eq!(capture.state(), CaptureState::Idle);
        assert!(!capture.ack(id));
        assert_eq!(capture.end(CaptureEnd::Hide), None);
        assert!(capture.request(sound(1)).is_empty(), "no new capture");

        // Armed.
        let mut capture = armed(sound(1));
        capture.shutdown();
        assert_eq!(capture.state(), CaptureState::Idle);
        assert_eq!(capture.key(KeyCapture::Set("Ctrl+Shift+1".into())), None);
        assert_eq!(capture.target_removed(sound(1)), None);
    }

    // --- Labels --------------------------------------------------------------

    #[test]
    fn labels_in_the_symbol_style_follow_the_macos_order() {
        assert_eq!(hotkey_label("Cmd+Shift+1", SYMBOLS), "⇧⌘1");
        assert_eq!(hotkey_label("Shift+Cmd+Alt+Ctrl+A", SYMBOLS), "⌃⌥⇧⌘A");
        assert_eq!(hotkey_label("Ctrl+Opt+Up", SYMBOLS), "⌃⌥↑");
        assert_eq!(hotkey_label("Cmd+Enter", SYMBOLS), "⌘↩");
        assert_eq!(hotkey_label("F5", SYMBOLS), "F5");
        assert_eq!(hotkey_label("Cmd+BracketLeft", SYMBOLS), "⌘[");
    }

    #[test]
    fn labels_in_the_text_style_name_the_meta_key_per_platform() {
        assert_eq!(hotkey_label("Ctrl+Shift+1", LINUX), "Ctrl+Shift+1");
        assert_eq!(hotkey_label("Ctrl+Shift+1", WINDOWS), "Ctrl+Shift+1");
        assert_eq!(hotkey_label("Cmd+Shift+KeyA", WINDOWS), "Shift+Win+A");
        assert_eq!(hotkey_label("Super+Alt+Digit2", LINUX), "Alt+Super+2");
        assert_eq!(hotkey_label("  ctrl + equal ", LINUX), "Ctrl+=");
        assert_eq!(hotkey_label("Ctrl+Up", LINUX), "Ctrl+Up");
        assert_eq!(hotkey_label("Shift+F12", WINDOWS), "Shift+F12");
        assert_eq!(hotkey_label("Ctrl+Space", WINDOWS), "Ctrl+Space");
        assert_eq!(hotkey_label("Ctrl+Numpad3", WINDOWS), "Ctrl+Num3");
    }

    #[test]
    fn a_parsed_hotkey_is_labeled_like_its_spec() {
        for spec in [
            "Ctrl+Shift+1",
            "Cmd+Shift+KeyA",
            "Super+Alt+Digit2",
            "Ctrl+Alt+Shift+Super+F5",
            "Ctrl+Numpad3",
        ] {
            let hotkey = parse_hotkey(spec).unwrap();
            for style in [SYMBOLS, LINUX, WINDOWS] {
                assert_eq!(
                    hotkey_label_of(hotkey, style),
                    hotkey_label(spec, style),
                    "{spec} in {style:?}"
                );
            }
        }
        assert_eq!(
            hotkey_label_of(parse_hotkey("Ctrl+Alt+Shift+Super+F5").unwrap(), SYMBOLS),
            "⌃⌥⇧⌘F5"
        );
    }

    #[test]
    fn cmd_or_ctrl_is_labeled_as_the_platform_registers_it() {
        // The parser decides per OS: Cmd on macOS, Ctrl elsewhere.
        let as_cmd = parse_hotkey("CmdOrCtrl+Shift+1")
            .unwrap()
            .mods
            .contains(Modifiers::META);
        let expected = if as_cmd {
            ("Shift+Win+1", "⇧⌘1")
        } else {
            ("Ctrl+Shift+1", "⌃⇧1")
        };
        assert_eq!(hotkey_label("CmdOrCtrl+Shift+1", WINDOWS), expected.0);
        assert_eq!(hotkey_label("CmdOrCtrl+Shift+1", SYMBOLS), expected.1);
    }

    #[test]
    fn an_invalid_spec_is_shown_as_written_and_a_blank_one_is_empty() {
        assert_eq!(hotkey_label("Ctrl+Nope", SYMBOLS), "Ctrl+Nope");
        assert_eq!(hotkey_label(" Ctrl+Nope ", LINUX), "Ctrl+Nope");
        assert_eq!(hotkey_label("", LINUX), "");
        assert_eq!(hotkey_label("   ", SYMBOLS), "");
    }

    // --- Joint validation ------------------------------------------------------

    #[test]
    fn a_draft_clashing_with_stop_all_names_stop_all() {
        let committed = [
            (CaptureTarget::StopAll, "Ctrl+Shift+0"),
            (sound(1), "Ctrl+Shift+1"),
        ];
        assert_eq!(
            draft_problem(sound(2), "ctrl+shift+digit0", committed),
            Some(HotkeyProblem::Duplicate(CaptureTarget::StopAll))
        );
    }

    #[test]
    fn a_draft_clashing_with_another_row_names_that_row_and_stop_all_wins() {
        let committed = [
            (sound(1), "Ctrl+Shift+1"),
            (sound(3), "Ctrl+Shift+1"),
            (CaptureTarget::StopAll, "Ctrl+Shift+1"),
        ];
        assert_eq!(
            draft_problem(sound(2), "Shift+Ctrl+1", committed),
            Some(HotkeyProblem::Duplicate(CaptureTarget::StopAll))
        );
        let rows = [(sound(1), "Ctrl+Shift+1"), (sound(3), "Ctrl+Shift+1")];
        assert_eq!(
            draft_problem(sound(2), "Shift+Ctrl+1", rows),
            Some(HotkeyProblem::Duplicate(sound(1)))
        );
        // Stop all's own draft against a row.
        assert_eq!(
            draft_problem(CaptureTarget::StopAll, "Ctrl+Shift+1", rows),
            Some(HotkeyProblem::Duplicate(sound(1)))
        );
    }

    #[test]
    fn a_draft_does_not_clash_with_its_own_binding_or_unparsable_ones() {
        let committed = [
            (CaptureTarget::StopAll, "Ctrl+Nope"),
            (sound(1), "Ctrl+Shift+1"),
            (sound(2), ""),
        ];
        assert_eq!(draft_problem(sound(1), "Ctrl+Shift+1", committed), None);
        assert_eq!(draft_problem(sound(2), "Ctrl+Shift+2", committed), None);
    }

    #[test]
    fn a_blank_draft_is_fine_and_an_invalid_one_is_reported() {
        let committed = [(sound(1), "Ctrl+Shift+1")];
        assert_eq!(draft_problem(sound(2), "", committed), None);
        assert!(matches!(
            draft_problem(sound(2), "Ctrl+Nope", committed),
            Some(HotkeyProblem::Invalid(message)) if message.contains("Ctrl+Nope")
        ));
    }

    #[test]
    fn an_invalid_committed_stop_all_is_a_problem_on_its_own_field() {
        assert_eq!(stop_all_problem(None), None);
        assert_eq!(stop_all_problem(Some("  ")), None);
        assert_eq!(stop_all_problem(Some("CmdOrCtrl+Shift+0")), None);
        assert!(matches!(
            stop_all_problem(Some("Ctrl+Shift+Nope")),
            Some(HotkeyProblem::Invalid(_))
        ));
    }
}
