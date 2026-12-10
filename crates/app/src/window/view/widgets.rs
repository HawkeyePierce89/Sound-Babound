//! The view's painted widgets and icons.
//!
//! Every icon is painted from lines, circles, triangles and rounded
//! rectangles, never a glyph, so no shipped font needs to cover it. Every
//! interactive widget allocates its rect through `allocate_response` with
//! `Sense::click()`, so it takes the keyboard focus, Space and Enter click
//! it, and accesskit sees it with its label; it paints itself from the pure
//! look of its state in [`crate::window::style`], with the accent focus
//! outline while it has the focus. Disabled widgets are added with
//! `ui.add_enabled(false, …)`, which keeps them from taking a click; their
//! look already says they are disabled, so they paint at full opacity
//! rather than egui's faded one.
//!
//! The volume slider keeps egui's `Slider` as its interaction (dragging,
//! the keyboard, accesskit), drawn with transparent visuals; the track, its
//! fill and the round handle are painted over it from the [`SliderLook`],
//! the handle at [`slider_handle_x`].

use std::f32::consts::TAU;
use std::sync::Arc;
use std::time::Duration;

use egui::epaint::{CircleShape, PathShape};
use egui::style::HandleShape;
use egui::text::TextWrapping;
use egui::text::{LayoutJob, TextFormat};
use egui::{
    Color32, CornerRadius, CursorIcon, FontId, Frame, Galley, InnerResponse, Margin, Painter, Pos2,
    Rect, Response, Role, Sense, Shape, Slider, SliderClamping, Stroke, StrokeKind, TextStyle, Ui,
    Vec2, Widget, WidgetInfo,
};

use super::theme::{self, color};
use crate::window::layout::{
    CONTROL_HEIGHT, ELLIPSIS, HAIRLINE, MESSAGE_BAR_LINES, elide_end, slider_handle_x,
};
use crate::window::style::{
    ButtonIcon, ButtonKind, ButtonLook, CardTone, CheckboxLook, Chevron, ChipDot, ChipLook,
    ControlState, Dash, FOCUS_OUTLINE, FieldFont, HotkeyFieldLook, LineMarker, Outline,
    STRONG_OUTLINE_WIDTH, SliderLook, StatusLineLook,
};
use crate::window::tokens::{self, Theme, Token};

/// The width of an icon's strokes, in points.
const ICON_STROKE: f32 = 1.5;

/// The side of a button's or a field's icon, in points.
const ICON_SIZE: f32 = 10.0;

/// The diameter of the chip's status dot, in points.
pub const DOT_SIZE: f32 = 9.0;

/// The diameter of the armed hotkey field's dot, in points.
const FIELD_DOT_SIZE: f32 = 6.0;

/// The side of the checkbox's box, in points.
const BOX_SIZE: f32 = 16.0;

/// How far a checkbox's label sits from the box's left edge, for a line
/// aligned under the label.
pub const CHECKBOX_LABEL_INDENT: f32 = BOX_SIZE + ICON_GAP;

/// The side of the spinner and of a standalone icon, in points.
const MARK_SIZE: f32 = 14.0;

/// The horizontal padding inside a button, a field and the chip.
const PADDING: f32 = 8.0;

/// The gap between an icon and its text.
const ICON_GAP: f32 = 6.0;

/// The chip's fixed parts: the padding on each side, the dot, the two
/// gaps and the chevron (47 pt; [`Widths::chip_room`] counts them).
///
/// [`Widths::chip_room`]: crate::window::layout::Widths::chip_room
pub const CHIP_FIXED: f32 = 2.0 * PADDING + DOT_SIZE + 2.0 * ICON_GAP + ICON_SIZE;

/// How far the focus outline sits outside a control's rect.
const FOCUS_GAP: f32 = 2.0;

/// The height of the slider's painted track.
const TRACK_HEIGHT: f32 = 4.0;

/// The radius of the slider's painted handle.
const HANDLE_RADIUS: f32 = 7.0;

/// The padding above and below a line under a row, in points.
const LINE_PADDING: f32 = 2.0;

/// The gap between a caption and its suffix, in points.
const CAPTION_SUFFIX_GAP: f32 = 10.0;

/// The side of a status line's mark (its spinner), in points.
const STATUS_MARK_SIZE: f32 = 12.0;

/// A notice card's padding, in points.
pub const CARD_PADDING: f32 = 12.0;

/// The width of the tone bar down a notice card's left edge, in points.
pub const CARD_BAR_WIDTH: f32 = 3.0;

/// A dashed outline's dash and gap, in points.
const DASH: (f32, f32) = (3.0, 2.0);

/// One turn of the spinner, in seconds.
const SPINNER_PERIOD: f64 = 1.0;

/// The part of a circle the spinner's arc covers.
const SPINNER_SWEEP: f32 = 0.75 * TAU;

/// The delay before a visible spinner's next frame (about 30 frames a
/// second): a spinner asks for its next frame after this, never at once,
/// so a shown spinner does not keep the loop drawing as fast as it can.
pub const SPINNER_FRAME: Duration = Duration::from_millis(33);

/// The painted icons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    /// A triangle pointing right.
    Play,
    /// A square.
    Stop,
    Cross,
    Plus,
    Check,
    ChevronUp,
    ChevronDown,
    /// A filled circle.
    Dot,
    /// A ring with its left half filled.
    HalfRing,
    EmptyRing,
    /// A `!` in a ring.
    Alert,
}

impl From<ButtonIcon> for Icon {
    fn from(icon: ButtonIcon) -> Self {
        match icon {
            ButtonIcon::Play => Icon::Play,
            ButtonIcon::Stop => Icon::Stop,
            ButtonIcon::Cross => Icon::Cross,
        }
    }
}

/// The spinner's start angle at `time` (seconds since egui started), in
/// radians within `0..TAU`: one turn per [`SPINNER_PERIOD`]. A negative or
/// non-finite time gives 0. Pure.
pub fn spinner_angle(time: f64) -> f32 {
    if !time.is_finite() || time <= 0.0 {
        return 0.0;
    }
    let turn = (time % SPINNER_PERIOD) / SPINNER_PERIOD;
    (turn * f64::from(TAU)) as f32
}

/// Paints `icon` in `color`, fitted into `rect`.
pub fn paint_icon(painter: &Painter, icon: Icon, rect: Rect, color: Color32) {
    let side = rect.width().min(rect.height());
    let c = rect.center();
    let r = side / 2.0;
    let stroke = Stroke::new(ICON_STROKE, color);
    let at = |x: f32, y: f32| Pos2::new(c.x + x * r, c.y + y * r);
    match icon {
        Icon::Play => {
            let points = vec![at(-0.6, -0.8), at(0.8, 0.0), at(-0.6, 0.8)];
            painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
        }
        Icon::Stop => {
            let square = Rect::from_center_size(c, Vec2::splat(side * 0.7));
            painter.rect_filled(square, CornerRadius::same(1), color);
        }
        Icon::Cross => {
            painter.line_segment([at(-0.6, -0.6), at(0.6, 0.6)], stroke);
            painter.line_segment([at(0.6, -0.6), at(-0.6, 0.6)], stroke);
        }
        Icon::Plus => {
            painter.line_segment([at(-0.8, 0.0), at(0.8, 0.0)], stroke);
            painter.line_segment([at(0.0, -0.8), at(0.0, 0.8)], stroke);
        }
        Icon::Check => {
            let points = vec![at(-0.65, 0.0), at(-0.2, 0.5), at(0.7, -0.5)];
            painter.add(PathShape::line(points, stroke));
        }
        Icon::ChevronUp => {
            let points = vec![at(-0.6, 0.3), at(0.0, -0.3), at(0.6, 0.3)];
            painter.add(PathShape::line(points, stroke));
        }
        Icon::ChevronDown => {
            let points = vec![at(-0.6, -0.3), at(0.0, 0.3), at(0.6, -0.3)];
            painter.add(PathShape::line(points, stroke));
        }
        Icon::Dot => {
            painter.add(CircleShape::filled(c, r, color));
        }
        Icon::EmptyRing => {
            painter.add(CircleShape::stroke(c, r - ICON_STROKE / 2.0, stroke));
        }
        Icon::HalfRing => {
            let ring = r - ICON_STROKE / 2.0;
            // The left half, from the top round to the bottom.
            let steps = 12;
            let points = (0..=steps)
                .map(|step| {
                    let angle = TAU / 4.0 + step as f32 / steps as f32 * TAU / 2.0;
                    Pos2::new(c.x + ring * angle.cos(), c.y - ring * angle.sin())
                })
                .collect();
            painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
            painter.add(CircleShape::stroke(c, ring, stroke));
        }
        Icon::Alert => {
            painter.add(CircleShape::stroke(c, r - ICON_STROKE / 2.0, stroke));
            painter.line_segment([at(0.0, -0.5), at(0.0, 0.15)], stroke);
            painter.add(CircleShape::filled(at(0.0, 0.48), ICON_STROKE * 0.6, color));
        }
    }
}

/// Paints the spinner's arc in `color`, fitted into `rect`, starting at
/// `angle`.
pub fn paint_spinner(painter: &Painter, rect: Rect, angle: f32, color: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) / 2.0 - ICON_STROKE / 2.0;
    let steps = 24;
    let points = (0..=steps)
        .map(|step| {
            let a = angle + step as f32 / steps as f32 * SPINNER_SWEEP;
            Pos2::new(c.x + r * a.cos(), c.y + r * a.sin())
        })
        .collect();
    painter.add(PathShape::line(points, Stroke::new(ICON_STROKE, color)));
}

/// `ui`'s painter at the opacity of an enabled `ui`: a disabled widget's
/// look already says so, and egui's fade would wash it out further.
fn painter_of(ui: &Ui) -> Painter {
    let mut painter = ui.painter().clone();
    let alpha = ui.visuals().disabled_alpha();
    if !ui.is_enabled() && alpha > 0.0 {
        painter.set_opacity((painter.opacity() / alpha).min(1.0));
    }
    painter
}

/// The theme `ui` shows now.
fn theme_of(ui: &Ui) -> Theme {
    theme::active_theme(ui.ctx())
}

