//! The main window's design tokens: the colours of the light and the dark
//! theme, the type scale, the radii and the tooltip's shadow. Plain data
//! with no UI types, so it is tested on every OS without a context; the
//! view turns a token into its own colour type in exactly one place.

/// An opaque sRGB colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// The opaque [`Rgba`] of this colour.
    pub const fn opaque(self) -> Rgba {
        Rgba {
            rgb: self,
            alpha: u8::MAX,
        }
    }
}

/// An sRGB colour with a straight (not premultiplied) alpha: only the
/// shadow is not opaque.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub rgb: Rgb,
    pub alpha: u8,
}

/// The two themes the window follows, after the system's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Theme {
    Light,
    Dark,
}

impl Theme {
    pub const ALL: [Theme; 2] = [Theme::Light, Theme::Dark];
}

/// One row of the colour table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Token {
    Bg,
    Surface,
    Surface2,
    Border,
    BorderStrong,
    Track,
    Text,
    TextMuted,
    /// Only for disabled content.
    TextFaint,
    Accent,
    AccentHover,
    AccentText,
    AccentSoft,
    OnAccent,
    Success,
    SuccessDot,
    SuccessSoft,
    Warn,
    WarnSoft,
    Danger,
    DangerSoft,
    /// The tooltip's shadow, black at 18 %.
    Shadow,
}

impl Token {
    #[cfg(test)]
    pub const ALL: [Token; 22] = [
        Token::Bg,
        Token::Surface,
        Token::Surface2,
        Token::Border,
        Token::BorderStrong,
        Token::Track,
        Token::Text,
        Token::TextMuted,
        Token::TextFaint,
        Token::Accent,
        Token::AccentHover,
        Token::AccentText,
        Token::AccentSoft,
        Token::OnAccent,
        Token::Success,
        Token::SuccessDot,
        Token::SuccessSoft,
        Token::Warn,
        Token::WarnSoft,
        Token::Danger,
        Token::DangerSoft,
        Token::Shadow,
    ];
}

/// The shadow's alpha: 18 % of 255, rounded.
pub const SHADOW_ALPHA: u8 = 46;

const fn hex(value: u32) -> Rgba {
    Rgb::new((value >> 16) as u8, (value >> 8) as u8, value as u8).opaque()
}

/// The colour of `token` in `theme`: the design's table, light then dark.
pub const fn color(theme: Theme, token: Token) -> Rgba {
    let (light, dark) = match token {
        Token::Bg => (0xF4F5F8, 0x15171C),
        Token::Surface => (0xFFFFFF, 0x1D2027),
        Token::Surface2 => (0xECEEF3, 0x262A33),
        Token::Border => (0xDCE0E8, 0x2E333D),
        Token::BorderStrong => (0xB9C0CC, 0x454C59),
        Token::Track => (0xD6DBE4, 0x363C47),
        Token::Text => (0x1A1E26, 0xE8EBF1),
        Token::TextMuted => (0x555E6E, 0xA3ABB9),
        Token::TextFaint => (0x8B93A2, 0x6A7282),
        Token::Accent => (0x3651D4, 0x4B66E3),
        Token::AccentHover => (0x2A42B5, 0x3F59D6),
        Token::AccentText => (0x3149C4, 0x9AABFF),
        Token::AccentSoft => (0xE7EBFC, 0x232A47),
        Token::OnAccent => (0xFFFFFF, 0xFFFFFF),
        Token::Success => (0x1F7A3A, 0x4CC765),
        Token::SuccessDot => (0x2EA043, 0x3FB950),
        Token::SuccessSoft => (0xE4F4E8, 0x1B2F22),
        Token::Warn => (0x8A5A00, 0xE0AE3C),
        Token::WarnSoft => (0xFFF4D9, 0x33290F),
        Token::Danger => (0xB8312B, 0xF2756E),
        Token::DangerSoft => (0xFCEBEA, 0x3A1E1F),
        Token::Shadow => {
            return Rgba {
                rgb: Rgb::new(0, 0, 0),
                alpha: SHADOW_ALPHA,
            };
        }
    };
    match theme {
        Theme::Light => hex(light),
        Theme::Dark => hex(dark),
    }
}

// The type scale, in points. One weight only: hierarchy comes from size
// and colour.

