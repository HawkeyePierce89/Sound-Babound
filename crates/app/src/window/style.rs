//! The main window's style decisions, pure: for each state of a component,
//! which [`Token`]s it is drawn in and which shape it paints. No UI types,
//! so every decision is tested on every OS without a context; the view
//! turns the tokens into colours and paints the shapes.

use crate::tray::IndicatorState;
use crate::window::device_block::LineKind;
use crate::window::tokens::Token;

/// The width of a plain outline, in points.
pub const OUTLINE_WIDTH: f32 = 1.0;

/// The width of a strong outline (the focus outline, an armed hotkey field,
/// a focused name field), in points.
pub const STRONG_OUTLINE_WIDTH: f32 = 1.5;

/// Whether an outline is drawn whole or dashed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dash {
    Solid,
    Dashed,
}

/// An outline: its colour, width and dash.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Outline {
    pub color: Token,
    pub width: f32,
    pub dash: Dash,
}

impl Outline {
    /// A solid outline of the plain width.
    pub const fn plain(color: Token) -> Self {
        Outline {
            color,
            width: OUTLINE_WIDTH,
            dash: Dash::Solid,
        }
    }

    /// A solid outline of the strong width.
    pub const fn strong(color: Token) -> Self {
        Outline {
            color,
            width: STRONG_OUTLINE_WIDTH,
            dash: Dash::Solid,
        }
    }
}

/// The keyboard focus outline every focusable control draws.
pub const FOCUS_OUTLINE: Outline = Outline::strong(Token::Accent);

/// The focus outline of a control in `state`: only an enabled, focused one
/// draws it.
fn focus_of(enabled: bool, focused: bool) -> Option<Outline> {
    (enabled && focused).then_some(FOCUS_OUTLINE)
}

/// The kinds of button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    /// Accent fill: the install button.
    Primary,
    /// Surface fill with an outline: Reload, Dismiss, "Add sound…".
    Secondary,
    /// The header's switch to the settings page, accent-outlined while the
    /// settings page shows.
    SettingsSwitch { active: bool },
    /// A row's Play button; Stop while its row plays.
    Play { playing: bool },
    /// A bare cross: a row's remove button, the message bar's dismiss. No
    /// frame until it is hovered or pressed.
    Bare,
}

/// The interaction state of a control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ControlState {
    pub enabled: bool,
    pub hovered: bool,
    pub pressed: bool,
    pub focused: bool,
}

impl ControlState {
    /// An enabled control that nothing points at or focuses.
    pub const fn idle() -> Self {
        ControlState {
            enabled: true,
            hovered: false,
            pressed: false,
            focused: false,
        }
    }
}

/// The icon a button paints before its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonIcon {
    /// A triangle pointing right: Play.
    Play,
    /// A square: Stop.
    Stop,
    /// A cross: remove, dismiss.
    Cross,
}

/// How a button is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ButtonLook {
    pub fill: Option<Token>,
    pub stroke: Option<Outline>,
    pub text: Token,
    pub icon: Option<ButtonIcon>,
    /// The colour of the icon the button paints (its own, or one the view
    /// passes, such as "Add sound…"'s plus): the accent on an enabled
    /// outlined button (Play, a secondary button), otherwise the text's.
    pub icon_color: Token,
    pub focus: Option<Outline>,
}