/// The interaction state of `response` in `ui`.
fn state_of(ui: &Ui, response: &Response) -> ControlState {
    ControlState {
        enabled: ui.is_enabled(),
        hovered: response.hovered(),
        pressed: response.is_pointer_button_down_on(),
        focused: response.has_focus(),
    }
}

/// The stroke of a solid `outline`.
fn stroke_of(theme: Theme, outline: Outline) -> Stroke {
    Stroke::new(outline.width, color(theme, outline.color))
}

/// Paints a control's frame: its fill and outline (solid or dashed).
fn paint_frame(
    painter: &Painter,
    theme: Theme,
    rect: Rect,
    radius: u8,
    fill: Option<Token>,
    outline: Option<Outline>,
) {
    if let Some(fill) = fill {
        painter.rect_filled(rect, CornerRadius::same(radius), color(theme, fill));
    }
    let Some(outline) = outline else {
        return;
    };
    let stroke = stroke_of(theme, outline);
    match outline.dash {
        Dash::Solid => {
            painter.rect_stroke(rect, CornerRadius::same(radius), stroke, StrokeKind::Inside);
        }
        Dash::Dashed => {
            let inner = rect.shrink(outline.width / 2.0);
            let corners = [
                inner.left_top(),
                inner.right_top(),
                inner.right_bottom(),
                inner.left_bottom(),
                inner.left_top(),
            ];
            painter.extend(Shape::dashed_line(&corners, stroke, DASH.0, DASH.1));
        }
    }
}

/// Paints the focus outline around `rect`, when the look has one.
fn paint_focus(painter: &Painter, theme: Theme, rect: Rect, radius: u8, focus: Option<Outline>) {
    if let Some(focus) = focus {
        let radius = radius.saturating_add(FOCUS_GAP as u8);
        painter.rect_stroke(
            rect.expand(FOCUS_GAP),
            CornerRadius::same(radius),
            stroke_of(theme, focus),
            StrokeKind::Outside,
        );
    }
}

/// `text` laid out in `font`, in the placeholder colour the painter
/// replaces.
fn galley(ui: &Ui, text: &str, font: FontId) -> Arc<Galley> {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER)
}

/// Measures text in `font`, for the elision helpers.
pub(super) fn measure(ui: &Ui, font: &FontId) -> impl Fn(&str) -> f32 {
    let painter = ui.painter().clone();
    let font = font.clone();
    move |text: &str| galley_width(&painter, text, &font)
}

fn galley_width(painter: &Painter, text: &str, font: &FontId) -> f32 {
    painter
        .layout_no_wrap(text.to_owned(), font.clone(), Color32::PLACEHOLDER)
        .size()
        .x
}

/// A painted button: [`button`], [`play_button`] or [`cross_button`].
pub struct PaintedButton<'a> {
    kind: ButtonKind,
    icon: Option<Icon>,
    text: &'a str,
    min_width: f32,
    /// A width the button takes whatever its content, which it centres.
    exact_width: Option<f32>,
}

/// A button of `kind`, with `icon` before `text` (the look's own icon,
/// Play's triangle or Stop's square, when it has one).
pub fn button(kind: ButtonKind, icon: Option<Icon>, text: &str) -> PaintedButton<'_> {
    PaintedButton {
        kind,
        icon,
        text,
        min_width: 0.0,
        exact_width: None,
    }
}

/// A row's Play button: Play with a triangle, or Stop with a square while
/// its row plays; `text` is the button's word for that state.
pub fn play_button(playing: bool, text: &str) -> PaintedButton<'_> {
    button(ButtonKind::Play { playing }, None, text)
}

/// A bare cross: a row's remove button, the message bar's dismiss.
/// `label` is what accesskit reads; nothing but the cross is drawn.
pub fn cross_button(label: &str) -> PaintedButton<'_> {
    button(ButtonKind::Bare, None, label)
}

impl PaintedButton<'_> {
    /// At least `width` points wide.
    pub fn min_width(mut self, width: f32) -> Self {
        self.min_width = width;
        self
    }

    /// Exactly `width` points wide, its content centred (a row's Play,
    /// whose column is narrower than its padded content).
    pub fn exact_width(mut self, width: f32) -> Self {
        self.exact_width = Some(width);
        self
    }

    /// The icon the button draws: its own, or its look's.
    fn shown_icon(&self) -> Option<Icon> {
        let idle = ButtonLook::of(self.kind, ControlState::idle());
        self.icon.or(idle.icon.map(Icon::from))
    }

    /// The width of the icon and the gap after it, when the button draws
    /// one, with or without text.
    fn icon_width(&self) -> f32 {
        let text = self.kind != ButtonKind::Bare;
        match (self.shown_icon(), text) {
            (Some(_), true) => ICON_SIZE + ICON_GAP,
            (Some(_), false) => ICON_SIZE,
            (None, _) => 0.0,
        }
    }

    /// The width the button takes in `ui`, before it is added: what a
    /// layout reserves for it.
    pub fn width(&self, ui: &Ui) -> f32 {
        if let Some(width) = self.exact_width {
            return width;
        }
        if self.kind == ButtonKind::Bare {
            return self.icon_width().max(self.min_width);
        }
        let font = TextStyle::Button.resolve(ui.style());
        let text_width = galley_width(ui.painter(), self.text, &font);
        (2.0 * PADDING + self.icon_width() + text_width).max(self.min_width)
    }
}

impl Widget for PaintedButton<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let theme = theme_of(ui);
        let bare = self.kind == ButtonKind::Bare;
        let font = TextStyle::Button.resolve(ui.style());
        let text = (!bare).then(|| galley(ui, self.text, font));
        let icon = self.shown_icon();
        let icon_width = self.icon_width();
        let text_width = text.as_ref().map_or(0.0, |galley| galley.size().x);
        let width = self.width(ui);
        let response = ui.allocate_response(Vec2::new(width, CONTROL_HEIGHT), Sense::click());
        let enabled = ui.is_enabled();
        response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, self.text));
        let look = ButtonLook::of(self.kind, state_of(ui, &response));
        let rect = response.rect;
        // The icon and the text, centred together.
        let left = rect.center().x - (icon_width + text_width) / 2.0;
        let icon_at = icon.map(|_| {
            Rect::from_min_size(
                Pos2::new(left, rect.center().y - ICON_SIZE / 2.0),
                Vec2::splat(ICON_SIZE),
            )
        });
        let text_at = text.as_ref().map(|text| {
            Rect::from_min_size(
                Pos2::new(left + icon_width, rect.center().y - text.size().y / 2.0),
                text.size(),
            )
        });
        if ui.is_rect_visible(rect) {
            let painter = painter_of(ui);
            paint_frame(
                &painter,
                theme,
                rect,
                tokens::BUTTON_RADIUS,
                look.fill,
                look.stroke,
            );
            let ink = color(theme, look.text);
            if let (Some(icon), Some(at)) = (icon, icon_at) {
                paint_icon(&painter, icon, at, color(theme, look.icon_color));
            }
            if let (Some(text), Some(at)) = (text, text_at) {
                painter.galley(at.min, text, ink);
            }
            paint_focus(&painter, theme, rect, tokens::BUTTON_RADIUS, look.focus);
        }
        #[cfg(test)]
        record_drawn(
            self.text,
            &response,
            Look::Button(look),
            union(icon_at, text_at),
            false,
        );
        response
    }
}

/// The painted checkbox: a box with a painted check, and its label.
pub struct PaintedCheckbox<'a> {
    on: &'a mut bool,
    label: &'a str,
}

/// A checkbox over `on`, labelled `label`; a click toggles it and marks
/// the response changed.
pub fn checkbox<'a>(on: &'a mut bool, label: &'a str) -> PaintedCheckbox<'a> {
    PaintedCheckbox { on, label }
}

impl Widget for PaintedCheckbox<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let theme = theme_of(ui);
        let font = TextStyle::Body.resolve(ui.style());
        let text = galley(ui, self.label, font);
        let width = BOX_SIZE + ICON_GAP + text.size().x;
        let mut response = ui.allocate_response(Vec2::new(width, CONTROL_HEIGHT), Sense::click());
        if response.clicked() {
            *self.on = !*self.on;
            response.mark_changed();
        }
        let enabled = ui.is_enabled();
        let on = *self.on;
        response.widget_info(|| WidgetInfo::selected(Role::CheckBox, enabled, on, self.label));
        let look = CheckboxLook::of(on, enabled, response.has_focus());
        let rect = response.rect;
        let square = Rect::from_min_size(
            Pos2::new(rect.left(), rect.center().y - BOX_SIZE / 2.0),
            Vec2::splat(BOX_SIZE),
        );
        let label_at = Rect::from_min_size(
            Pos2::new(
                square.right() + ICON_GAP,
                rect.center().y - text.size().y / 2.0,
            ),
            text.size(),
        );
        if ui.is_rect_visible(rect) {
            let painter = painter_of(ui);
            paint_frame(
                &painter,
                theme,
                square,
                tokens::CHECKBOX_RADIUS,
                Some(look.fill),
                look.stroke,
            );
            if let Some(check) = look.check {
                paint_icon(
                    &painter,
                    Icon::Check,
                    square.shrink(3.0),
                    color(theme, check),
                );
            }
            painter.galley(label_at.min, text, color(theme, look.label));
            paint_focus(&painter, theme, square, tokens::CHECKBOX_RADIUS, look.focus);
        }
        #[cfg(test)]
        record_drawn(
            self.label,
            &response,
            Look::Checkbox(look),
            Some(square.union(label_at)),
            false,
        );
        response
    }
}

/// The painted hotkey field: its look's frame, the text (a binding in
/// monospace, elided at the end to the field) and the armed dot.
pub struct HotkeyField<'a> {
    look: HotkeyFieldLook,
    text: &'a str,
    width: f32,
}

/// A hotkey field `width` points wide showing `text` in `look`.
pub fn hotkey_field(look: HotkeyFieldLook, text: &str, width: f32) -> HotkeyField<'_> {
    HotkeyField { look, text, width }
}