/// The window title.
pub const TITLE_SIZE: f32 = 20.0;
/// Body text, labels and buttons.
pub const BODY_SIZE: f32 = 14.0;
/// Block text and status lines.
pub const BLOCK_SIZE: f32 = 13.0;
/// Problem lines and tooltips.
pub const SMALL_SIZE: f32 = 12.0;
/// Section captions, upper case.
pub const CAPTION_SIZE: f32 = 11.0;
/// The captions' extra letter spacing.
pub const CAPTION_LETTER_SPACING: f32 = 0.8;
/// Hotkey labels, percent readouts, the mic report and the broken config's
/// error text and path.
pub const MONO_SIZE: f32 = 12.5;

// The corner radii, in points.

pub const CHECKBOX_RADIUS: u8 = 4;
/// Text fields, Play and the hotkey fields.
pub const FIELD_RADIUS: u8 = 5;
pub const BUTTON_RADIUS: u8 = 6;
/// Cards, notices and the report.
pub const CARD_RADIUS: u8 = 8;
/// The mic chip, a pill.
pub const CHIP_RADIUS: u8 = 12;
pub const TOOLTIP_RADIUS: u8 = 6;

/// The tooltip's shadow offset (x, y), the only shadow, in the `Shadow`
/// token.
pub const SHADOW_OFFSET: [i8; 2] = [0, 2];
/// The tooltip's shadow blur.
pub const SHADOW_BLUR: u8 = 8;

/// The WCAG relative luminance of an sRGB colour.
#[cfg(test)]
pub fn relative_luminance(color: Rgb) -> f64 {
    fn linear(channel: u8) -> f64 {
        let c = f64::from(channel) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
}

/// The WCAG contrast ratio of two colours, from 1 to 21, in either order.
#[cfg(test)]
pub fn contrast_ratio(a: Rgb, b: Rgb) -> f64 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    let (light, dark) = if la >= lb { (la, lb) } else { (lb, la) };
    (light + 0.05) / (dark + 0.05)
}