impl ButtonLook {
    pub fn of(kind: ButtonKind, state: ControlState) -> Self {
        let lit = state.hovered || state.pressed;
        let icon = match kind {
            ButtonKind::Play { playing: false } => Some(ButtonIcon::Play),
            ButtonKind::Play { playing: true } => Some(ButtonIcon::Stop),
            ButtonKind::Bare => Some(ButtonIcon::Cross),
            ButtonKind::Primary | ButtonKind::Secondary | ButtonKind::SettingsSwitch { .. } => None,
        };
        let focus = focus_of(state.enabled, state.focused);
        if !state.enabled {
            // A bare cross keeps no frame; every other disabled button,
            // an unplayable row's Play included, sits on surface-2 with
            // faint content.
            let fill = match kind {
                ButtonKind::Bare => None,
                _ => Some(Token::Surface2),
            };
            return ButtonLook {
                fill,
                stroke: None,
                text: Token::TextFaint,
                icon,
                icon_color: Token::TextFaint,
                focus,
            };
        }
        let secondary_fill = if lit { Token::Surface2 } else { Token::Surface };
        let accent_fill = if lit {
            Token::AccentHover
        } else {
            Token::Accent
        };
        let (fill, stroke, text) = match kind {
            ButtonKind::Primary | ButtonKind::Play { playing: true } => {
                (Some(accent_fill), None, Token::OnAccent)
            }
            ButtonKind::Secondary
            | ButtonKind::SettingsSwitch { active: false }
            | ButtonKind::Play { playing: false } => (
                Some(secondary_fill),
                Some(Outline::plain(Token::BorderStrong)),
                Token::Text,
            ),
            ButtonKind::SettingsSwitch { active: true } => (
                Some(Token::AccentSoft),
                Some(Outline::plain(Token::Accent)),
                Token::AccentText,
            ),
            ButtonKind::Bare => (lit.then_some(Token::Surface2), None, Token::TextMuted),
        };
        let icon_color = match kind {
            ButtonKind::Secondary
            | ButtonKind::SettingsSwitch { active: false }
            | ButtonKind::Play { playing: false } => Token::Accent,
            _ => text,
        };
        ButtonLook {
            fill,
            stroke,
            text,
            icon,
            icon_color,
            focus,
        }
    }
}

/// How the checkbox is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CheckboxLook {
    pub fill: Token,
    pub stroke: Option<Outline>,
    /// The painted check's colour, while the box is on.
    pub check: Option<Token>,
    pub label: Token,
    pub focus: Option<Outline>,
}

impl CheckboxLook {
    pub fn of(on: bool, enabled: bool, focused: bool) -> Self {
        let focus = focus_of(enabled, focused);
        if !enabled {
            return CheckboxLook {
                fill: Token::Surface2,
                stroke: Some(Outline::plain(Token::Border)),
                check: on.then_some(Token::TextFaint),
                label: Token::TextFaint,
                focus,
            };
        }
        if on {
            CheckboxLook {
                fill: Token::Accent,
                stroke: None,
                check: Some(Token::OnAccent),
                label: Token::Text,
                focus,
            }
        } else {
            CheckboxLook {
                fill: Token::Surface,
                stroke: Some(Outline::plain(Token::BorderStrong)),
                check: None,
                label: Token::Text,
                focus,
            }
        }
    }
}

/// The indicator chip's status dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChipDot {
    /// A filled circle of this colour.
    Solid(Token),
    /// A ring with its left half filled, in the chip's text colour.
    HalfRing,
    /// An empty ring, in the chip's text colour.
    EmptyRing,
}

/// Which way the chip's chevron points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chevron {
    /// The report is open: a click collapses it.
    Up,
    /// The report is closed: a click opens it.
    Down,
}

/// How the indicator chip is drawn. The chevron is painted in the text's
/// colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChipLook {
    pub fill: Token,
    pub text: Token,
    pub dot: ChipDot,
    pub chevron: Chevron,
}

/// The chip's look for the indicator `state`, with the report open or not.
pub fn chip_look(state: IndicatorState, report_open: bool) -> ChipLook {
    let (fill, text, dot) = match state {
        IndicatorState::On => (
            Token::SuccessSoft,
            Token::Success,
            ChipDot::Solid(Token::SuccessDot),
        ),
        IndicatorState::Starting => (Token::WarnSoft, Token::Warn, ChipDot::HalfRing),
        IndicatorState::Off => (Token::Surface2, Token::TextMuted, ChipDot::EmptyRing),
        IndicatorState::Problem => (
            Token::DangerSoft,
            Token::Danger,
            ChipDot::Solid(Token::Danger),
        ),
    };
    ChipLook {
        fill,
        text,
        dot,
        chevron: if report_open {
            Chevron::Up
        } else {
            Chevron::Down
        },
    }
}

/// The chip's tooltip: the `hint` (what a click on the chip does, rendered
/// in the window's language), preceded by the full status text on its own
/// line while the chip shows that text elided.
pub fn chip_tooltip(full_text: &str, hint: &str, elided: bool) -> String {
    if elided {
        format!("{full_text}\n{hint}")
    } else {
        hint.to_owned()
    }
}

/// Where the hotkey capture stands for one hotkey field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldCapture {
    /// No capture aims at this field.
    None,
    /// A capture for this field waits for the hotkeys to be suspended.
    Requested,
    /// A capture for this field takes the next key.
    Armed,
}

