//! The view's theme: the one place a design [`Token`] becomes an egui
//! colour ([`color`]), the egui visuals of each theme built from the
//! tokens ([`visuals_for`]), the type scale and spacing [`install`]ed by
//! `setup_context`, and the tooltip helpers ([`tip`], [`disabled_tip`])
//! every tooltip of the view goes through.

use egui::style::{ScrollStyle, Selection, TextCursorStyle, WidgetVisuals, Widgets};
use egui::{
    Color32, CornerRadius, FontId, Response, RichText, Shadow, Stroke, Style, TextStyle, Visuals,
};

use crate::window::layout::{COLUMN_GAP, CONTROL_HEIGHT, ITEM_GAP, SCROLL_GUTTER, SCROLL_THUMB};
use crate::window::style::{OUTLINE_WIDTH, STRONG_OUTLINE_WIDTH};
use crate::window::tokens::{self, Theme, Token};

/// The text style of block text and status lines.
pub const BLOCK_STYLE: &str = "block";

/// The text style of the upper-case section captions; their extra letter
/// spacing is [`tokens::CAPTION_LETTER_SPACING`].
pub const CAPTION_STYLE: &str = "caption";

/// The width of the text cursor, in points.
const CURSOR_WIDTH: f32 = 2.0;

/// The colour of `token` in `theme`: the only conversion from a design
/// token to an egui colour.
pub fn color(theme: Theme, token: Token) -> Color32 {
    let rgba = tokens::color(theme, token);
    Color32::from_rgba_unmultiplied(rgba.rgb.r, rgba.rgb.g, rgba.rgb.b, rgba.alpha)
}

/// The design theme of egui's `theme`.
pub fn theme_of(theme: egui::Theme) -> Theme {
    match theme {
        egui::Theme::Light => Theme::Light,
        egui::Theme::Dark => Theme::Dark,
    }
}

/// egui's theme of the design `theme`.
pub fn egui_theme(theme: Theme) -> egui::Theme {
    match theme {
        Theme::Light => egui::Theme::Light,
        Theme::Dark => egui::Theme::Dark,
    }
}

/// The design theme `ctx` shows now.
pub fn active_theme(ctx: &egui::Context) -> Theme {
    theme_of(ctx.theme())
}

/// One state of egui's widgets, from tokens.
fn widget(
    theme: Theme,
    bg_fill: Token,
    weak_bg_fill: Token,
    stroke: Token,
    fg: Token,
    fg_width: f32,
) -> WidgetVisuals {
    WidgetVisuals {
        bg_fill: color(theme, bg_fill),
        weak_bg_fill: color(theme, weak_bg_fill),
        bg_stroke: Stroke::new(OUTLINE_WIDTH, color(theme, stroke)),
        corner_radius: CornerRadius::same(tokens::BUTTON_RADIUS),
        fg_stroke: Stroke::new(fg_width, color(theme, fg)),
        expansion: 0.0,
    }
}

/// egui's widget states, from tokens: text and separators on the surface,
/// outlined controls on the surface that light up to surface-2, the accent
/// outline while pressed.
fn widgets_for(theme: Theme) -> Widgets {
    Widgets {
        noninteractive: widget(
            theme,
            Token::Surface,
            Token::Surface,
            Token::Border,
            Token::Text,
            OUTLINE_WIDTH,
        ),
        inactive: widget(
            theme,
            Token::Track,
            Token::Surface,
            Token::BorderStrong,
            Token::Text,
            OUTLINE_WIDTH,
        ),
        hovered: widget(
            theme,
            Token::Track,
            Token::Surface2,
            Token::BorderStrong,
            Token::Text,
            STRONG_OUTLINE_WIDTH,
        ),
        active: widget(
            theme,
            Token::Track,
            Token::Surface2,
            Token::Accent,
            Token::Text,
            STRONG_OUTLINE_WIDTH,
        ),
        open: widget(
            theme,
            Token::Surface2,
            Token::Surface2,
            Token::Border,
            Token::Text,
            OUTLINE_WIDTH,
        ),
    }
}

