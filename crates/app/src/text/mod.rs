//! The UI texts, one compile-time catalogue in both languages. Pure.
//!
//! Each entry of [`Text`] is declared once, in `entries.rs`, through the
//! [`catalogue!`] macro: its typed fields, each with one distinguishable
//! sample value, how it is painted, and its English and Russian rendering.
//! From that one declaration the macro generates the enum,
//! [`Text::render`] and, in tests, the walkable sample set, so a text
//! cannot exist in one language only.
//!
//! Logs and the CLI never render through the catalogue in the UI
//! language: they keep today's English (`Display`, or `render(Lang::En)`).

use babound_engine::{BackendDetail, BuildError, BuildErrorKind, DeviceName};

use crate::lang::Lang;

/// Declares the catalogue: one `Text` enum, its `render`, and the test-only
/// `samples` and `values`.
///
/// Each entry reads
///
/// ```text
/// /// Doc.
/// Variant { field: Type = sample, … } => Painting {
///     reorder: true,          // optional: Russian may reorder the values
///     en: <expr over the fields>,
///     ru: <expr over the fields>,
/// }
/// ```
///
/// where the field list is optional, `Painting` is a [`Paint`] variant and
/// each rendering is a `&str` or `String` expression. A field is shown
/// through [`TextValue::value`] in that rendering's language.
macro_rules! catalogue {
    ($(
        $(#[$meta:meta])*
        $variant:ident $({ $($field:ident : $ty:ty = $sample:expr),* $(,)? })? => $paint:ident {
            $(reorder: $reorder:literal,)?
            en: $en:expr,
            ru: $ru:expr $(,)?
        }
    )*) => {
        /// A UI text, kept typed until it is shown and rendered then in the
        /// language passed to [`Text::render`].
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum Text {
            $(
                $(#[$meta])*
                $variant $({ $($field: $ty),* })?,
            )*
        }

        impl Text {
            /// The text in `lang`.
            pub fn render(&self, lang: $crate::lang::Lang) -> String {
                match self {
                    $(
                        Text::$variant $({ $($field),* })? => match lang {
                            $crate::lang::Lang::En => String::from($en),
                            $crate::lang::Lang::Ru => String::from($ru),
                        },
                    )*
                }
            }

            /// One sample of every entry, in declaration order.
            #[cfg(test)]
            pub fn samples() -> Vec<$crate::text::Sample> {
                vec![$(
                    $crate::text::Sample {
                        name: stringify!($variant),
                        text: Text::$variant $({ $($field: $sample),* })?,
                        paint: $crate::text::Paint::$paint,
                        reorder: false $(|| $reorder)?,
                    },
                )*]
            }

            /// Each field's rendering in `lang`, in declaration order.
            #[cfg(test)]
            pub fn values(&self, lang: $crate::lang::Lang) -> Vec<String> {
                match self {
                    $(
                        Text::$variant $({ $($field),* })? => {
                            vec![$($($crate::text::TextValue::value($field, lang)),*)?]
                        }
                    )*
                }
            }
        }
    };
}

mod entries;

pub use entries::Text;

/// How a typed value inside a text is shown in a language.
pub trait TextValue {
    fn value(&self, lang: Lang) -> String;
}

/// A name or other text from outside the app (a device's name), shown as
/// it is.
impl TextValue for String {
    fn value(&self, _lang: Lang) -> String {
        self.clone()
    }
}

/// A count or an index, in digits.
impl TextValue for usize {
    fn value(&self, _lang: Lang) -> String {
        self.to_string()
    }
}

/// A nested catalogue text, rendered in the same language.
impl TextValue for Box<Text> {
    fn value(&self, lang: Lang) -> String {
        self.render(lang)
    }
}

/// A device's name as the backend gives it, shown as it is; a device
/// without one in the language's words.
impl TextValue for DeviceName {
    fn value(&self, lang: Lang) -> String {
        match self {
            DeviceName::Named(name) => name.clone(),
            DeviceName::Unknown => Text::UnknownDevice.render(lang),
        }
    }
}

/// The audio backend's message, shown as it is; no host in the language's
/// words.
impl TextValue for BackendDetail {
    fn value(&self, lang: Lang) -> String {
        match self {
            BackendDetail::Message(message) => message.clone(),
            BackendDetail::NoHost => Text::BackendNoHost.render(lang),
        }
    }
}

/// Why a capture failed to build, as a short reason.
impl TextValue for BuildErrorKind {
    fn value(&self, lang: Lang) -> String {
        crate::actions::capture_unavailable_reason(*self).render(lang)
    }
}

/// A stream build failure as a UI text: the engine's own words in the
/// language, the pattern, the format and the backend's message as they are.
/// Its English rendering is the error's `Display`.
pub fn build_error_text(err: &BuildError) -> Text {
    match err {
        BuildError::NoDevice => Text::BuildNoDevice,
        BuildError::DeviceNotFound(pattern) => Text::BuildDeviceNotFound {
            pattern: pattern.clone(),
        },
        BuildError::FeedbackExcluded(name) => Text::BuildFeedbackExcluded { name: name.clone() },
        BuildError::UnsupportedFormat(format) => Text::BuildUnsupportedFormat {
            format: format.clone(),
        },
        BuildError::Backend(detail) => Text::BuildBackend {
            detail: detail.clone(),
        },
    }
}

/// How an entry is painted, for the font coverage test.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paint {
    /// In the proportional family, as written.
    Proportional,
    /// In the proportional family, upper-cased (the captions).
    #[allow(dead_code)]
    Caption,
    /// In the monospace family.
    Monospace,
    /// Never painted by egui (the tray, the OS's own dialogs).
    NotPainted,
}

/// One sample of an entry.
#[cfg(test)]
#[derive(Debug, Clone)]
pub struct Sample {
    /// The entry's variant name.
    pub name: &'static str,
    pub text: Text,
    pub paint: Paint,
    /// Whether the Russian rendering may show the values in another order.
    pub reorder: bool,
}

/// The entries whose Russian rendering may equal the English one: product
/// names, symbols and numbers.
#[cfg(test)]
pub const SAME_IN_BOTH: &[&str] = &[];

/// Checks one entry's pair of renderings, given each field's rendering in
/// each language (`values_en`, `values_ru`). It fails on an empty Russian
/// rendering, a value either rendering leaves out, two values the Russian
/// rendering shows out of the English order (unless `reorder_allowed`) and
/// a Russian rendering equal to the English one (unless `same_allowed`).
#[cfg(test)]
pub fn check_pair(
    en: &str,
    ru: &str,
    values_en: &[String],
    values_ru: &[String],
    reorder_allowed: bool,
    same_allowed: bool,
) -> Result<(), String> {
    if ru.trim().is_empty() {
        return Err("the Russian rendering is empty".to_owned());
    }
    if !same_allowed && ru == en {
        return Err(format!(
            "the Russian rendering equals the English one: {en:?}"
        ));
    }
    if values_en.len() != values_ru.len() {
        return Err("the two languages have different value counts".to_owned());
    }
    let positions = |text: &str, values: &[String], lang: &str| -> Result<Vec<usize>, String> {
        values
            .iter()
            .map(|value| {
                text.find(value.as_str())
                    .ok_or_else(|| format!("the {lang} rendering {text:?} lacks {value:?}"))
            })
            .collect()
    };
    let at_en = positions(en, values_en, "English")?;
    let at_ru = positions(ru, values_ru, "Russian")?;
    if !reorder_allowed {
        let mut order: Vec<usize> = (0..at_en.len()).collect();
        order.sort_by_key(|&index| at_en[index]);
        for pair in order.windows(2) {
            if at_ru[pair[0]] > at_ru[pair[1]] {
                return Err(format!(
                    "the Russian rendering {ru:?} shows {:?} after {:?}",
                    values_ru[pair[0]], values_ru[pair[1]]
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn every_entry_has_both_renderings_with_every_value_in_order() {
        let samples = Text::samples();
        let mut names = HashSet::new();
        let mut failures = Vec::new();
        for sample in &samples {
            assert!(names.insert(sample.name), "{} twice", sample.name);
            let en = sample.text.render(Lang::En);
            let ru = sample.text.render(Lang::Ru);
            let values_en = sample.text.values(Lang::En);
            let values_ru = sample.text.values(Lang::Ru);
            // The samples are distinguishable, so a value is found where
            // it belongs.
            for values in [&values_en, &values_ru] {
                let distinct: HashSet<&String> = values.iter().collect();
                assert_eq!(distinct.len(), values.len(), "{}: {values:?}", sample.name);
            }
            if en.trim().is_empty() {
                failures.push(format!("{}: the English rendering is empty", sample.name));
            }
            if let Err(err) = check_pair(
                &en,
                &ru,
                &values_en,
                &values_ru,
                sample.reorder,
                SAME_IN_BOTH.contains(&sample.name),
            ) {
                failures.push(format!("{}: {err}", sample.name));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
        // Every allowlisted name is an entry.
        for name in SAME_IN_BOTH {
            assert!(names.contains(name), "{name} is not an entry");
        }
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn the_checker_accepts_a_good_pair() {
        let en = strings(&["‹a›", "‹b›"]);
        let ru = strings(&["‹a›", "‹b›"]);
        assert_eq!(
            check_pair("from ‹a› to ‹b›", "из ‹a› в ‹b›", &en, &ru, false, false),
            Ok(())
        );
        // A reordered pair passes where the entry allows it.
        assert_eq!(
            check_pair("from ‹a› to ‹b›", "в ‹b› из ‹a›", &en, &ru, true, false),
            Ok(())
        );
        // So does a pair the same in both where that is allowed.
        assert_eq!(check_pair("7001", "7001", &[], &[], false, true), Ok(()));
    }

    #[test]
    fn the_checker_rejects_a_dropped_value() {
        let en = strings(&["‹a›", "‹b›"]);
        let err = check_pair("from ‹a› to ‹b›", "из ‹a›", &en, &en, false, false).unwrap_err();
        assert!(err.contains("‹b›"), "{err}");
    }

    #[test]
    fn the_checker_rejects_two_swapped_values() {
        let en = strings(&["‹a›", "‹b›"]);
        let err =
            check_pair("from ‹a› to ‹b›", "в ‹b› из ‹a›", &en, &en, false, false).unwrap_err();
        assert!(err.contains("after"), "{err}");
    }

    #[test]
    fn the_checker_rejects_an_empty_or_untranslated_rendering() {
        assert!(check_pair("Quit", "", &[], &[], false, false).is_err());
        assert!(check_pair("Quit", "  ", &[], &[], false, false).is_err());
        assert!(check_pair("Quit", "Quit", &[], &[], false, false).is_err());
    }

    #[test]
    fn the_shipped_fonts_cover_cyrillic() {
        use egui::{FontFamily, FontId};

        let ctx = egui::Context::default();
        crate::window::view::setup_context(&ctx);
        ctx.set_font_providers(Vec::new());
        // The fonts exist only after the first pass.
        ctx.run_ui(egui::RawInput::default(), |_| {})
            .drop_without_applying_deltas();
        let mut text: String = ('А'..='Я').chain('а'..='я').collect();
        text.push_str("Ёё«»…");
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            let font = FontId::new(14.0, family.clone());
            let missing: String = ctx.fonts_mut(|fonts| {
                text.chars()
                    .filter(|c| !fonts.has_glyph(&font, *c))
                    .collect()
            });
            assert!(missing.is_empty(), "{family:?} lacks {missing:?}");
        }
    }
}