/// The font a field's text is drawn in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldFont {
    Proportional,
    Monospace,
}

/// How a hotkey field is drawn: a disabled field shows its label, or the
/// empty text, faint; for an enabled one the first matching state wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyFieldLook {
    /// The capture takes the next key: "Press a key…".
    Armed,
    /// The capture waits for the hotkeys to be suspended: "Waiting…".
    Requested,
    /// A marked draft, or a committed invalid or duplicate binding, in an
    /// enabled field.
    Problem,
    /// A label is shown: a binding (also one the OS refused), or, faint, any
    /// label of a disabled field, a problem's included.
    Binding { faint: bool },
    /// Nothing is bound: "None", faint while the field is disabled.
    Empty { faint: bool },
}

/// The hotkey field's look. A disabled field shows its label faint, or a
/// faint "None" (a disabled field can be neither requested nor armed, so the
/// capture is ignored, and it marks no problem). An enabled one goes in
/// precedence order: an armed capture, a requested one, a problem, a
/// binding, nothing.
pub fn hotkey_field_look(
    capture: FieldCapture,
    has_problem: bool,
    label_empty: bool,
    enabled: bool,
) -> HotkeyFieldLook {
    if !enabled {
        return if label_empty {
            HotkeyFieldLook::Empty { faint: true }
        } else {
            HotkeyFieldLook::Binding { faint: true }
        };
    }
    match capture {
        FieldCapture::Armed => HotkeyFieldLook::Armed,
        FieldCapture::Requested => HotkeyFieldLook::Requested,
        FieldCapture::None if has_problem => HotkeyFieldLook::Problem,
        FieldCapture::None if !label_empty => HotkeyFieldLook::Binding { faint: false },
        FieldCapture::None => HotkeyFieldLook::Empty { faint: false },
    }
}

impl HotkeyFieldLook {
    pub fn fill(self) -> Option<Token> {
        match self {
            HotkeyFieldLook::Armed => Some(Token::AccentSoft),
            HotkeyFieldLook::Requested => Some(Token::Surface),
            HotkeyFieldLook::Problem => Some(Token::DangerSoft),
            HotkeyFieldLook::Binding { .. } => Some(Token::Surface2),
            HotkeyFieldLook::Empty { .. } => None,
        }
    }

    pub fn stroke(self) -> Option<Outline> {
        match self {
            HotkeyFieldLook::Armed => Some(Outline::strong(Token::Accent)),
            HotkeyFieldLook::Requested => Some(Outline::plain(Token::Accent)),
            HotkeyFieldLook::Problem => Some(Outline::plain(Token::Danger)),
            HotkeyFieldLook::Binding { .. } => None,
            HotkeyFieldLook::Empty { .. } => Some(Outline {
                color: Token::BorderStrong,
                width: OUTLINE_WIDTH,
                dash: Dash::Dashed,
            }),
        }
    }

    pub fn text(self) -> Token {
        match self {
            HotkeyFieldLook::Armed => Token::AccentText,
            HotkeyFieldLook::Requested => Token::TextMuted,
            HotkeyFieldLook::Problem => Token::Danger,
            HotkeyFieldLook::Binding { faint: false } => Token::Text,
            HotkeyFieldLook::Binding { faint: true } => Token::TextFaint,
            HotkeyFieldLook::Empty { faint: false } => Token::TextMuted,
            HotkeyFieldLook::Empty { faint: true } => Token::TextFaint,
        }
    }

    /// A hotkey label is monospace; the field's own words are not.
    pub fn font(self) -> FieldFont {
        match self {
            HotkeyFieldLook::Problem | HotkeyFieldLook::Binding { .. } => FieldFont::Monospace,
            HotkeyFieldLook::Armed | HotkeyFieldLook::Requested | HotkeyFieldLook::Empty { .. } => {
                FieldFont::Proportional
            }
        }
    }

    /// The dot before "Press a key…".
    pub fn dot(self) -> Option<Token> {
        match self {
            HotkeyFieldLook::Armed => Some(Token::Accent),
            _ => None,
        }
    }
}

/// How a row's name is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NameLook {
    /// A plain label: a canonical row, or any row while the config is
    /// broken.
    Label,
    /// A bordered field.
    Field { fill: Token, stroke: Outline },
}