/// egui's visuals of `theme`, built from the tokens. The tooltip is
/// inverted: its frame (`window_fill`) is the text colour, with no stroke,
/// and [`tip`] draws its text in the background colour.
pub fn visuals_for(theme: Theme) -> Visuals {
    let base = match theme {
        Theme::Light => Visuals::light(),
        Theme::Dark => Visuals::dark(),
    };
    let c = |token| color(theme, token);
    Visuals {
        widgets: widgets_for(theme),
        selection: Selection {
            bg_fill: c(Token::AccentSoft),
            stroke: Stroke::new(OUTLINE_WIDTH, c(Token::Accent)),
        },
        hyperlink_color: c(Token::AccentText),
        weak_text_color: Some(c(Token::TextMuted)),
        faint_bg_color: c(Token::Surface2),
        extreme_bg_color: c(Token::Surface),
        text_edit_bg_color: Some(c(Token::Surface)),
        code_bg_color: c(Token::Surface2),
        warn_fg_color: c(Token::Warn),
        error_fg_color: c(Token::Danger),
        window_fill: c(Token::Text),
        window_stroke: Stroke::NONE,
        window_shadow: Shadow::NONE,
        menu_corner_radius: CornerRadius::same(tokens::TOOLTIP_RADIUS),
        panel_fill: c(Token::Bg),
        popup_shadow: Shadow {
            offset: tokens::SHADOW_OFFSET,
            blur: tokens::SHADOW_BLUR,
            spread: 0,
            color: c(Token::Shadow),
        },
        text_cursor: TextCursorStyle {
            stroke: Stroke::new(CURSOR_WIDTH, c(Token::Accent)),
            ..base.text_cursor.clone()
        },
        slider_trailing_fill: false,
        ..base
    }
}

/// The type scale: egui's text styles and the view's own named ones.
pub fn text_styles() -> [(TextStyle, FontId); 7] {
    [
        (TextStyle::Heading, FontId::proportional(tokens::TITLE_SIZE)),
        (TextStyle::Body, FontId::proportional(tokens::BODY_SIZE)),
        (TextStyle::Button, FontId::proportional(tokens::BODY_SIZE)),
        (TextStyle::Monospace, FontId::monospace(tokens::MONO_SIZE)),
        (TextStyle::Small, FontId::proportional(tokens::SMALL_SIZE)),
        (
            TextStyle::Name(BLOCK_STYLE.into()),
            FontId::proportional(tokens::BLOCK_SIZE),
        ),
        (
            TextStyle::Name(CAPTION_STYLE.into()),
            FontId::proportional(tokens::CAPTION_SIZE),
        ),
    ]
}

/// The scroll bars: a thumb [`SCROLL_THUMB`] wide floating in the middle
/// of the [`SCROLL_GUTTER`] the list keeps free on its right, shown
/// whenever there is something to scroll.
pub fn scroll_style() -> ScrollStyle {
    let margin = (SCROLL_GUTTER - SCROLL_THUMB) / 2.0;
    ScrollStyle {
        floating: true,
        bar_width: SCROLL_THUMB,
        floating_width: SCROLL_THUMB,
        floating_allocated_width: 0.0,
        bar_inner_margin: margin,
        bar_outer_margin: margin,
        foreground_color: false,
        dormant_background_opacity: 0.0,
        active_background_opacity: 0.0,
        interact_background_opacity: 0.0,
        dormant_handle_opacity: 1.0,
        active_handle_opacity: 1.0,
        interact_handle_opacity: 1.0,
        ..ScrollStyle::floating()
    }
}

/// Installs the type scale and the spacing into `style`.
fn install(style: &mut Style) {
    style.spacing.item_spacing = egui::Vec2::new(COLUMN_GAP, ITEM_GAP);
    style.spacing.button_padding = egui::Vec2::new(8.0, 4.0);
    style.spacing.interact_size.y = CONTROL_HEIGHT;
    style.spacing.scroll = scroll_style();
    for (name, font) in text_styles() {
        style.text_styles.insert(name, font);
    }
}

/// Sets up `ctx`'s look for both themes; egui picks one after the system's.
pub fn setup(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::System);
    for theme in Theme::ALL {
        ctx.set_visuals_of(egui_theme(theme), visuals_for(theme));
        ctx.style_mut_of(egui_theme(theme), install);
    }
}

/// A tooltip's text: small, in the background colour, on the inverted
/// frame.
fn tip_text(theme: Theme, text: &str) -> RichText {
    RichText::new(text)
        .size(tokens::SMALL_SIZE)
        .color(color(theme, Token::Bg))
}

/// Shows `text` as `response`'s tooltip while it is hovered and enabled.
pub fn tip(response: Response, text: &str) -> Response {
    let text = tip_text(active_theme(&response.ctx), text);
    response.on_hover_text(text)
}

/// Shows `text` as `response`'s tooltip while it is hovered and disabled.
pub fn disabled_tip(response: Response, text: &str) -> Response {
    let text = tip_text(active_theme(&response.ctx), text);
    response.on_disabled_hover_text(text)
}