/// The components the painter's GL clear needs to show `color` exactly:
/// the sRGB values over 255, not linearised (a linear conversion, such as
/// egui's `Rgba::from`, would clear darker than the token), alpha 1.
pub fn clear_color(color: Rgb) -> [f32; 4] {
    [
        f32::from(color.r) / 255.0,
        f32::from(color.g) / 255.0,
        f32::from(color.b) / 255.0,
        1.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The design's table, written out independently of `color`.
    const TABLE: [(Token, &str, &str); 21] = [
        (Token::Bg, "#F4F5F8", "#15171C"),
        (Token::Surface, "#FFFFFF", "#1D2027"),
        (Token::Surface2, "#ECEEF3", "#262A33"),
        (Token::Border, "#DCE0E8", "#2E333D"),
        (Token::BorderStrong, "#B9C0CC", "#454C59"),
        (Token::Track, "#D6DBE4", "#363C47"),
        (Token::Text, "#1A1E26", "#E8EBF1"),
        (Token::TextMuted, "#555E6E", "#A3ABB9"),
        (Token::TextFaint, "#8B93A2", "#6A7282"),
        (Token::Accent, "#3651D4", "#4B66E3"),
        (Token::AccentHover, "#2A42B5", "#3F59D6"),
        (Token::AccentText, "#3149C4", "#9AABFF"),
        (Token::AccentSoft, "#E7EBFC", "#232A47"),
        (Token::OnAccent, "#FFFFFF", "#FFFFFF"),
        (Token::Success, "#1F7A3A", "#4CC765"),
        (Token::SuccessDot, "#2EA043", "#3FB950"),
        (Token::SuccessSoft, "#E4F4E8", "#1B2F22"),
        (Token::Warn, "#8A5A00", "#E0AE3C"),
        (Token::WarnSoft, "#FFF4D9", "#33290F"),
        (Token::Danger, "#B8312B", "#F2756E"),
        (Token::DangerSoft, "#FCEBEA", "#3A1E1F"),
    ];

    fn text_of(color: Rgba) -> String {
        assert_eq!(color.alpha, u8::MAX, "an opaque token");
        format!("#{:02X}{:02X}{:02X}", color.rgb.r, color.rgb.g, color.rgb.b)
    }

    fn rgb(theme: Theme, token: Token) -> Rgb {
        color(theme, token).rgb
    }

    #[test]
    fn the_table_holds_every_token_in_both_themes() {
        for (token, light, dark) in TABLE {
            assert_eq!(text_of(color(Theme::Light, token)), light, "{token:?}");
            assert_eq!(text_of(color(Theme::Dark, token)), dark, "{token:?}");
        }
        for theme in Theme::ALL {
            assert_eq!(
                color(theme, Token::Shadow),
                Rgba {
                    rgb: Rgb::new(0, 0, 0),
                    alpha: SHADOW_ALPHA,
                }
            );
        }
        // Black at 18 %.
        assert_eq!(SHADOW_ALPHA, (0.18_f64 * 255.0).round() as u8);
        // The table and `Shadow` cover `Token::ALL`, each token once.
        let mut listed: Vec<Token> = TABLE.iter().map(|row| row.0).collect();
        listed.push(Token::Shadow);
        assert_eq!(listed, Token::ALL.to_vec());
    }

    #[test]
    fn the_design_pairs_reach_wcag_aa_in_both_themes() {
        use Token::*;
        let mut pairs = Vec::new();
        for fg in [Text, TextMuted, AccentText, Success, Warn, Danger] {
            pairs.push((fg, Bg));
            pairs.push((fg, Surface));
        }
        pairs.extend([
            (Text, Surface2),
            (TextMuted, Surface2),
            (OnAccent, Accent),
            (OnAccent, AccentHover),
            (Success, SuccessSoft),
            (Warn, WarnSoft),
            (Danger, DangerSoft),
            (AccentText, AccentSoft),
            // The message bar's text and a blank name field's text.
            (Text, DangerSoft),
            // The playing row: its name, a "None" hotkey field and the
            // lines under it.
            (Text, AccentSoft),
            (TextMuted, AccentSoft),
            (Danger, AccentSoft),
            (Warn, AccentSoft),
            // The inverted tooltip: `bg` text on a `text` fill.
            (Bg, Text),
        ]);
        for theme in Theme::ALL {
            for &(fg, bg) in &pairs {
                let ratio = contrast_ratio(rgb(theme, fg), rgb(theme, bg));
                assert!(ratio >= 4.5, "{theme:?}: {fg:?} on {bg:?} is {ratio:.2}:1");
            }
        }
    }

    #[test]
    fn the_contrast_ratio_follows_wcag() {
        let black = Rgb::new(0, 0, 0);
        let white = Rgb::new(255, 255, 255);
        assert!((contrast_ratio(black, white) - 21.0).abs() < 1e-9);
        assert!((contrast_ratio(white, black) - 21.0).abs() < 1e-9);
        assert!((contrast_ratio(white, white) - 1.0).abs() < 1e-9);
        // The linear segment below 0.04045 and the curve above it.
        assert!((relative_luminance(Rgb::new(10, 10, 10)) - 10.0 / 255.0 / 12.92).abs() < 1e-12);
        let grey = relative_luminance(Rgb::new(119, 119, 119));
        assert!((grey - 0.184).abs() < 0.001, "{grey}");
        // #777 on white is the well-known 4.48:1, just under AA.
        let ratio = contrast_ratio(Rgb::new(119, 119, 119), white);
        assert!((ratio - 4.48).abs() < 0.01, "{ratio}");
        // The channel weights.
        assert!((relative_luminance(Rgb::new(255, 0, 0)) - 0.2126).abs() < 1e-9);
        assert!((relative_luminance(Rgb::new(0, 255, 0)) - 0.7152).abs() < 1e-9);
        assert!((relative_luminance(Rgb::new(0, 0, 255)) - 0.0722).abs() < 1e-9);
    }

    #[test]
    fn the_clear_colour_of_bg_is_its_components_over_255() {
        assert_eq!(
            clear_color(rgb(Theme::Light, Token::Bg)),
            [244.0 / 255.0, 245.0 / 255.0, 248.0 / 255.0, 1.0]
        );
        assert_eq!(
            clear_color(rgb(Theme::Dark, Token::Bg)),
            [21.0 / 255.0, 23.0 / 255.0, 28.0 / 255.0, 1.0]
        );
        assert_eq!(clear_color(Rgb::new(0, 0, 0)), [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(clear_color(Rgb::new(255, 255, 255)), [1.0; 4]);
    }

    #[test]
    fn the_scale_and_the_radii_are_the_designs() {
        assert_eq!(
            [
                TITLE_SIZE,
                BODY_SIZE,
                BLOCK_SIZE,
                SMALL_SIZE,
                CAPTION_SIZE,
                MONO_SIZE
            ],
            [20.0, 14.0, 13.0, 12.0, 11.0, 12.5]
        );
        assert_eq!(CAPTION_LETTER_SPACING, 0.8);
        assert_eq!(
            [
                CHECKBOX_RADIUS,
                FIELD_RADIUS,
                BUTTON_RADIUS,
                CARD_RADIUS,
                CHIP_RADIUS,
                TOOLTIP_RADIUS
            ],
            [4, 5, 6, 8, 12, 6]
        );
        assert_eq!(SHADOW_OFFSET, [0, 2]);
        assert_eq!(SHADOW_BLUR, 8);
    }
}