/// The name's look: a field for an editable row, danger for a blank name
/// (which wins over the focus outline, kept strong while focused), an
/// accent outline while focused.
pub fn name_field_look(editable: bool, blank: bool, focused: bool) -> NameLook {
    if !editable {
        return NameLook::Label;
    }
    let (fill, stroke) = match (blank, focused) {
        (true, true) => (Token::DangerSoft, Outline::strong(Token::Danger)),
        (true, false) => (Token::DangerSoft, Outline::plain(Token::Danger)),
        (false, true) => (Token::Surface, Outline::strong(Token::Accent)),
        (false, false) => (Token::Surface, Outline::plain(Token::Border)),
    };
    NameLook::Field { fill, stroke }
}

/// A row's background: accent-soft while its sound plays.
pub fn row_background(playing: bool) -> Option<Token> {
    playing.then_some(Token::AccentSoft)
}

/// How a volume slider and its row are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliderLook {
    Normal,
    /// A call row while the mic is off: still usable.
    Dimmed,
    /// The config is broken: inert.
    Disabled,
}

impl SliderLook {
    /// Disabled wins over dimmed.
    pub fn of(enabled: bool, dimmed: bool) -> Self {
        if !enabled {
            SliderLook::Disabled
        } else if dimmed {
            SliderLook::Dimmed
        } else {
            SliderLook::Normal
        }
    }

    pub fn track(self) -> Token {
        Token::Track
    }

    /// The fill from the left end up to the handle.
    pub fn fill(self) -> Token {
        match self {
            SliderLook::Normal => Token::Accent,
            SliderLook::Dimmed => Token::BorderStrong,
            SliderLook::Disabled => Token::Track,
        }
    }

    pub fn handle_fill(self) -> Token {
        Token::Surface
    }

    pub fn handle_ring(self) -> Token {
        self.fill()
    }

    pub fn label(self) -> Token {
        match self {
            SliderLook::Normal => Token::Text,
            SliderLook::Dimmed => Token::TextMuted,
            SliderLook::Disabled => Token::TextFaint,
        }
    }

    pub fn readout(self) -> Token {
        self.label()
    }
}

/// A line under a row (or under the Stop all field).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnderRow {
    /// A problem of the row.
    Problem,
    /// The "saved but unavailable" note of a refused hotkey.
    Refused,
}

/// The dot before a line under a row.
pub fn problem_dot(line: UnderRow) -> Token {
    match line {
        UnderRow::Problem => Token::Danger,
        UnderRow::Refused => Token::Warn,
    }
}

/// The tone of a notice card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardTone {
    Danger,
    Warn,
    Accent,
    Success,
}

impl CardTone {
    /// The colour of the bar down the card's left edge.
    pub fn bar(self) -> Token {
        match self {
            CardTone::Danger => Token::Danger,
            CardTone::Warn => Token::Warn,
            CardTone::Accent => Token::Accent,
            CardTone::Success => Token::Success,
        }
    }
}

/// The marker before a status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineMarker {
    /// A painted spinner arc of this colour.
    Spinner(Token),
    /// A small dot of this colour.
    Dot(Token),
}

/// How a status line of the missing-device block is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusLineLook {
    pub marker: LineMarker,
    pub text: Token,
}