impl Widget for HotkeyField<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let theme = theme_of(ui);
        let style = match self.look.font() {
            FieldFont::Monospace => TextStyle::Monospace,
            FieldFont::Proportional => TextStyle::Button,
        };
        let font = style.resolve(ui.style());
        let dot = self.look.dot();
        let dot_width = if dot.is_some() {
            FIELD_DOT_SIZE + ICON_GAP
        } else {
            0.0
        };
        let room = (self.width - 2.0 * PADDING - dot_width).max(0.0);
        let elided = elide_end(self.text, room, measure(ui, &font));
        let text = galley(ui, &elided.text, font);
        let response = ui.allocate_response(Vec2::new(self.width, CONTROL_HEIGHT), Sense::click());
        let enabled = ui.is_enabled();
        response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, self.text));
        let focus = (enabled && response.has_focus()).then_some(FOCUS_OUTLINE);
        let rect = response.rect;
        let dot_at = dot.map(|_| {
            Rect::from_min_size(
                Pos2::new(
                    rect.left() + PADDING,
                    rect.center().y - FIELD_DOT_SIZE / 2.0,
                ),
                Vec2::splat(FIELD_DOT_SIZE),
            )
        });
        let text_at = Rect::from_min_size(
            Pos2::new(
                rect.left() + PADDING + dot_width,
                rect.center().y - text.size().y / 2.0,
            ),
            text.size(),
        );
        if ui.is_rect_visible(rect) {
            let painter = painter_of(ui);
            paint_frame(
                &painter,
                theme,
                rect,
                tokens::FIELD_RADIUS,
                self.look.fill(),
                self.look.stroke(),
            );
            if let (Some(dot), Some(at)) = (dot, dot_at) {
                paint_icon(&painter, Icon::Dot, at, color(theme, dot));
            }
            painter.galley(text_at.min, text, color(theme, self.look.text()));
            paint_focus(&painter, theme, rect, tokens::FIELD_RADIUS, focus);
        }
        #[cfg(test)]
        record_drawn(
            self.text,
            &response,
            Look::Hotkey(self.look),
            union(dot_at, Some(text_at)),
            elided.tooltip.is_some(),
        );
        response
    }
}

/// The indicator chip: its dot, `text` elided at the end so the whole chip
/// fits `max_width`, and the chevron. Returns the response and whether the
/// text was elided.
///
/// The chip never takes more than `max_width` (a negative one counts as 0).
/// When the room the fixed parts (the padding, the dot, the two gaps and
/// the chevron) leave cannot hold even the ellipsis, the text is left out
/// and the chip reports it as elided, so its tooltip carries the full
/// text. The fill, the dot, the text and the chevron are painted clipped
/// to the chip's rect, so fixed parts that do not fit are cut off; the
/// focus outline keeps its gap outside the rect, as on every control.
pub fn chip(ui: &mut Ui, look: ChipLook, text: &str, max_width: f32) -> (Response, bool) {
    let theme = theme_of(ui);
    let font = TextStyle::Button.resolve(ui.style());
    let max_width = max_width.max(0.0);
    let room = (max_width - CHIP_FIXED).max(0.0);
    let elided = elide_end(text, room, measure(ui, &font));
    let mut was_elided = elided.tooltip.is_some();
    let laid_out = galley(ui, &elided.text, font);
    // `elide_end` keeps at least the ellipsis, which may be wider than the
    // room: then no text is shown at all.
    let shown = if laid_out.size().x <= room {
        Some(laid_out)
    } else {
        was_elided = true;
        None
    };
    let text_width = shown.as_ref().map_or(0.0, |galley| galley.size().x);
    let width = (CHIP_FIXED + text_width).min(max_width);
    let response = ui.allocate_response(Vec2::new(width, CONTROL_HEIGHT), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, text));
    let focus = (enabled && response.has_focus()).then_some(FOCUS_OUTLINE);
    let rect = response.rect;
    let dot = Rect::from_min_size(
        Pos2::new(rect.left() + PADDING, rect.center().y - DOT_SIZE / 2.0),
        Vec2::splat(DOT_SIZE),
    );
    let x = dot.right() + ICON_GAP;
    let text_at = shown.as_ref().map(|shown| {
        Rect::from_min_size(
            Pos2::new(x, rect.center().y - shown.size().y / 2.0),
            shown.size(),
        )
    });
    let chevron_at = Rect::from_min_size(
        Pos2::new(x + text_width + ICON_GAP, rect.center().y - ICON_SIZE / 2.0),
        Vec2::splat(ICON_SIZE),
    );
    #[cfg(test)]
    let painted_text = shown
        .as_ref()
        .zip(text_at)
        .map(|(shown, at)| (shown.text().to_owned(), at));
    let visible = ui.is_rect_visible(rect);
    if visible {
        let outer = painter_of(ui);
        let painter = outer.with_clip_rect(rect);
        paint_frame(
            &painter,
            theme,
            rect,
            tokens::CHIP_RADIUS,
            Some(look.fill),
            None,
        );
        let ink = color(theme, look.text);
        let (icon, dot_color) = match look.dot {
            ChipDot::Solid(token) => (Icon::Dot, color(theme, token)),
            ChipDot::HalfRing => (Icon::HalfRing, ink),
            ChipDot::EmptyRing => (Icon::EmptyRing, ink),
        };
        paint_icon(&painter, icon, dot, dot_color);
        if let (Some(shown), Some(at)) = (shown, text_at) {
            painter.galley(at.min, shown, ink);
        }
        let chevron = match look.chevron {
            Chevron::Up => Icon::ChevronUp,
            Chevron::Down => Icon::ChevronDown,
        };
        paint_icon(&painter, chevron, chevron_at, ink);
        paint_focus(&outer, theme, rect, tokens::CHIP_RADIUS, focus);
    }
    #[cfg(test)]
    {
        record_drawn(
            text,
            &response,
            Look::Chip {
                look,
                elided: was_elided,
            },
            // The dot, the text and the chevron, before the clip.
            Some(Rect::from_min_size(
                Pos2::new(rect.left() + PADDING, rect.center().y - ICON_SIZE / 2.0),
                Vec2::new(CHIP_FIXED - 2.0 * PADDING + text_width, ICON_SIZE),
            )),
            was_elided,
        );
        // Only what was painted: a chip out of view has no paint.
        if visible {
            record_chip_paint(ChipPaint {
                text: painted_text,
                dot,
                chevron: chevron_at,
            });
        }
    }
    (response, was_elided)
}

/// A link: `text` in accent-text and the block font (the lines it sits
/// among), underlined while hovered or focused, with the pointing hand,
/// and the accent focus outline while enabled and focused.
pub struct Link<'a> {
    text: &'a str,
}

/// A link reading `text`.
pub fn link(text: &str) -> Link<'_> {
    Link { text }
}

impl Widget for Link<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let theme = theme_of(ui);
        let font = TextStyle::Name(theme::BLOCK_STYLE.into()).resolve(ui.style());
        let text = galley(ui, self.text, font);
        let response = ui.allocate_response(text.size(), Sense::click());
        let enabled = ui.is_enabled();
        response.widget_info(|| WidgetInfo::labeled(Role::Link, enabled, self.text));
        let rect = response.rect;
        let ink = color(theme, Token::AccentText);
        let focus = (enabled && response.has_focus()).then_some(FOCUS_OUTLINE);
        if ui.is_rect_visible(rect) {
            let painter = painter_of(ui);
            painter.galley(rect.min, text, ink);
            if response.hovered() || response.has_focus() {
                let y = rect.bottom() - 0.5;
                painter.line_segment(
                    [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
                    Stroke::new(1.0, ink),
                );
            }
            paint_focus(&painter, theme, rect, 0, focus);
        }
        #[cfg(test)]
        record_drawn(self.text, &response, Look::Link, Some(rect), false);
        response.on_hover_cursor(CursorIcon::PointingHand)
    }
}

/// A section caption: `text` upper-cased, 11 pt, letter-spaced and muted,
/// then `suffix` (if any) as it is, small and muted, then a `border`
/// hairline across the rest of the row when `hairline` is set.
pub fn caption(ui: &mut Ui, text: &str, suffix: Option<&str>, hairline: bool) -> Response {
    let theme = theme_of(ui);
    let ink = color(theme, Token::TextMuted);
    let mut job = LayoutJob::default();
    job.append(
        &text.to_uppercase(),
        0.0,
        TextFormat {
            font_id: FontId::proportional(tokens::CAPTION_SIZE),
            extra_letter_spacing: tokens::CAPTION_LETTER_SPACING,
            color: ink,
            ..TextFormat::default()
        },
    );
    if let Some(suffix) = suffix {
        job.append(
            suffix,
            CAPTION_SUFFIX_GAP,
            TextFormat {
                font_id: FontId::proportional(tokens::SMALL_SIZE),
                color: ink,
                ..TextFormat::default()
            },
        );
    }
    let galley = ui.painter().layout_job(job);
    #[cfg(test)]
    let room = ui.available_width();
    let width = if hairline {
        ui.available_width().max(galley.size().x)
    } else {
        galley.size().x
    };
    let response = ui.allocate_response(Vec2::new(width, galley.size().y), Sense::hover());
    let rect = response.rect;
    // The caption's room is what was left of its row, its text what it
    // lays out.
    #[cfg(test)]
    {
        let mut recorded = response.clone();
        recorded.rect = Rect::from_min_size(rect.min, Vec2::new(room, rect.height()));
        record_drawn(
            text,
            &recorded,
            Look::Caption,
            Some(Rect::from_min_size(rect.min, galley.size())),
            galley.elided,
        );
    }
    if ui.is_rect_visible(rect) {
        let painter = painter_of(ui);
        let size = galley.size();
        painter.galley(rect.min, galley, ink);
        let start = rect.left() + size.x + ICON_GAP;
        if hairline && start < rect.right() {
            let y = rect.center().y;
            painter.line_segment(
                [Pos2::new(start, y), Pos2::new(rect.right(), y)],
                Stroke::new(1.0, color(theme, Token::Border)),
            );
        }
    }
    response
}