/// [`tip`] and [`disabled_tip`] as methods, so they chain like egui's own.
pub trait Tips {
    /// [`tip`].
    fn tip(self, text: &str) -> Self;
    /// [`disabled_tip`].
    fn disabled_tip(self, text: &str) -> Self;
}

impl Tips for Response {
    fn tip(self, text: &str) -> Self {
        tip(self, text)
    }

    fn disabled_tip(self, text: &str) -> Self {
        disabled_tip(self, text)
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use egui::epaint::Shape;
    use egui::{CentralPanel, Event, Pos2, RawInput, Rect};

    use super::*;

    /// A context after `setup_context`, showing `theme`.
    fn context(theme: Theme) -> egui::Context {
        let ctx = egui::Context::default();
        crate::window::view::setup_context(&ctx);
        ctx.set_theme(egui_theme(theme));
        ctx
    }

    #[test]
    fn every_token_converts_to_its_table_colour() {
        for theme in Theme::ALL {
            for token in Token::ALL {
                let want = tokens::color(theme, token);
                let got = color(theme, token);
                assert_eq!(
                    got.to_srgba_unmultiplied(),
                    [want.rgb.r, want.rgb.g, want.rgb.b, want.alpha],
                    "{token:?} in {theme:?}"
                );
            }
        }
        assert_eq!(color(Theme::Light, Token::Shadow).a(), tokens::SHADOW_ALPHA);
    }

    #[test]
    fn themes_map_both_ways() {
        for theme in Theme::ALL {
            assert_eq!(theme_of(egui_theme(theme)), theme);
        }
        assert_eq!(theme_of(egui::Theme::Light), Theme::Light);
        assert_eq!(theme_of(egui::Theme::Dark), Theme::Dark);
    }

    #[test]
    fn the_installed_visuals_are_the_tokens() {
        for theme in Theme::ALL {
            let ctx = context(theme);
            assert_eq!(active_theme(&ctx), theme);
            let style = ctx.style_of(egui_theme(theme));
            let v = &style.visuals;
            assert_eq!(*v, visuals_for(theme), "{theme:?}");
            assert_eq!(ctx.global_style().visuals, visuals_for(theme));
            let c = |token| color(theme, token);
            assert_eq!(v.dark_mode, theme == Theme::Dark);
            assert_eq!(v.panel_fill, c(Token::Bg));
            assert_eq!(v.window_fill, c(Token::Text));
            assert_eq!(v.window_stroke, Stroke::NONE);
            assert_eq!(v.popup_shadow.color, c(Token::Shadow));
            assert_eq!(v.popup_shadow.offset, [0, 2]);
            assert_eq!(v.popup_shadow.blur, 8);
            assert_eq!(v.popup_shadow.spread, 0);
            assert_eq!(v.menu_corner_radius, CornerRadius::same(6));
            assert_eq!(v.extreme_bg_color, c(Token::Surface));
            assert_eq!(v.text_edit_bg_color, Some(c(Token::Surface)));
            assert_eq!(v.faint_bg_color, c(Token::Surface2));
            assert_eq!(v.code_bg_color, c(Token::Surface2));
            assert_eq!(v.selection.bg_fill, c(Token::AccentSoft));
            assert_eq!(v.selection.stroke.color, c(Token::Accent));
            assert_eq!(v.hyperlink_color, c(Token::AccentText));
            assert_eq!(v.warn_fg_color, c(Token::Warn));
            assert_eq!(v.error_fg_color, c(Token::Danger));
            assert_eq!(v.text_color(), c(Token::Text));
            assert_eq!(v.weak_text_color(), c(Token::TextMuted));
            assert_eq!(v.text_cursor.stroke.color, c(Token::Accent));
            assert!(!v.slider_trailing_fill);

            let w = &v.widgets;
            let states = [
                (
                    &w.noninteractive,
                    Token::Surface,
                    Token::Surface,
                    Token::Border,
                ),
                (
                    &w.inactive,
                    Token::Track,
                    Token::Surface,
                    Token::BorderStrong,
                ),
                (
                    &w.hovered,
                    Token::Track,
                    Token::Surface2,
                    Token::BorderStrong,
                ),
                (&w.active, Token::Track, Token::Surface2, Token::Accent),
                (&w.open, Token::Surface2, Token::Surface2, Token::Border),
            ];
            for (state, bg, weak, stroke) in states {
                assert_eq!(state.bg_fill, c(bg));
                assert_eq!(state.weak_bg_fill, c(weak));
                assert_eq!(state.bg_stroke.color, c(stroke));
                assert_eq!(state.fg_stroke.color, c(Token::Text));
                assert_eq!(state.text_color(), c(Token::Text));
                assert_eq!(
                    state.corner_radius,
                    CornerRadius::same(tokens::BUTTON_RADIUS)
                );
                assert_eq!(state.expansion, 0.0);
            }
        }
    }

    #[test]
    fn the_type_scale_and_spacing_are_installed_in_both_themes() {
        for theme in Theme::ALL {
            let ctx = context(theme);
            let style = ctx.style_of(egui_theme(theme));
            let size = |name: TextStyle| style.text_styles.get(&name).map(|font| font.size);
            assert_eq!(size(TextStyle::Heading), Some(20.0));
            assert_eq!(size(TextStyle::Body), Some(14.0));
            assert_eq!(size(TextStyle::Button), Some(14.0));
            assert_eq!(size(TextStyle::Small), Some(12.0));
            assert_eq!(size(TextStyle::Name(BLOCK_STYLE.into())), Some(13.0));
            assert_eq!(size(TextStyle::Name(CAPTION_STYLE.into())), Some(11.0));
            let mono = style.text_styles.get(&TextStyle::Monospace);
            assert_eq!(mono, Some(&FontId::monospace(12.5)));
            assert_eq!(style.spacing.item_spacing, egui::Vec2::new(8.0, 6.0));
            assert_eq!(style.spacing.interact_size.y, CONTROL_HEIGHT);
            let scroll = &style.spacing.scroll;
            assert_eq!(scroll.bar_width, 4.0);
            assert_eq!(scroll.floating_width, 4.0);
            assert_eq!(
                scroll.bar_inner_margin + scroll.bar_width + scroll.bar_outer_margin,
                SCROLL_GUTTER
            );
            assert_eq!(scroll.floating_allocated_width, 0.0);
        }
        let ctx = egui::Context::default();
        crate::window::view::setup_context(&ctx);
        assert_eq!(
            ctx.options(|o| o.theme_preference),
            egui::ThemePreference::System
        );
    }

    #[test]
    fn a_tooltip_is_small_text_in_the_background_colour() {
        for theme in Theme::ALL {
            let text = tip_text(theme, "Hello");
            assert_eq!(text.text(), "Hello");
            assert_eq!(text.color_override(), Some(color(theme, Token::Bg)));
        }
    }

    /// The fills of rects and the colours of text a pass painted.
    fn painted(output: &egui::FullOutput) -> (Vec<Color32>, Vec<Color32>) {
        let (mut fills, mut texts) = (Vec::new(), Vec::new());
        let mut shapes: Vec<&Shape> = output.shapes.iter().map(|c| &c.shape).collect();
        while let Some(shape) = shapes.pop() {
            match shape {
                Shape::Vec(inner) => shapes.extend(inner.iter()),
                Shape::Rect(rect) => fills.push(rect.fill),
                Shape::Text(text) => {
                    texts.extend(text.galley.job.sections.iter().map(|s| s.format.color));
                }
                _ => {}
            }
        }
        (fills, texts)
    }

    /// Hovers a button with `tip`, or a disabled one with `disabled_tip`,
    /// past the tooltip delay, and returns what the last pass painted.
    fn hovered_tooltip(theme: Theme, enabled: bool) -> (Vec<Color32>, Vec<Color32>) {
        let ctx = context(theme);
        let screen = Rect::from_min_size(Pos2::ZERO, egui::Vec2::new(400.0, 300.0));
        let mut button = Rect::NOTHING;
        let mut last = (Vec::new(), Vec::new());
        for (step, time) in [0.0, 0.1, 1.0, 1.5, 2.0, 2.5, 3.0].into_iter().enumerate() {
            let mut input = RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                ..Default::default()
            };
            if step == 1 {
                input.events.push(Event::PointerMoved(button.center()));
            }
            let output = ctx.run_ui(input, |ui| {
                CentralPanel::default().show(ui, |ui| {
                    let response = ui.add_enabled(enabled, egui::Button::new("Target"));
                    button = response.rect;
                    if enabled {
                        response.tip("Tip text");
                    } else {
                        response.disabled_tip("Tip text");
                    }
                });
            });
            last = painted(&output);
            output.drop_without_applying_deltas();
        }
        last
    }