/// The look of a status line of `kind`.
pub fn status_line_look(kind: LineKind) -> StatusLineLook {
    let (marker, text) = match kind {
        LineKind::Progress => (LineMarker::Spinner(Token::Accent), Token::Text),
        LineKind::Info => (LineMarker::Dot(Token::TextMuted), Token::TextMuted),
        LineKind::Warning => (LineMarker::Dot(Token::Warn), Token::Warn),
        LineKind::Problem => (LineMarker::Dot(Token::Danger), Token::Danger),
    };
    StatusLineLook { marker, text }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::Lang;
    use crate::text::Text;

    const BOOLS: [bool; 2] = [false, true];

    fn states() -> Vec<ControlState> {
        let mut out = Vec::new();
        for enabled in BOOLS {
            for hovered in BOOLS {
                for pressed in BOOLS {
                    for focused in BOOLS {
                        out.push(ControlState {
                            enabled,
                            hovered,
                            pressed,
                            focused,
                        });
                    }
                }
            }
        }
        out
    }

    const KINDS: [ButtonKind; 7] = [
        ButtonKind::Primary,
        ButtonKind::Secondary,
        ButtonKind::SettingsSwitch { active: false },
        ButtonKind::SettingsSwitch { active: true },
        ButtonKind::Play { playing: false },
        ButtonKind::Play { playing: true },
        ButtonKind::Bare,
    ];

    #[test]
    fn the_primary_button_is_accent_and_darkens_on_hover_and_press() {
        let look = ButtonLook::of(ButtonKind::Primary, ControlState::idle());
        assert_eq!(
            look,
            ButtonLook {
                fill: Some(Token::Accent),
                stroke: None,
                text: Token::OnAccent,
                icon: None,
                icon_color: Token::OnAccent,
                focus: None,
            }
        );
        for (hovered, pressed) in [(true, false), (false, true), (true, true)] {
            let state = ControlState {
                hovered,
                pressed,
                ..ControlState::idle()
            };
            let look = ButtonLook::of(ButtonKind::Primary, state);
            assert_eq!(look.fill, Some(Token::AccentHover));
            assert_eq!(look.text, Token::OnAccent);
        }
    }

    #[test]
    fn the_secondary_button_is_outlined_on_surface() {
        let look = ButtonLook::of(ButtonKind::Secondary, ControlState::idle());
        assert_eq!(
            look,
            ButtonLook {
                fill: Some(Token::Surface),
                stroke: Some(Outline::plain(Token::BorderStrong)),
                text: Token::Text,
                icon: None,
                icon_color: Token::Accent,
                focus: None,
            }
        );
        let hovered = ControlState {
            hovered: true,
            ..ControlState::idle()
        };
        assert_eq!(
            ButtonLook::of(ButtonKind::Secondary, hovered).fill,
            Some(Token::Surface2)
        );
        // The inactive settings switch is a secondary button.
        for state in states() {
            assert_eq!(
                ButtonLook::of(ButtonKind::SettingsSwitch { active: false }, state),
                ButtonLook::of(ButtonKind::Secondary, state),
                "{state:?}"
            );
        }
    }

    #[test]
    fn the_bare_cross_has_no_frame_until_hovered_or_pressed() {
        let look = ButtonLook::of(ButtonKind::Bare, ControlState::idle());
        assert_eq!(
            look,
            ButtonLook {
                fill: None,
                stroke: None,
                text: Token::TextMuted,
                icon: Some(ButtonIcon::Cross),
                icon_color: Token::TextMuted,
                focus: None,
            }
        );
        for (hovered, pressed) in [(true, false), (false, true), (true, true)] {
            let state = ControlState {
                hovered,
                pressed,
                ..ControlState::idle()
            };
            let look = ButtonLook::of(ButtonKind::Bare, state);
            assert_eq!(look.fill, Some(Token::Surface2));
            assert_eq!(look.stroke, None);
            assert_eq!(look.icon, Some(ButtonIcon::Cross));
        }
    }

    #[test]
    fn the_active_settings_switch_is_accent_outlined_on_accent_soft() {
        let look = ButtonLook::of(
            ButtonKind::SettingsSwitch { active: true },
            ControlState::idle(),
        );
        assert_eq!(look.fill, Some(Token::AccentSoft));
        assert_eq!(look.stroke, Some(Outline::plain(Token::Accent)));
        assert_eq!(look.text, Token::AccentText);
    }

    #[test]
    fn play_is_outlined_with_a_triangle_and_stop_is_filled_with_a_square() {
        let play = ButtonLook::of(ButtonKind::Play { playing: false }, ControlState::idle());
        assert_eq!(play.icon, Some(ButtonIcon::Play));
        assert_eq!(play.fill, Some(Token::Surface));
        assert_eq!(play.stroke, Some(Outline::plain(Token::BorderStrong)));
        assert_eq!(play.text, Token::Text);
        assert_eq!(play.icon_color, Token::Accent);
        let stop = ButtonLook::of(ButtonKind::Play { playing: true }, ControlState::idle());
        assert_eq!(stop.icon, Some(ButtonIcon::Stop));
        assert_eq!(stop.fill, Some(Token::Accent));
        assert_eq!(stop.stroke, None);
        assert_eq!(stop.text, Token::OnAccent);
        assert_eq!(stop.icon_color, Token::OnAccent);
    }

    #[test]
    fn a_disabled_button_is_faint_and_draws_no_focus() {
        for kind in KINDS {
            for state in states().into_iter().filter(|state| !state.enabled) {
                let look = ButtonLook::of(kind, state);
                assert_eq!(look.text, Token::TextFaint, "{kind:?} {state:?}");
                assert_eq!(look.icon_color, Token::TextFaint, "{kind:?} {state:?}");
                assert_eq!(look.stroke, None, "{kind:?} {state:?}");
                assert_eq!(look.focus, None, "{kind:?} {state:?}");
                let expected_fill = match kind {
                    ButtonKind::Bare => None,
                    _ => Some(Token::Surface2),
                };
                assert_eq!(look.fill, expected_fill, "{kind:?} {state:?}");
            }
        }
        // An unplayable row keeps its triangle.
        let unplayable = ControlState {
            enabled: false,
            ..ControlState::idle()
        };
        assert_eq!(
            ButtonLook::of(ButtonKind::Play { playing: false }, unplayable).icon,
            Some(ButtonIcon::Play)
        );
    }

    #[test]
    fn every_enabled_focused_button_draws_the_accent_focus_outline() {
        for kind in KINDS {
            for state in states() {
                let look = ButtonLook::of(kind, state);
                let expected = (state.enabled && state.focused).then_some(FOCUS_OUTLINE);
                assert_eq!(look.focus, expected, "{kind:?} {state:?}");
                // Hover and press never change the text's colour.
                let base = ButtonLook::of(
                    kind,
                    ControlState {
                        hovered: false,
                        pressed: false,
                        ..state
                    },
                );
                assert_eq!(look.text, base.text, "{kind:?} {state:?}");
                assert_eq!(look.icon, base.icon, "{kind:?} {state:?}");
            }
        }
        assert_eq!(FOCUS_OUTLINE.color, Token::Accent);
        assert_eq!(FOCUS_OUTLINE.dash, Dash::Solid);
    }

    #[test]
    fn the_checkbox_looks() {
        assert_eq!(
            CheckboxLook::of(true, true, false),
            CheckboxLook {
                fill: Token::Accent,
                stroke: None,
                check: Some(Token::OnAccent),
                label: Token::Text,
                focus: None,
            }
        );
        assert_eq!(
            CheckboxLook::of(false, true, false),
            CheckboxLook {
                fill: Token::Surface,
                stroke: Some(Outline::plain(Token::BorderStrong)),
                check: None,
                label: Token::Text,
                focus: None,
            }
        );
        for on in BOOLS {
            for focused in BOOLS {
                let disabled = CheckboxLook::of(on, false, focused);
                assert_eq!(disabled.label, Token::TextFaint);
                assert_eq!(disabled.fill, Token::Surface2);
                assert_eq!(disabled.check, on.then_some(Token::TextFaint));
                assert_eq!(disabled.focus, None);
                let enabled = CheckboxLook::of(on, true, focused);
                assert_eq!(enabled.focus, focused.then_some(FOCUS_OUTLINE));
                assert_eq!(enabled.check.is_some(), on);
            }
        }
    }

    #[test]
    fn the_chip_has_a_look_per_indicator_state() {
        let cases = [
            (
                IndicatorState::On,
                Token::SuccessSoft,
                Token::Success,
                ChipDot::Solid(Token::SuccessDot),
            ),
            (
                IndicatorState::Starting,
                Token::WarnSoft,
                Token::Warn,
                ChipDot::HalfRing,
            ),
            (
                IndicatorState::Off,
                Token::Surface2,
                Token::TextMuted,
                ChipDot::EmptyRing,
            ),
            (
                IndicatorState::Problem,
                Token::DangerSoft,
                Token::Danger,
                ChipDot::Solid(Token::Danger),
            ),
        ];
        for (state, fill, text, dot) in cases {
            for open in BOOLS {
                let chevron = if open { Chevron::Up } else { Chevron::Down };
                assert_eq!(
                    chip_look(state, open),
                    ChipLook {
                        fill,
                        text,
                        dot,
                        chevron,
                    },
                    "{state:?} open {open}"
                );
            }
        }
    }

    #[test]
    fn the_chip_tooltip_leads_with_the_full_text_only_while_elided() {
        let hint = |lang| Text::ChipTooltip.render(lang);
        assert_eq!(
            chip_tooltip("Mic on", &hint(Lang::En), false),
            "Shows the full virtual mic report"
        );
        assert_eq!(
            chip_tooltip("Virtual mic device not found", &hint(Lang::En), true),
            "Virtual mic device not found\nShows the full virtual mic report"
        );
        assert_eq!(
            chip_tooltip("Микрофон вкл.", &hint(Lang::Ru), false),
            "Показывает полный отчёт о виртуальном микрофоне"
        );
        assert_eq!(
            chip_tooltip("Виртуальный микрофон не найден", &hint(Lang::Ru), true),
            "Виртуальный микрофон не найден\nПоказывает полный отчёт о виртуальном микрофоне"
        );
    }

    #[test]
    fn the_hotkey_field_follows_the_first_matching_state() {
        let captures = [
            FieldCapture::None,
            FieldCapture::Requested,
            FieldCapture::Armed,
        ];
        for capture in captures {
            for has_problem in BOOLS {
                for label_empty in BOOLS {
                    for enabled in BOOLS {
                        let expected = if !enabled {
                            // A disabled field ignores the capture and marks
                            // no problem: its label, or "None", faint.
                            if label_empty {
                                HotkeyFieldLook::Empty { faint: true }
                            } else {
                                HotkeyFieldLook::Binding { faint: true }
                            }
                        } else if capture == FieldCapture::Armed {
                            // Armed and requested beat everything else.
                            HotkeyFieldLook::Armed
                        } else if capture == FieldCapture::Requested {
                            HotkeyFieldLook::Requested
                        } else if has_problem {
                            HotkeyFieldLook::Problem
                        } else if !label_empty {
                            HotkeyFieldLook::Binding { faint: false }
                        } else {
                            HotkeyFieldLook::Empty { faint: false }
                        };
                        assert_eq!(
                            hotkey_field_look(capture, has_problem, label_empty, enabled),
                            expected,
                            "capture {capture:?} problem {has_problem} empty {label_empty} \
                             enabled {enabled}"
                        );
                    }
                }
            }
        }
        // A refused binding has no problem: it looks like a binding.
        assert_eq!(
            hotkey_field_look(FieldCapture::None, false, false, true),
            HotkeyFieldLook::Binding { faint: false }
        );
        // A disabled problem has neither the danger outline nor its tint.
        let disabled_problem = hotkey_field_look(FieldCapture::None, true, false, false);
        assert_eq!(disabled_problem, HotkeyFieldLook::Binding { faint: true });
        assert_eq!(disabled_problem.stroke(), None);
        assert_ne!(disabled_problem.fill(), Some(Token::DangerSoft));
    }

    #[test]
    fn each_hotkey_field_look_has_its_tokens_font_and_dot() {
        let armed = HotkeyFieldLook::Armed;
        assert_eq!(armed.fill(), Some(Token::AccentSoft));
        assert_eq!(armed.stroke(), Some(Outline::strong(Token::Accent)));
        assert_eq!(armed.text(), Token::AccentText);
        assert_eq!(armed.font(), FieldFont::Proportional);
        assert_eq!(armed.dot(), Some(Token::Accent));

        let requested = HotkeyFieldLook::Requested;
        assert_eq!(requested.fill(), Some(Token::Surface));
        assert_eq!(requested.stroke(), Some(Outline::plain(Token::Accent)));
        assert_eq!(requested.text(), Token::TextMuted);
        assert_eq!(requested.font(), FieldFont::Proportional);
        assert_eq!(requested.dot(), None);

        let problem = HotkeyFieldLook::Problem;
        assert_eq!(problem.fill(), Some(Token::DangerSoft));
        assert_eq!(problem.stroke(), Some(Outline::plain(Token::Danger)));
        assert_eq!(problem.text(), Token::Danger);
        assert_eq!(problem.font(), FieldFont::Monospace);
        assert_eq!(problem.dot(), None);

        for faint in BOOLS {
            let binding = HotkeyFieldLook::Binding { faint };
            assert_eq!(binding.fill(), Some(Token::Surface2));
            assert_eq!(binding.stroke(), None);
            assert_eq!(
                binding.text(),
                if faint { Token::TextFaint } else { Token::Text }
            );
            assert_eq!(binding.font(), FieldFont::Monospace);
            assert_eq!(binding.dot(), None);
        }

        for faint in BOOLS {
            let empty = HotkeyFieldLook::Empty { faint };
            assert_eq!(empty.fill(), None);
            assert_eq!(
                empty.stroke(),
                Some(Outline {
                    color: Token::BorderStrong,
                    width: OUTLINE_WIDTH,
                    dash: Dash::Dashed,
                })
            );
            assert_eq!(
                empty.text(),
                if faint {
                    Token::TextFaint
                } else {
                    Token::TextMuted
                }
            );
            assert_eq!(empty.font(), FieldFont::Proportional);
            assert_eq!(empty.dot(), None);
        }
    }

    #[test]
    fn the_name_field_looks_and_danger_wins_over_focus() {
        for blank in BOOLS {
            for focused in BOOLS {
                assert_eq!(name_field_look(false, blank, focused), NameLook::Label);
            }
        }
        assert_eq!(
            name_field_look(true, false, false),
            NameLook::Field {
                fill: Token::Surface,
                stroke: Outline::plain(Token::Border),
            }
        );
        assert_eq!(
            name_field_look(true, false, true),
            NameLook::Field {
                fill: Token::Surface,
                stroke: Outline::strong(Token::Accent),
            }
        );
        assert_eq!(
            name_field_look(true, true, false),
            NameLook::Field {
                fill: Token::DangerSoft,
                stroke: Outline::plain(Token::Danger),
            }
        );
        assert_eq!(
            name_field_look(true, true, true),
            NameLook::Field {
                fill: Token::DangerSoft,
                stroke: Outline::strong(Token::Danger),
            }
        );
    }

    #[test]
    fn a_playing_row_gets_the_accent_soft_background() {
        assert_eq!(row_background(true), Some(Token::AccentSoft));
        assert_eq!(row_background(false), None);
    }

    #[test]
    fn the_slider_looks_and_disabled_wins_over_dimmed() {
        assert_eq!(SliderLook::of(true, false), SliderLook::Normal);
        assert_eq!(SliderLook::of(true, true), SliderLook::Dimmed);
        assert_eq!(SliderLook::of(false, false), SliderLook::Disabled);
        assert_eq!(SliderLook::of(false, true), SliderLook::Disabled);

        let cases = [
            (SliderLook::Normal, Token::Accent, Token::Text),
            (SliderLook::Dimmed, Token::BorderStrong, Token::TextMuted),
            (SliderLook::Disabled, Token::Track, Token::TextFaint),
        ];
        for (look, fill, text) in cases {
            assert_eq!(look.track(), Token::Track, "{look:?}");
            assert_eq!(look.fill(), fill, "{look:?}");
            assert_eq!(look.handle_ring(), fill, "{look:?}");
            assert_eq!(look.handle_fill(), Token::Surface, "{look:?}");
            assert_eq!(look.label(), text, "{look:?}");
            assert_eq!(look.readout(), text, "{look:?}");
        }
    }

    #[test]
    fn lines_under_a_row_have_their_dots() {
        assert_eq!(problem_dot(UnderRow::Problem), Token::Danger);
        assert_eq!(problem_dot(UnderRow::Refused), Token::Warn);
    }

    #[test]
    fn each_card_tone_has_its_bar() {
        assert_eq!(CardTone::Danger.bar(), Token::Danger);
        assert_eq!(CardTone::Warn.bar(), Token::Warn);
        assert_eq!(CardTone::Accent.bar(), Token::Accent);
        assert_eq!(CardTone::Success.bar(), Token::Success);
    }

    #[test]
    fn each_status_line_kind_has_its_marker_and_colour() {
        assert_eq!(
            status_line_look(LineKind::Progress),
            StatusLineLook {
                marker: LineMarker::Spinner(Token::Accent),
                text: Token::Text,
            }
        );
        assert_eq!(
            status_line_look(LineKind::Info),
            StatusLineLook {
                marker: LineMarker::Dot(Token::TextMuted),
                text: Token::TextMuted,
            }
        );
        assert_eq!(
            status_line_look(LineKind::Warning),
            StatusLineLook {
                marker: LineMarker::Dot(Token::Warn),
                text: Token::Warn,
            }
        );
        assert_eq!(
            status_line_look(LineKind::Problem),
            StatusLineLook {
                marker: LineMarker::Dot(Token::Danger),
                text: Token::Danger,
            }
        );
    }
}