/// The spinner, in `token`; it asks for its next frame after
/// [`SPINNER_FRAME`] while it shows.
pub fn spinner(ui: &mut Ui, token: Token) -> Response {
    let response = ui.allocate_response(Vec2::splat(MARK_SIZE), Sense::hover());
    let ink = color(theme_of(ui), token);
    spin(ui, &painter_of(ui), response.rect, ink);
    response
}

/// Paints the spinner's arc fitted into `arc`, in `ink`, at the angle of
/// this frame's time, and asks for the next frame after [`SPINNER_FRAME`],
/// but only while `arc` itself is visible: an arc scrolled or clipped out
/// of view paints nothing and asks for nothing.
fn spin(ui: &Ui, painter: &Painter, arc: Rect, ink: Color32) {
    if !ui.is_rect_visible(arc) {
        return;
    }
    let angle = spinner_angle(ui.input(|input| input.time));
    paint_spinner(painter, arc, angle, ink);
    ui.ctx().request_repaint_after(SPINNER_FRAME);
    #[cfg(test)]
    SPINNER_REQUESTS.with(|requests| requests.borrow_mut().push((arc, SPINNER_FRAME)));
}

/// A standalone `icon` in `token`, the size of a line's mark.
pub fn icon(ui: &mut Ui, icon: Icon, token: Token) -> Response {
    let response = ui.allocate_response(Vec2::splat(MARK_SIZE), Sense::hover());
    if ui.is_rect_visible(response.rect) {
        let ink = color(theme_of(ui), token);
        paint_icon(&painter_of(ui), icon, response.rect, ink);
    }
    response
}

/// A line of `text` in `tone`, `width` points wide, wrapped, after a
/// small dot in the same tone centred on its first row: a problem or the
/// "saved but unavailable" note under a row.
pub fn dot_line(ui: &mut Ui, tone: Token, text: &str, width: f32) -> Response {
    let font = TextStyle::Small.resolve(ui.style());
    let marker = LineMarker::Dot(tone);
    let response = marked_line(ui, marker, FIELD_DOT_SIZE, tone, font, text, width);
    #[cfg(test)]
    record(text, &response, Look::DotLine(tone));
    response
}

/// A status line of a notice card, `width` points wide, wrapped, in the
/// block font: its look's mark (the spinner or a dot) centred on its first
/// row, then `text` in its look's colour.
pub fn status_line(ui: &mut Ui, look: StatusLineLook, text: &str, width: f32) -> Response {
    let font = TextStyle::Name(theme::BLOCK_STYLE.into()).resolve(ui.style());
    let response = marked_line(
        ui,
        look.marker,
        STATUS_MARK_SIZE,
        look.text,
        font,
        text,
        width,
    );
    #[cfg(test)]
    record(text, &response, Look::StatusLine(look));
    response
}

/// A line of `text` in `ink` and `font`, `width` points wide, wrapped,
/// after `marker` in a column `mark_width` points wide, centred on its
/// first row. A spinner asks for its next frame while its own arc shows
/// (not merely some row of a wrapped line).
fn marked_line(
    ui: &mut Ui,
    marker: LineMarker,
    mark_width: f32,
    ink: Token,
    font: FontId,
    text: &str,
    width: f32,
) -> Response {
    let theme = theme_of(ui);
    let ink = color(theme, ink);
    let first_row = ui.fonts_mut(|fonts| fonts.row_height(&font));
    let indent = mark_width + ICON_GAP;
    let wrap = (width - indent).max(0.0);
    let galley = ui.painter().layout(text.to_owned(), font, ink, wrap);
    let height = galley.size().y.max(first_row) + 2.0 * LINE_PADDING;
    let response = ui.allocate_response(Vec2::new(width.max(0.0), height), Sense::hover());
    let rect = response.rect;
    let top = rect.top() + LINE_PADDING;
    let centre = Pos2::new(rect.left() + mark_width / 2.0, top + first_row / 2.0);
    let painter = painter_of(ui);
    if ui.is_rect_visible(rect) {
        if let LineMarker::Dot(token) = marker {
            let dot = Rect::from_center_size(centre, Vec2::splat(FIELD_DOT_SIZE));
            paint_icon(&painter, Icon::Dot, dot, color(theme, token));
        }
        painter.galley(Pos2::new(rect.left() + indent, top), galley, ink);
    }
    if let LineMarker::Spinner(token) = marker {
        let mark = Rect::from_center_size(centre, Vec2::splat(mark_width));
        spin(ui, &painter, mark, color(theme, token));
    }
    response
}

/// A notice card labelled `label` (for accesskit and the tests): `add`'s
/// content on a surface fill with a border hairline, radius 8, and a bar
/// [`CARD_BAR_WIDTH`] points wide down its left edge in `tone`'s colour.
/// The card takes the whole width it is given.
pub fn notice_card<R>(
    ui: &mut Ui,
    label: &str,
    tone: CardTone,
    add: impl FnOnce(&mut Ui) -> R,
) -> InnerResponse<R> {
    let theme = theme_of(ui);
    let padding = CARD_PADDING as i8;
    let margin = Margin {
        left: (CARD_PADDING + CARD_BAR_WIDTH) as i8,
        right: padding,
        top: padding,
        bottom: padding,
    };
    let shown = Frame::new()
        .fill(color(theme, Token::Surface))
        .stroke(Stroke::new(HAIRLINE, color(theme, Token::Border)))
        .corner_radius(tokens::CARD_RADIUS)
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        });
    let rect = shown.response.rect;
    shown
        .response
        .widget_info(|| WidgetInfo::labeled(Role::Group, true, label));
    if ui.is_rect_visible(rect) {
        // The card's rounded shape, clipped to its left edge: the bar
        // follows the card's corners.
        let edge = Rect::from_min_max(
            rect.left_top(),
            Pos2::new(rect.left() + CARD_BAR_WIDTH, rect.bottom()),
        );
        let painter = painter_of(ui).with_clip_rect(edge.intersect(ui.clip_rect()));
        painter.rect_filled(
            rect,
            CornerRadius::same(tokens::CARD_RADIUS),
            color(theme, tone.bar()),
        );
    }
    #[cfg(test)]
    record(label, &shown.response, Look::Card(tone));
    shown
}

/// A plain card labelled `label` (for accesskit and the tests): `add`'s
/// content on a surface fill with a border hairline and radius 8, without
/// a tone bar or an inner margin (its rows pad themselves, so a hairline
/// between them can cross the whole card). The card takes the whole width
/// it is given.
pub fn card<R>(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> R) -> InnerResponse<R> {
    let theme = theme_of(ui);
    let shown = Frame::new()
        .fill(color(theme, Token::Surface))
        .stroke(Stroke::new(HAIRLINE, color(theme, Token::Border)))
        .corner_radius(tokens::CARD_RADIUS)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        });
    shown
        .response
        .widget_info(|| WidgetInfo::labeled(Role::Group, true, label));
    #[cfg(test)]
    record(label, &shown.response, Look::PlainCard);
    shown
}

/// The message bar's text: `text` in the text colour and the body font,
/// wrapped to `width`, at most [`MESSAGE_BAR_LINES`] rows and elided at the end
/// past them. Returns the response and whether the text was elided.
pub fn message_text(ui: &mut Ui, text: &str, width: f32) -> (Response, bool) {
    let theme = theme_of(ui);
    let ink = color(theme, Token::Text);
    let font = TextStyle::Body.resolve(ui.style());
    let width = width.max(0.0);
    let mut job = LayoutJob::simple(text.to_owned(), font, ink, width);
    job.wrap = TextWrapping {
        max_width: width,
        max_rows: MESSAGE_BAR_LINES,
        break_anywhere: false,
        overflow_character: Some(ELLIPSIS),
    };
    let galley = ui.painter().layout_job(job);
    let elided = galley.elided;
    #[cfg(test)]
    let rows = galley.rows.len();
    let response = ui.allocate_response(Vec2::new(width, galley.size().y), Sense::hover());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::Label, enabled, text));
    #[cfg(test)]
    let content = Rect::from_min_size(response.rect.min, galley.size());
    if ui.is_rect_visible(response.rect) {
        painter_of(ui).galley(response.rect.min, galley, ink);
    }
    #[cfg(test)]
    record_drawn(
        text,
        &response,
        Look::Message { elided, rows },
        Some(content),
        elided,
    );
    (response, elided)
}

/// Makes egui's own slider drawing invisible: its rail, fill and handle.
fn hide_slider(ui: &mut Ui) {
    let visuals = ui.visuals_mut();
    visuals.slider_trailing_fill = false;
    visuals.handle_shape = HandleShape::Circle;
    let widgets = &mut visuals.widgets;
    for state in [
        &mut widgets.noninteractive,
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
        &mut widgets.open,
    ] {
        state.bg_fill = Color32::TRANSPARENT;
        state.weak_bg_fill = Color32::TRANSPARENT;
        state.bg_stroke = Stroke::NONE;
        state.fg_stroke = Stroke::NONE;
        state.expansion = 0.0;
    }
}

/// The volume slider over `0..=max`: egui's `Slider` (in steps of 0.01,
/// clamping only edits, without its value) for the interaction, under the
/// painted track, the fill up to the handle and the round handle, all from
/// `look`. A position above `max` puts the handle at the right end.
pub fn volume_slider(
    ui: &mut Ui,
    position: &mut f32,
    max: f32,
    enabled: bool,
    look: SliderLook,
) -> Response {
    // `Edits`: egui's default re-stores the value snapped to the step on
    // every frame, which reports a change for a committed gain off the
    // 0.01 grid (0.105) with no input.
    let slider = Slider::new(position, 0.0..=max)
        .step_by(0.01)
        .clamping(SliderClamping::Edits)
        .show_value(false);
    let response = ui
        .scope(|ui| {
            hide_slider(ui);
            ui.add_enabled(enabled, slider)
        })
        .inner;
    let rect = response.rect;
    let handle_x = slider_handle_x(rect.left(), rect.width(), rect.height(), *position, max);
    if ui.is_rect_visible(rect) {
        let theme = theme_of(ui);
        let painter = painter_of(ui);
        let y = rect.center().y;
        let track = Rect::from_min_max(
            Pos2::new(rect.left(), y - TRACK_HEIGHT / 2.0),
            Pos2::new(rect.right(), y + TRACK_HEIGHT / 2.0),
        );
        let round = CornerRadius::same((TRACK_HEIGHT / 2.0) as u8);
        painter.rect_filled(track, round, color(theme, look.track()));
        let mut fill = track;
        fill.max.x = handle_x.clamp(track.left(), track.right());
        painter.rect_filled(fill, round, color(theme, look.fill()));
        painter.add(CircleShape {
            center: Pos2::new(handle_x, y),
            radius: HANDLE_RADIUS,
            fill: color(theme, look.handle_fill()),
            stroke: Stroke::new(STRONG_OUTLINE_WIDTH, color(theme, look.handle_ring())),
        });
        if enabled && response.has_focus() {
            painter.add(CircleShape::stroke(
                Pos2::new(handle_x, y),
                HANDLE_RADIUS + FOCUS_GAP,
                stroke_of(theme, FOCUS_OUTLINE),
            ));
        }
    }
    #[cfg(test)]
    record("", &response, Look::Slider { look, handle_x });
    response
}