    #[test]
    fn tooltips_draw_background_text_on_the_inverted_frame() {
        for theme in Theme::ALL {
            for enabled in [true, false] {
                let (fills, texts) = hovered_tooltip(theme, enabled);
                assert!(
                    fills.contains(&color(theme, Token::Text)),
                    "{theme:?} enabled {enabled}: the tooltip frame is the text colour: {fills:?} {texts:?}"
                );
                assert!(
                    texts.contains(&color(theme, Token::Bg)),
                    "{theme:?} enabled {enabled}: the tooltip text is the bg colour"
                );
            }
        }
    }

    /// The source of `path` without its test module and line comments.
    fn shipped_source(path: &Path) -> String {
        let text = std::fs::read_to_string(path).unwrap();
        let code = match text.find("#[cfg(test)]\nmod tests") {
            Some(at) => &text[..at],
            None => &text[..],
        };
        code.lines()
            .map(|line| line.split("//").next().unwrap_or_default())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// `source` without the body of `theme::color`, the one conversion.
    fn without_the_conversion(source: &str) -> String {
        let start = source.find("pub fn color(").unwrap();
        let end = start + source[start..].find("\n}").unwrap();
        format!("{}{}", &source[..start], &source[end..])
    }

    /// The colour literals in `source`: constructors, hex literals and
    /// named `Color32` constants other than `TRANSPARENT` and
    /// `PLACEHOLDER`.
    fn colour_literals(source: &str) -> Vec<String> {
        let mut found = Vec::new();
        for needle in [
            "Color32::from_",
            "from_rgb",
            "from_rgba",
            "from_gray",
            "from_black_alpha",
            "from_white_alpha",
            "from_additive_luminance",
            "from_hex",
            "Rgba::from",
            "hex_color!",
        ] {
            if source.contains(needle) {
                found.push(needle.to_owned());
            }
        }
        let bytes = source.as_bytes();
        for (at, _) in source.match_indices("Color32::") {
            let rest = &source[at + "Color32::".len()..];
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            let constant = name.chars().next().is_some_and(|c| c.is_ascii_uppercase());
            if constant && name != "TRANSPARENT" && name != "PLACEHOLDER" {
                found.push(format!("Color32::{name}"));
            }
        }
        for (at, _) in source.match_indices("0x").chain(source.match_indices('#')) {
            let start = if bytes[at] == b'#' { at + 1 } else { at + 2 };
            let digits = source[start..]
                .chars()
                .take_while(|c| c.is_ascii_hexdigit() || *c == '_')
                .filter(|c| *c != '_')
                .count();
            if digits >= 6 {
                found.push(source[at..start + digits].to_owned());
            }
        }
        found
    }

    fn window_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/window")
    }

    #[test]
    fn the_scan_finds_colour_literals() {
        for bad in [
            "Color32::from_rgb(1, 2, 3)",
            "Color32::from_gray(9)",
            "Color32::from_rgba_unmultiplied(1, 2, 3, 4)",
            "egui::Rgba::from(fill)",
            "Color32::RED",
            "let x = 0x3651D4;",
            "\"#3651D4\"",
        ] {
            assert!(!colour_literals(bad).is_empty(), "{bad}");
        }
        for fine in [
            "Color32::TRANSPARENT",
            "Color32::PLACEHOLDER",
            "theme::color(theme, Token::Bg)",
            "let x = 0x10;",
        ] {
            assert_eq!(colour_literals(fine), Vec::<String>::new(), "{fine}");
        }
    }

    #[test]
    fn no_colour_literal_outside_the_conversion() {
        let mut files = vec![window_dir().join("painter.rs")];
        for entry in std::fs::read_dir(window_dir().join("view")).unwrap() {
            let path = entry.unwrap().path();
            let rust = path.extension().is_some_and(|e| e == "rs");
            let tests = path.file_stem().is_some_and(|s| s == "tests");
            if rust && !tests {
                files.push(path);
            }
        }
        assert!(files.len() >= 3, "{files:?}");
        for path in files {
            let mut source = shipped_source(&path);
            if path.file_name().is_some_and(|n| n == "theme.rs") {
                source = without_the_conversion(&source);
                assert!(!source.contains("from_rgba_unmultiplied"));
            }
            assert_eq!(
                colour_literals(&source),
                Vec::<String>::new(),
                "{}",
                path.display()
            );
        }
    }

    #[test]
    fn the_painter_clears_with_the_bg_token() {
        let source = shipped_source(&window_dir().join("painter.rs"));
        assert!(
            source.contains("tokens::clear_color("),
            "clears through clear_color"
        );
        assert!(source.contains("Token::Bg"), "with the bg token");
        assert!(source.contains("active_theme("), "of the active theme");
        assert!(!source.contains("panel_fill"), "no longer the panel fill");
    }
}