/// What a painted widget drew, for the tests.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
pub enum Look {
    Button(ButtonLook),
    Checkbox(CheckboxLook),
    Chip {
        look: ChipLook,
        elided: bool,
    },
    Hotkey(HotkeyFieldLook),
    Link,
    Slider {
        look: SliderLook,
        handle_x: f32,
    },
    /// A line under a row, with its tone.
    DotLine(Token),
    /// A status line of a notice card.
    StatusLine(StatusLineLook),
    /// A notice card, with its tone.
    Card(CardTone),
    /// A plain card.
    PlainCard,
    /// The message bar's text: whether it was elided and how many rows it
    /// took.
    Message {
        elided: bool,
        rows: usize,
    },
    /// A section caption; its rect is the room its row left it.
    Caption,
    /// A fixed label the view draws in a cell of its own (a volume row's
    /// label); its rect is the cell.
    Label,
}

/// One painted widget as a frame drew it, for the tests.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    /// The widget's text (its accesskit label); empty for a slider.
    pub label: String,
    pub id: egui::Id,
    pub rect: Rect,
    pub enabled: bool,
    pub look: Look,
    /// The bounds of what the widget lays out inside its rect: the icon,
    /// the dot or the box, and the whole drawn text (before any clip),
    /// where it has text or an icon.
    pub content: Option<Rect>,
    /// Whether the drawn text is cut short of the widget's text.
    pub elided: bool,
    /// What a chip painted inside its rect (before the clip); `None` for
    /// every other widget.
    pub chip: Option<ChipPaint>,
}

/// What the chip painted: its text as painted (`None` when it left the
/// text out) with the text's rect, the dot's or ring's rect and the
/// chevron's rect.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
pub struct ChipPaint {
    pub text: Option<(String, Rect)>,
    pub dot: Rect,
    pub chevron: Rect,
}

#[cfg(test)]
thread_local! {
    static RECORDS: std::cell::RefCell<Vec<Record>> = const { std::cell::RefCell::new(Vec::new()) };
    static SPINNER_REQUESTS: std::cell::RefCell<Vec<(Rect, Duration)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn record(label: &str, response: &Response, look: Look) {
    record_drawn(label, response, look, None, false);
}

#[cfg(test)]
fn record_drawn(label: &str, response: &Response, look: Look, content: Option<Rect>, elided: bool) {
    RECORDS.with(|records| {
        records.borrow_mut().push(Record {
            label: label.to_owned(),
            id: response.id,
            rect: response.rect,
            enabled: response.enabled(),
            look,
            content,
            elided,
            chip: None,
        });
    });
}

/// Adds what the chip painted to its record, the last one.
#[cfg(test)]
fn record_chip_paint(paint: ChipPaint) {
    RECORDS.with(|records| {
        if let Some(record) = records.borrow_mut().last_mut() {
            record.chip = Some(paint);
        }
    });
}

/// Records a fixed label the view drew with egui's own label: `cell` is
/// the room it was given, `text` the rect the label laid its text out in.
#[cfg(test)]
pub fn record_label(label: &str, response: &Response, cell: Rect) {
    let mut recorded = response.clone();
    recorded.rect = cell;
    record_drawn(label, &recorded, Look::Label, Some(response.rect), false);
}

/// The smallest rect holding both, or either alone.
#[cfg(test)]
fn union(a: Option<Rect>, b: Option<Rect>) -> Option<Rect> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.union(b)),
        (a, b) => a.or(b),
    }
}

/// Forgets what earlier frames drew; the view calls it at the start of
/// every frame.
#[cfg(test)]
pub fn clear_records() {
    RECORDS.with(|records| records.borrow_mut().clear());
    SPINNER_REQUESTS.with(|requests| requests.borrow_mut().clear());
}

/// The painted widgets drawn on this thread since the last
/// [`clear_records`].
#[cfg(test)]
pub fn records() -> Vec<Record> {
    RECORDS.with(|records| records.borrow().clone())
}

/// The repaint requests visible spinners made on this thread since the
/// last [`clear_records`]: each arc's rect and the delay it asked for.
#[cfg(test)]
pub fn spinner_requests() -> Vec<(Rect, Duration)> {
    SPINNER_REQUESTS.with(|requests| requests.borrow().clone())
}

#[cfg(test)]
mod tests {
    use egui::{Event, Key, Modifiers, PointerButton, RawInput};

    use super::*;
    use crate::tray::IndicatorState;
    use crate::window::style::{FieldCapture, chip_look, hotkey_field_look};

    const THEMES: [egui::Theme; 2] = [egui::Theme::Light, egui::Theme::Dark];

    fn context(theme: egui::Theme) -> egui::Context {
        let ctx = egui::Context::default();
        super::super::setup_context(&ctx);
        ctx.set_theme(theme);
        ctx
    }

    /// Runs one frame of `add` in `ctx` and returns what it recorded and
    /// the shapes it painted.
    fn run(
        ctx: &egui::Context,
        events: Vec<Event>,
        mut add: impl FnMut(&mut Ui),
    ) -> (Vec<Record>, Vec<egui::epaint::ClippedShape>) {
        clear_records();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0))),
            events,
            ..RawInput::default()
        };
        let mut output = ctx.run_ui(input, |ui| add(ui));
        let shapes = std::mem::take(&mut output.shapes);
        output.drop_without_applying_deltas();
        (records(), shapes)
    }

    /// A disabled button paints its look's colours as they are: egui's
    /// disabled fade, which would wash the faint text out further, is
    /// undone by `painter_of`.
    #[test]
    fn a_disabled_button_paints_its_look_at_full_opacity() {
        for theme in THEMES {
            let ctx = context(theme);
            let (records, shapes) = run(&ctx, Vec::new(), |ui| {
                ui.add_enabled(false, button(ButtonKind::Secondary, None, "Reload"));
            });
            let rect = only(&records).rect;
            let ours = theme::theme_of(theme);
            let surface = color(ours, Token::Surface2);
            let faint = color(ours, Token::TextFaint);
            let mut fill_found = false;
            let mut text_found = false;
            for clipped in &shapes {
                match &clipped.shape {
                    egui::Shape::Rect(shape) if shape.rect == rect => {
                        assert_eq!(shape.fill, surface, "{theme:?}");
                        fill_found = true;
                    }
                    egui::Shape::Text(text) if rect.contains(text.pos) => {
                        assert_eq!(text.opacity_factor, 1.0, "{theme:?}");
                        assert_eq!(text.fallback_color, faint, "{theme:?}");
                        text_found = true;
                    }
                    _ => {}
                }
            }
            assert!(fill_found && text_found, "{theme:?}: {shapes:?}");
        }
    }

    fn only(records: &[Record]) -> &Record {
        assert_eq!(records.len(), 1, "{records:?}");
        &records[0]
    }

    fn click(pos: Pos2) -> [Vec<Event>; 2] {
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        [
            vec![Event::PointerMoved(pos), button(true)],
            vec![button(false)],
        ]
    }

    fn space() -> Vec<Event> {
        vec![Event::Key {
            key: Key::Space,
            physical_key: Some(Key::Space),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]
    }

    #[test]
    fn the_spinner_angle_turns_once_per_period() {
        assert_eq!(spinner_angle(0.0), 0.0);
        assert!((spinner_angle(0.25) - TAU / 4.0).abs() < 1e-5);
        assert!((spinner_angle(0.5) - TAU / 2.0).abs() < 1e-5);
        assert!((spinner_angle(10.25) - TAU / 4.0).abs() < 1e-4);
        for odd in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(spinner_angle(odd), 0.0, "{odd}");
        }
        for step in 0..1000 {
            let angle = spinner_angle(f64::from(step) * 0.0137);
            assert!((0.0..TAU).contains(&angle), "{angle}");
        }
        // Pure: the same time gives the same angle.
        assert_eq!(spinner_angle(3.3), spinner_angle(3.3));
    }

    #[test]
    fn every_icon_is_painted_without_a_glyph() {
        let icons = [
            Icon::Play,
            Icon::Stop,
            Icon::Cross,
            Icon::Plus,
            Icon::Check,
            Icon::ChevronUp,
            Icon::ChevronDown,
            Icon::Dot,
            Icon::HalfRing,
            Icon::EmptyRing,
            Icon::Alert,
        ];
        let ctx = context(egui::Theme::Light);
        for each in icons {
            let (_, shapes) = run(&ctx, Vec::new(), |ui| {
                let rect = Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::splat(12.0));
                paint_icon(ui.painter(), each, rect, color(Theme::Light, Token::Text));
            });
            assert!(!shapes.is_empty(), "{each:?} paints");
            for clipped in &shapes {
                assert!(
                    !matches!(clipped.shape, Shape::Text(_)),
                    "{each:?} paints no text"
                );
            }
        }
        let (_, shapes) = run(&ctx, Vec::new(), |ui| {
            let rect = Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::splat(12.0));
            paint_spinner(ui.painter(), rect, 1.0, color(Theme::Light, Token::Accent));
        });
        assert!(matches!(shapes.as_slice(), [one] if matches!(one.shape, Shape::Path(_))));
    }

    /// Runs one frame of `add` in `ctx` and returns the spinners' repaint
    /// requests, the frame's repaint delay and the shapes it painted.
    fn run_timed(
        ctx: &egui::Context,
        mut add: impl FnMut(&mut Ui),
    ) -> (
        Vec<(Rect, Duration)>,
        Duration,
        Vec<egui::epaint::ClippedShape>,
    ) {
        clear_records();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0))),
            ..RawInput::default()
        };
        let mut output = ctx.run_ui(input, |ui| add(ui));
        let delay = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(Duration::MAX, |viewport| viewport.repaint_delay);
        let shapes = std::mem::take(&mut output.shapes);
        output.drop_without_applying_deltas();
        (spinner_requests(), delay, shapes)
    }

    /// Runs frames of `add` until one asks for no repaint at all (a fresh
    /// context has an immediate one outstanding, and a scroll area's bar
    /// fades in over a dozen frames of egui's predicted time); every frame
    /// on the way must make no spinner request.
    fn settle(ctx: &egui::Context, mut add: impl FnMut(&mut Ui)) {
        for _ in 0..60 {
            let (requests, delay, _) = run_timed(ctx, &mut add);
            assert!(requests.is_empty(), "{requests:?}");
            if delay == Duration::MAX {
                return;
            }
        }
        panic!("the context never settled");
    }

    #[test]
    fn the_spinner_asks_for_the_next_frame() {
        let ctx = context(egui::Theme::Dark);
        settle(&ctx, |_| {});
        let mut rect = Rect::NOTHING;
        let (requests, delay, _) = run_timed(&ctx, |ui| {
            rect = spinner(ui, Token::Accent).rect;
        });
        assert!(ctx.has_requested_repaint());
        assert_eq!(delay, SPINNER_FRAME);
        assert_ne!(delay, Duration::ZERO);
        assert_eq!(requests, [(rect, SPINNER_FRAME)]);
    }

    #[test]
    fn a_spinner_status_line_asks_for_the_next_frame_from_its_mark() {
        for theme in THEMES {
            let ctx = context(theme);
            settle(&ctx, |_| {});
            let look = StatusLineLook {
                marker: LineMarker::Spinner(Token::Accent),
                text: Token::Text,
            };
            let mut line = Rect::NOTHING;
            let mut first_row = 0.0;
            let (requests, delay, _) = run_timed(&ctx, |ui| {
                let font = TextStyle::Name(theme::BLOCK_STYLE.into()).resolve(ui.style());
                first_row = ui.fonts_mut(|fonts| fonts.row_height(&font));
                line = status_line(ui, look, "Preparing the installation…", 300.0).rect;
            });
            assert_eq!(delay, SPINNER_FRAME, "{theme:?}");
            let centre = Pos2::new(
                line.left() + STATUS_MARK_SIZE / 2.0,
                line.top() + LINE_PADDING + first_row / 2.0,
            );
            let mark = Rect::from_center_size(centre, Vec2::splat(STATUS_MARK_SIZE));
            assert_eq!(requests, [(mark, SPINNER_FRAME)], "{theme:?}");
        }
    }

    /// A long spinner line scrolled so that its first row, the arc's, is
    /// out of view: its later rows still paint, but the hidden arc asks
    /// for no frame.
    #[test]
    fn a_spinner_scrolled_out_of_view_asks_for_nothing() {
        let ctx = context(egui::Theme::Light);
        let look = StatusLineLook {
            marker: LineMarker::Spinner(Token::Accent),
            text: Token::Text,
        };
        let text = "waiting for the setup to finish ".repeat(20);
        let mut line = Rect::NOTHING;
        let mut viewport = Rect::NOTHING;
        let mut add = |ui: &mut Ui| {
            let output = egui::ScrollArea::vertical()
                .max_height(40.0)
                .vertical_scroll_offset(30.0)
                .show(ui, |ui| {
                    line = status_line(ui, look, &text, 200.0).rect;
                });
            viewport = output.inner_rect;
        };
        settle(&ctx, &mut add);
        let (requests, delay, shapes) = run_timed(&ctx, &mut add);
        assert!(requests.is_empty(), "{requests:?}");
        assert_eq!(delay, Duration::MAX);
        // The arc's row is above the viewport, later rows are in it.
        assert!(line.top() + LINE_PADDING + STATUS_MARK_SIZE < viewport.top());
        assert!(line.bottom() > viewport.bottom(), "{line:?} {viewport:?}");
        let painted = shapes.iter().any(
            |clipped| matches!(&clipped.shape, Shape::Text(shape) if shape.galley.job.text == text),
        );
        assert!(painted, "the line's text is painted");
        assert!(
            !shapes
                .iter()
                .any(|clipped| matches!(clipped.shape, Shape::Path(_))),
            "no arc is painted"
        );
    }

    #[test]
    fn widgets_without_a_spinner_ask_for_no_frame() {
        let ctx = context(egui::Theme::Dark);
        let look = StatusLineLook {
            marker: LineMarker::Dot(Token::Warn),
            text: Token::Text,
        };
        let mut add = |ui: &mut Ui| {
            status_line(ui, look, "Restart Windows.", 300.0);
            ui.add(button(ButtonKind::Primary, None, "Install"));
        };
        settle(&ctx, &mut add);
        let (requests, delay, _) = run_timed(&ctx, &mut add);
        assert!(requests.is_empty(), "{requests:?}");
        assert_eq!(delay, Duration::MAX);
    }

    #[test]
    fn each_widget_records_its_look_in_both_themes() {
        for theme in THEMES {
            let ctx = context(theme);
            let (records, _) = run(&ctx, Vec::new(), |ui| {
                ui.add(button(ButtonKind::Primary, None, "Install"));
                ui.add(button(ButtonKind::Secondary, Some(Icon::Plus), "Add"));
                ui.add(play_button(false, "Play"));
                ui.add(play_button(true, "Stop"));
                ui.add(cross_button("Remove"));
                let mut on = true;
                ui.add(checkbox(&mut on, "Box"));
                let look = hotkey_field_look(FieldCapture::None, false, false, true);
                ui.add(hotkey_field(look, "Ctrl+1", 140.0));
                chip(ui, chip_look(IndicatorState::On, false), "Mic on", 400.0);
                ui.add(link("Site"));
                let mut position = 0.5;
                volume_slider(ui, &mut position, 2.0, true, SliderLook::Normal);
            });
            let looks: Vec<_> = records
                .iter()
                .map(|r| (r.label.as_str(), &r.look))
                .collect();
            let idle = ControlState::idle();
            assert_eq!(
                looks,
                [
                    (
                        "Install",
                        &Look::Button(ButtonLook::of(ButtonKind::Primary, idle))
                    ),
                    (
                        "Add",
                        &Look::Button(ButtonLook::of(ButtonKind::Secondary, idle))
                    ),
                    (
                        "Play",
                        &Look::Button(ButtonLook::of(ButtonKind::Play { playing: false }, idle))
                    ),
                    (
                        "Stop",
                        &Look::Button(ButtonLook::of(ButtonKind::Play { playing: true }, idle))
                    ),
                    (
                        "Remove",
                        &Look::Button(ButtonLook::of(ButtonKind::Bare, idle))
                    ),
                    ("Box", &Look::Checkbox(CheckboxLook::of(true, true, false))),
                    (
                        "Ctrl+1",
                        &Look::Hotkey(HotkeyFieldLook::Binding { faint: false })
                    ),
                    (
                        "Mic on",
                        &Look::Chip {
                            look: chip_look(IndicatorState::On, false),
                            elided: false
                        }
                    ),
                    ("Site", &Look::Link),
                    (
                        "",
                        &Look::Slider {
                            look: SliderLook::Normal,
                            handle_x: match records[9].look {
                                Look::Slider { handle_x, .. } => handle_x,
                                _ => f32::NAN,
                            },
                        }
                    ),
                ],
                "{theme:?}"
            );
            for record in &records {
                assert!(record.enabled, "{record:?}");
                assert!(
                    (record.rect.height() - CONTROL_HEIGHT).abs() < 0.01
                        || record.label == "Site"
                        || record.label.is_empty(),
                    "{record:?}"
                );
            }
        }
    }

    #[test]
    fn a_button_paints_its_fill_and_text_in_the_theme() {
        for theme in THEMES {
            let ctx = context(theme);
            let design = theme_of_egui(theme);
            let (_, shapes) = run(&ctx, Vec::new(), |ui| {
                ui.add(button(ButtonKind::Primary, None, "Install"));
            });
            let fill = color(design, Token::Accent);
            let ink = color(design, Token::OnAccent);
            let mut fills = Vec::new();
            let mut texts = Vec::new();
            for clipped in &shapes {
                match &clipped.shape {
                    Shape::Rect(rect) => fills.push(rect.fill),
                    Shape::Text(text) => texts.push(text.fallback_color),
                    _ => {}
                }
            }
            assert!(fills.contains(&fill), "{theme:?}: {fills:?}");
            assert!(texts.contains(&ink), "{theme:?}: {texts:?}");
        }
    }

    fn theme_of_egui(theme: egui::Theme) -> Theme {
        theme::theme_of(theme)
    }

    #[test]
    fn a_focused_widget_shows_the_focus_outline() {
        for theme in THEMES {
            let ctx = context(theme);
            let mut on = false;
            let add = |ui: &mut Ui, on: &mut bool| {
                ui.add(button(ButtonKind::Secondary, None, "Reload"));
                ui.add(checkbox(on, "Box"));
            };
            let (records, _) = run(&ctx, Vec::new(), |ui| add(ui, &mut on));
            for index in 0..2 {
                ctx.memory_mut(|memory| memory.request_focus(records[index].id));
                let (focused, _) = run(&ctx, Vec::new(), |ui| add(ui, &mut on));
                match &focused[index].look {
                    Look::Button(look) => assert_eq!(look.focus, Some(FOCUS_OUTLINE)),
                    Look::Checkbox(look) => assert_eq!(look.focus, Some(FOCUS_OUTLINE)),
                    other => panic!("{other:?}"),
                }
                let other = &focused[1 - index].look;
                match other {
                    Look::Button(look) => assert_eq!(look.focus, None),
                    Look::Checkbox(look) => assert_eq!(look.focus, None),
                    other => panic!("{other:?}"),
                }
            }
        }
    }

    /// A focused link paints the accent focus outline around its rect and
    /// its accent-text underline; an unfocused, unhovered one neither.
    #[test]
    fn a_focused_link_shows_the_focus_outline_and_its_underline() {
        for theme in THEMES {
            let ctx = context(theme);
            let design = theme_of_egui(theme);
            let accent = color(design, Token::Accent);
            let ink = color(design, Token::AccentText);
            let outline = |shapes: &[egui::epaint::ClippedShape], rect: Rect| {
                shapes.iter().any(|clipped| match &clipped.shape {
                    Shape::Rect(shape) => {
                        shape.rect == rect.expand(FOCUS_GAP)
                            && shape.stroke.color == accent
                            && shape.stroke.width == FOCUS_OUTLINE.width
                            && shape.stroke_kind == StrokeKind::Outside
                    }
                    _ => false,
                })
            };
            let underline = |shapes: &[egui::epaint::ClippedShape], rect: Rect| {
                let y = rect.bottom() - 0.5;
                shapes.iter().any(|clipped| match &clipped.shape {
                    Shape::LineSegment { points, stroke } => {
                        *points == [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)]
                            && stroke.color == ink
                    }
                    _ => false,
                })
            };
            let add = |ui: &mut Ui| {
                ui.add(link("Site"));
            };
            let (records, shapes) = run(&ctx, Vec::new(), add);
            let record = only(&records);
            assert!(!outline(&shapes, record.rect), "{theme:?}: {shapes:?}");
            assert!(!underline(&shapes, record.rect), "{theme:?}: {shapes:?}");

            ctx.memory_mut(|memory| memory.request_focus(record.id));
            let (records, shapes) = run(&ctx, Vec::new(), add);
            let record = only(&records);
            assert!(outline(&shapes, record.rect), "{theme:?}: {shapes:?}");
            assert!(underline(&shapes, record.rect), "{theme:?}: {shapes:?}");
        }
    }

    #[test]
    fn a_disabled_widget_does_not_take_a_click() {
        for theme in THEMES {
            let ctx = context(theme);
            let mut clicks = 0;
            let mut on = false;
            let frame = |events: Vec<Event>, clicks: &mut usize, on: &mut bool| {
                run(&ctx, events, |ui| {
                    if ui
                        .add_enabled(false, button(ButtonKind::Secondary, None, "Reload"))
                        .clicked()
                    {
                        *clicks += 1;
                    }
                    ui.add_enabled(false, checkbox(on, "Box"));
                    let look = hotkey_field_look(FieldCapture::None, false, true, false);
                    if ui
                        .add_enabled(false, hotkey_field(look, "None", 140.0))
                        .clicked()
                    {
                        *clicks += 1;
                    }
                })
                .0
            };
            let records = frame(Vec::new(), &mut clicks, &mut on);
            assert!(records.iter().all(|record| !record.enabled));
            assert_eq!(
                records[0].look,
                Look::Button(ButtonLook::of(
                    ButtonKind::Secondary,
                    ControlState {
                        enabled: false,
                        ..ControlState::idle()
                    }
                ))
            );
            assert_eq!(
                records[2].look,
                Look::Hotkey(HotkeyFieldLook::Empty { faint: true })
            );
            for record in &records {
                for events in click(record.rect.center()) {
                    frame(events, &mut clicks, &mut on);
                }
                // Neither Space on a widget that cannot take the focus.
                ctx.memory_mut(|memory| memory.request_focus(record.id));
                frame(space(), &mut clicks, &mut on);
            }
            assert_eq!(clicks, 0);
            assert!(!on);
        }
    }

    #[test]
    fn an_enabled_widget_takes_a_click_and_space() {
        let ctx = context(egui::Theme::Light);
        let mut clicks = 0;
        let mut on = false;
        let frame = |events: Vec<Event>, clicks: &mut usize, on: &mut bool| {
            run(&ctx, events, |ui| {
                if ui
                    .add(button(ButtonKind::Secondary, None, "Reload"))
                    .clicked()
                {
                    *clicks += 1;
                }
                if ui.add(checkbox(on, "Box")).changed() {
                    *clicks += 10;
                }
            })
            .0
        };
        let records = frame(Vec::new(), &mut clicks, &mut on);
        for events in click(records[0].rect.center()) {
            frame(events, &mut clicks, &mut on);
        }
        assert_eq!(clicks, 1);
        for events in click(records[1].rect.center()) {
            frame(events, &mut clicks, &mut on);
        }
        assert_eq!(clicks, 11);
        assert!(on);
        ctx.memory_mut(|memory| memory.request_focus(records[0].id));
        frame(Vec::new(), &mut clicks, &mut on);
        frame(space(), &mut clicks, &mut on);
        assert_eq!(clicks, 12);
        ctx.memory_mut(|memory| memory.request_focus(records[1].id));
        frame(Vec::new(), &mut clicks, &mut on);
        frame(space(), &mut clicks, &mut on);
        assert_eq!(clicks, 22);
        assert!(!on, "Space toggled the box back");
    }

    #[test]
    fn the_chip_elides_its_text_to_its_width() {
        let ctx = context(egui::Theme::Dark);
        let text = "Mic on: Sound-Babound Mic, microphone MacBook Pro Microphone";
        let mut elided = None;
        let (records, _) = run(&ctx, Vec::new(), |ui| {
            let look = chip_look(IndicatorState::Starting, true);
            let (response, was) = chip(ui, look, text, 160.0);
            assert!(response.rect.width() <= 160.0 + 0.01, "{:?}", response.rect);
            elided = Some(was);
        });
        assert_eq!(elided, Some(true));
        assert_eq!(
            only(&records).look,
            Look::Chip {
                look: chip_look(IndicatorState::Starting, true),
                elided: true
            }
        );
        // The label stays the full text.
        assert_eq!(only(&records).label, text);
    }

    /// A chip given less room than its fixed parts and the ellipsis
    /// stays inside that room, paints nothing outside its rect and leaves
    /// the text out, reporting it as elided.
    #[test]
    fn a_chip_with_too_little_room_stays_inside_it() {
        let text = "Mic on: Sound-Babound Mic, microphone MacBook Pro Microphone";
        let fixed = CHIP_FIXED;
        for theme in THEMES {
            let ctx = context(theme);
            let (_, background) = run(&ctx, Vec::new(), |_| {});
            let mut ellipsis = 0.0;
            run(&ctx, Vec::new(), |ui| {
                let font = TextStyle::Button.resolve(ui.style());
                ellipsis = measure(ui, &font)("\u{2026}");
            });
            assert!(ellipsis > 1.0, "{theme:?}: ellipsis {ellipsis}");
            let rooms = [
                0.0,
                1.0,
                fixed / 2.0,
                fixed - 1.0,
                fixed,
                fixed + ellipsis / 2.0,
                fixed + ellipsis - 0.5,
            ];
            for room in rooms {
                for state in [IndicatorState::On, IndicatorState::Starting] {
                    let look = chip_look(state, false);
                    let mut result = None;
                    let (records, shapes) = run(&ctx, Vec::new(), |ui| {
                        result = Some(chip(ui, look, text, room));
                    });
                    let (response, was) = result.expect("the chip ran");
                    let rect = response.rect;
                    assert!(
                        rect.width() <= room + 0.01,
                        "{theme:?} room {room}: {rect:?}"
                    );
                    assert!(was, "{theme:?} room {room}");
                    assert_eq!(
                        only(&records).look,
                        Look::Chip { look, elided: true },
                        "{theme:?} room {room}"
                    );
                    let ours = &shapes[background.len()..];
                    assert!(!ours.is_empty() || room == 0.0, "{theme:?} room {room}");
                    for clipped in ours {
                        assert!(
                            !matches!(clipped.shape, Shape::Text(_)),
                            "{theme:?} room {room}: text painted {clipped:?}"
                        );
                        let visible = clipped
                            .shape
                            .visual_bounding_rect()
                            .intersect(clipped.clip_rect);
                        if visible.is_negative() {
                            continue;
                        }
                        assert!(
                            rect.expand(0.01).contains_rect(visible),
                            "{theme:?} room {room}: {visible:?} outside {rect:?}"
                        );
                    }
                }
            }
        }
    }

    /// A chip with room for exactly the ellipsis, or a little more, shows
    /// one lone ellipsis inside its rect and reports it as elided.
    #[test]
    fn a_chip_with_room_for_the_ellipsis_shows_it() {
        let text = "Mic on: Sound-Babound Mic, microphone MacBook Pro Microphone";
        let fixed = CHIP_FIXED;
        for theme in THEMES {
            let ctx = context(theme);
            let mut ellipsis = 0.0;
            run(&ctx, Vec::new(), |ui| {
                let font = TextStyle::Button.resolve(ui.style());
                ellipsis = measure(ui, &font)("\u{2026}");
            });
            for room in [fixed + ellipsis, fixed + ellipsis + 1.0] {
                let look = chip_look(IndicatorState::On, false);
                let mut result = None;
                let (records, shapes) = run(&ctx, Vec::new(), |ui| {
                    result = Some(chip(ui, look, text, room));
                });
                let (response, was) = result.expect("the chip ran");
                let rect = response.rect;
                assert!(
                    rect.width() <= room + 0.01,
                    "{theme:?} room {room}: {rect:?}"
                );
                assert!(was, "{theme:?} room {room}");
                assert_eq!(
                    only(&records).look,
                    Look::Chip { look, elided: true },
                    "{theme:?} room {room}"
                );
                let texts: Vec<_> = shapes
                    .iter()
                    .filter_map(|clipped| match &clipped.shape {
                        Shape::Text(shape) => Some((shape.galley.job.text.clone(), shape)),
                        _ => None,
                    })
                    .collect();
                assert_eq!(texts.len(), 1, "{theme:?} room {room}: {texts:?}");
                let (shown, shape) = &texts[0];
                assert_eq!(shown, "\u{2026}", "{theme:?} room {room}");
                assert!(
                    rect.expand(0.01)
                        .contains_rect(shape.visual_bounding_rect()),
                    "{theme:?} room {room}: the ellipsis outside {rect:?}"
                );
            }
        }
    }

    /// A focused chip paints the accent focus outline around its rect,
    /// whatever its room, under the ui's clip rather than the chip's own
    /// (which would cut the outline, drawn outside the rect, away).
    #[test]
    fn a_focused_chip_shows_the_focus_outline() {
        let text = "Mic on: Sound-Babound Mic, microphone MacBook Pro Microphone";
        let fixed = CHIP_FIXED;
        for theme in THEMES {
            let accent = color(theme_of_egui(theme), Token::Accent);
            for room in [160.0, fixed / 2.0] {
                let ctx = context(theme);
                let look = chip_look(IndicatorState::On, false);
                let add = |ui: &mut Ui| {
                    chip(ui, look, text, room);
                };
                let (records, _) = run(&ctx, Vec::new(), add);
                ctx.memory_mut(|memory| memory.request_focus(only(&records).id));
                let (records, shapes) = run(&ctx, Vec::new(), add);
                let rect = only(&records).rect;
                let outline = rect.expand(FOCUS_GAP);
                let found = shapes.iter().any(|clipped| match &clipped.shape {
                    Shape::Rect(shape) => {
                        shape.rect == outline
                            && shape.stroke.color == accent
                            && shape.stroke.width == FOCUS_OUTLINE.width
                            && shape.stroke_kind == StrokeKind::Outside
                            && clipped.clip_rect.contains_rect(rect)
                            && clipped.clip_rect.area() > rect.area()
                    }
                    _ => false,
                });
                assert!(found, "{theme:?} room {room}: {shapes:?}");
            }
        }
    }

    /// A negative room counts as none: the chip takes no width.
    #[test]
    fn a_chip_with_a_negative_room_takes_no_width() {
        let ctx = context(egui::Theme::Light);
        let look = chip_look(IndicatorState::Off, false);
        let mut result = None;
        run(&ctx, Vec::new(), |ui| {
            result = Some(chip(ui, look, "Mic off", -20.0));
        });
        let (response, was) = result.expect("the chip ran");
        assert!(response.rect.width() <= 0.01, "{:?}", response.rect);
        assert!(was);
    }

    /// Each widget records the bounds of what it lays out and whether its
    /// text was cut: a button's icon and text centred together, a too
    /// narrow Play overflowing its rect, a field's dot and text, a
    /// checkbox's box and label, and a caption in the room its row left.
    #[test]
    fn each_widget_records_its_content_and_elision() {
        let ctx = context(egui::Theme::Light);
        let (records, _) = run(&ctx, Vec::new(), |ui| {
            ui.add(play_button(false, "Play").exact_width(56.0));
            ui.add(play_button(false, "Играть").exact_width(56.0));
            let armed = hotkey_field_look(FieldCapture::Armed, false, false, true);
            ui.add(hotkey_field(armed, "Press a key…", 140.0));
            let binding = hotkey_field_look(FieldCapture::None, false, false, true);
            ui.add(hotkey_field(binding, "Ctrl+Alt+Shift+Win+PageDown", 80.0));
            let mut on = false;
            ui.add(checkbox(&mut on, "Box"));
            caption(ui, "Sounds", Some("12"), false);
        });
        let inside = |record: &Record| {
            let content = record.content.expect("content was recorded");
            record.rect.contains_rect(content)
        };
        let [play, wide, armed, binding, boxed, caption] = records.as_slice() else {
            panic!("six records: {records:?}");
        };
        assert!(inside(play) && !play.elided, "{play:?}");
        let content = play.content.expect("Play's content");
        assert!((content.center().x - play.rect.center().x).abs() < 0.01);
        // Play's icon, its gap and the text: wider than 56 points.
        assert!(!inside(wide), "{wide:?}");
        assert!(inside(armed) && !armed.elided, "{armed:?}");
        assert!(inside(binding) && binding.elided, "{binding:?}");
        assert!(inside(boxed) && !boxed.elided, "{boxed:?}");
        assert_eq!(caption.look, Look::Caption);
        assert!(inside(caption) && !caption.elided, "{caption:?}");
    }

    #[test]
    fn a_hotkey_binding_is_elided_in_the_monospace_font() {
        let ctx = context(egui::Theme::Light);
        let label = "Ctrl+Alt+Shift+Win+PageDown";
        let (records, shapes) = run(&ctx, Vec::new(), |ui| {
            let look = hotkey_field_look(FieldCapture::None, false, false, true);
            ui.add(hotkey_field(look, label, 80.0));
        });
        let field = only(&records);
        assert_eq!(field.rect.width(), 80.0);
        let texts: Vec<_> = shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) => Some(text.galley.clone()),
                _ => None,
            })
            .collect();
        let [galley] = texts.as_slice() else {
            panic!("one text: {texts:?}");
        };
        assert!(galley.text().ends_with(crate::window::layout::ELLIPSIS));
        assert!(galley.size().x <= 80.0 - 2.0 * PADDING + 0.01);
        let font = &galley.job.sections[0].format.font_id;
        assert_eq!(font.family, egui::FontFamily::Monospace);
    }

    #[test]
    fn a_slider_above_its_range_puts_the_handle_at_the_right_end() {
        for theme in THEMES {
            let ctx = context(theme);
            for (position, look, enabled) in [
                (3.5, SliderLook::Normal, true),
                (2.0, SliderLook::Dimmed, true),
                (0.0, SliderLook::Disabled, false),
            ] {
                let (records, _) = run(&ctx, Vec::new(), |ui| {
                    let mut value = position;
                    volume_slider(ui, &mut value, 2.0, enabled, look);
                });
                let record = only(&records);
                let rect = record.rect;
                let radius = rect.height() / 2.5;
                let expected = if position > 0.0 {
                    rect.right() - radius
                } else {
                    rect.left() + radius
                };
                assert_eq!(record.enabled, enabled);
                match record.look {
                    Look::Slider {
                        look: drawn,
                        handle_x,
                    } => {
                        assert_eq!(drawn, look);
                        assert!((handle_x - expected).abs() < 0.01, "{handle_x} {expected}");
                    }
                    ref other => panic!("{other:?}"),
                }
            }
        }
    }

    #[test]
    fn the_slider_paints_its_track_fill_and_handle_from_its_look() {
        for theme in THEMES {
            let ctx = context(theme);
            let design = theme_of_egui(theme);
            let (_, shapes) = run(&ctx, Vec::new(), |ui| {
                let mut value = 1.0;
                volume_slider(ui, &mut value, 2.0, true, SliderLook::Dimmed);
            });
            let mut fills = Vec::new();
            let mut rings = Vec::new();
            for clipped in &shapes {
                match &clipped.shape {
                    Shape::Rect(rect) => fills.push(rect.fill),
                    Shape::Circle(circle) => rings.push((circle.fill, circle.stroke.color)),
                    _ => {}
                }
            }
            let look = SliderLook::Dimmed;
            assert!(fills.contains(&color(design, look.track())), "{theme:?}");
            assert!(fills.contains(&color(design, look.fill())), "{theme:?}");
            assert!(
                rings.contains(&(
                    color(design, look.handle_fill()),
                    color(design, look.handle_ring())
                )),
                "{theme:?}: {rings:?}"
            );
        }
    }

    #[test]
    fn the_caption_is_upper_case_and_letter_spaced() {
        let ctx = context(egui::Theme::Light);
        let (_, shapes) = run(&ctx, Vec::new(), |ui| {
            caption(ui, "Mic to call", None, true);
        });
        let mut text = None;
        let mut lines = 0;
        for clipped in &shapes {
            match &clipped.shape {
                Shape::Text(shape) => text = Some(shape.galley.clone()),
                Shape::LineSegment { .. } => lines += 1,
                _ => {}
            }
        }
        let galley = text.expect("the caption's text");
        assert_eq!(galley.text(), "MIC TO CALL");
        let format = &galley.job.sections[0].format;
        assert_eq!(format.font_id.size, tokens::CAPTION_SIZE);
        assert_eq!(format.extra_letter_spacing, tokens::CAPTION_LETTER_SPACING);
        assert_eq!(lines, 1, "the hairline");
    }

    /// A button's [`PaintedButton::width`] is the width it then takes.
    #[test]
    fn a_button_takes_the_width_it_announces() {
        let ctx = context(egui::Theme::Light);
        let buttons = || {
            [
                button(ButtonKind::Secondary, Some(Icon::Plus), "Add sound…"),
                button(
                    ButtonKind::SettingsSwitch { active: false },
                    None,
                    "Settings",
                ),
                play_button(false, "Play").min_width(56.0),
                cross_button("Remove"),
                cross_button("Remove").min_width(24.0),
            ]
        };
        let mut widths = Vec::new();
        let (records, _) = run(&ctx, Vec::new(), |ui| {
            widths.clear();
            for button in buttons() {
                widths.push(button.width(ui));
                ui.add(button);
            }
        });
        let taken: Vec<f32> = records.iter().map(|record| record.rect.width()).collect();
        assert_eq!(taken, widths);
        assert!(widths[2] >= 56.0);
        assert_eq!(widths[4], 24.0);
    }

    #[test]
    fn a_caption_suffix_follows_the_caption_as_written() {
        let ctx = context(egui::Theme::Light);
        let (_, shapes) = run(&ctx, Vec::new(), |ui| {
            caption(ui, "Mic to call", Some("off"), true);
        });
        let galley = shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                Shape::Text(shape) => Some(shape.galley.clone()),
                _ => None,
            })
            .expect("the caption's text");
        assert_eq!(galley.text(), "MIC TO CALLoff");
        let sections = &galley.job.sections;
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[1].leading_space, CAPTION_SUFFIX_GAP);
        assert_eq!(sections[1].format.font_id.size, tokens::SMALL_SIZE);
        assert_eq!(
            sections[1].format.color,
            color(Theme::Light, Token::TextMuted)
        );
    }
}
