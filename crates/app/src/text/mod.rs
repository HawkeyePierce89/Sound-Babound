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

use crate::install::driver::{Excerpt, TxStep};
use crate::install::manifest::{Mismatch, MismatchKind};
use crate::install::os_error::OsError;
use crate::lang::Lang;

/// Declares the catalogue: one `Text` enum, its `render`, and the test-only
/// `samples`, `values` and `probed`.
///
/// Each entry reads
///
/// ```text
/// /// Doc.
/// Variant { field: Type = sample, … } => Painting + Painting … {
///     reorder: true,          // optional: Russian may reorder the values
///     en: <expr over the fields>,
///     ru: <expr over the fields>,
/// }
/// ```
///
/// where the field list is optional, each `Painting` is a [`Paint`] variant
/// (one or more, joined by `+`: every way the entry is painted) and each
/// rendering is a `&str` or `String` expression. A field is shown through
/// [`TextValue::value`] in that rendering's language.
macro_rules! catalogue {
    ($(
        $(#[$meta:meta])*
        $variant:ident $({ $($field:ident : $ty:ty = $sample:expr),* $(,)? })?
            => $paint:ident $(+ $paints:ident)* {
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
                        paints: &[
                            $crate::text::Paint::$paint
                            $(, $crate::text::Paint::$paints)*
                        ],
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

            /// The same entry with field `index` (in declaration order)
            /// replaced by its [`Probe`](crate::text::Probe); an index past
            /// the last field changes nothing.
            #[cfg(test)]
            #[allow(unused_assignments)]
            pub fn probed(&self, index: usize) -> Text {
                // A running counter over the field initializers, which
                // Rust evaluates in the order written.
                #[allow(unused_mut, unused_variables)]
                let mut field = 0usize;
                match self {
                    $(
                        Text::$variant $({ $($field),* })? => Text::$variant $({ $($field: {
                            let probe = field == index;
                            field += 1;
                            if probe {
                                $crate::text::Probe::probe($field)
                            } else {
                                ::std::clone::Clone::clone($field)
                            }
                        }),* })?,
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

/// A size in bytes, in digits.
impl TextValue for u64 {
    fn value(&self, _lang: Lang) -> String {
        self.to_string()
    }
}

/// An exit code, in digits.
impl TextValue for u32 {
    fn value(&self, _lang: Lang) -> String {
        self.to_string()
    }
}

/// An exit code, in digits.
impl TextValue for i32 {
    fn value(&self, _lang: Lang) -> String {
        self.to_string()
    }
}

/// A character, quoted as Rust's `Debug` quotes it (`'<'`).
impl TextValue for char {
    fn value(&self, _lang: Lang) -> String {
        format!("{self:?}")
    }
}

/// A driver transaction step: its result-line word in English, its name
/// in Russian.
impl TextValue for TxStep {
    fn value(&self, lang: Lang) -> String {
        tx_step_text(*self).render(lang)
    }
}

/// The installer's own output, shown as it is; no output in the
/// language's words. A line that sanitized to nothing stays empty in
/// English (its diagnostic ends after the colon, as it always did) and
/// reads as no output in Russian.
impl TextValue for Excerpt {
    fn value(&self, lang: Lang) -> String {
        match self {
            Excerpt::Line(line) if !line.is_empty() || lang == Lang::En => line.clone(),
            Excerpt::Line(_) | Excerpt::NoOutput => Text::NoOutput.render(lang),
        }
    }
}

/// A nested catalogue text, rendered in the same language.
impl TextValue for Box<Text> {
    fn value(&self, lang: Lang) -> String {
        self.render(lang)
    }
}

/// An OS failure of the install: the app's words in the language, the
/// path and the OS's text as they are.
impl TextValue for OsError {
    fn value(&self, lang: Lang) -> String {
        self.text().render(lang)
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

/// The Russian plural form of `n`: `one` (1, 21, 101, …), `few` (2–4,
/// 22–24, …) or `many` (0, 5–20, 25–30, …, the teens included), for a
/// count inside a sentence.
pub fn ru_plural<'a>(n: u64, one: &'a str, few: &'a str, many: &'a str) -> &'a str {
    let (last, last_two) = (n % 10, n % 100);
    if (11..=14).contains(&last_two) {
        many
    } else if last == 1 {
        one
    } else if (2..=4).contains(&last) {
        few
    } else {
        many
    }
}

/// A driver transaction step's name.
fn tx_step_text(step: TxStep) -> Text {
    match step {
        TxStep::Privileges => Text::TxPrivileges,
        TxStep::Manifest => Text::TxManifest,
        TxStep::Ancestors => Text::TxAncestors,
        TxStep::Guard => Text::TxGuard,
        TxStep::Staging => Text::TxStaging,
        TxStep::Copy => Text::TxCopy,
        TxStep::ExtraEntry => Text::TxExtraEntry,
        TxStep::Metadata => Text::TxMetadata,
        TxStep::Verify => Text::TxVerify,
        TxStep::Signature => Text::TxSignature,
        TxStep::Commit => Text::TxCommit,
    }
}

/// How the bundled driver differs from its manifest, as a UI text: the
/// entry's path as it is. Its English rendering is the mismatch's
/// `Display` (`manifest.rs` stays free of the catalogue: `build.rs`
/// includes it).
pub fn mismatch_text(mismatch: &Mismatch) -> Text {
    let kind = Box::new(match &mismatch.kind {
        MismatchKind::Missing => Text::MismatchMissing,
        MismatchKind::Extra => Text::MismatchExtra,
        MismatchKind::TypeChanged => Text::MismatchTypeChanged,
        MismatchKind::Link => Text::MismatchLink,
        MismatchKind::Special => Text::MismatchSpecial,
        MismatchKind::Length { expected, actual } => Text::MismatchLength {
            actual: *actual,
            expected: *expected,
        },
        MismatchKind::Oversized => Text::MismatchOversized,
        MismatchKind::Digest => Text::MismatchDigest,
        MismatchKind::Io(detail) => Text::MismatchIo {
            detail: detail.clone(),
        },
    });
    if mismatch.path.is_empty() {
        Text::MismatchAtRoot { kind }
    } else {
        Text::MismatchAt {
            path: mismatch.path.clone(),
            kind,
        }
    }
}

/// How an entry is painted, for the font coverage test.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Paint {
    /// In the proportional family, as written.
    Proportional,
    /// In the proportional family, upper-cased (the captions).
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
    /// Every way the entry is painted (one at least).
    pub paints: &'static [Paint],
    /// Whether the Russian rendering may show the values in another order.
    pub reorder: bool,
}

/// The entries whose Russian rendering may equal the English one: product
/// names, symbols and numbers, and an OS error's own text.
#[cfg(test)]
pub const SAME_IN_BOTH: &[&str] = &["BlockVbCableLink", "OsMessage", "WindowTitle"];

/// A different value of a field's type whose rendering differs in both
/// languages, for the catalogue check: an entry drops a field when probing
/// it leaves the rendering as it was.
#[cfg(test)]
pub trait Probe {
    fn probe(&self) -> Self;
}

/// The probe's mark, put in front of a text value so that the rendering
/// differs right where the value starts.
#[cfg(test)]
const PROBE_MARK: char = '⁂';

#[cfg(test)]
impl Probe for String {
    fn probe(&self) -> Self {
        format!("{PROBE_MARK}{self}")
    }
}

#[cfg(test)]
impl Probe for usize {
    fn probe(&self) -> Self {
        self.wrapping_add(1)
    }
}

#[cfg(test)]
impl Probe for u64 {
    fn probe(&self) -> Self {
        self.wrapping_add(1)
    }
}

#[cfg(test)]
impl Probe for u32 {
    fn probe(&self) -> Self {
        self.wrapping_add(1)
    }
}

#[cfg(test)]
impl Probe for i32 {
    fn probe(&self) -> Self {
        self.wrapping_add(1)
    }
}

#[cfg(test)]
impl Probe for char {
    fn probe(&self) -> Self {
        if *self == PROBE_MARK {
            '¶'
        } else {
            PROBE_MARK
        }
    }
}

/// Another step, sharing no first letter with the sample's in either
/// language.
#[cfg(test)]
impl Probe for TxStep {
    fn probe(&self) -> Self {
        if *self == TxStep::Verify {
            TxStep::Copy
        } else {
            TxStep::Verify
        }
    }
}

#[cfg(test)]
impl Probe for Excerpt {
    fn probe(&self) -> Self {
        match self {
            Excerpt::Line(line) => Excerpt::Line(line.probe()),
            Excerpt::NoOutput => Excerpt::Line(PROBE_MARK.to_string()),
        }
    }
}

/// Another text, rendered differently in both languages.
#[cfg(test)]
impl Probe for Box<Text> {
    fn probe(&self) -> Self {
        let differs = |other: &Text| {
            Lang::ALL
                .iter()
                .all(|&lang| other.render(lang) != self.render(lang))
        };
        Box::new(
            [Text::NoOutput, Text::UnknownDevice]
                .into_iter()
                .find(|other| differs(other))
                .unwrap_or(Text::OwnerOtherSound),
        )
    }
}

/// The same step with another OS text, marked in front.
#[cfg(test)]
impl Probe for OsError {
    fn probe(&self) -> Self {
        OsError {
            what: self.what.clone(),
            os: Some(match &self.os {
                Some(os) => os.probe(),
                None => PROBE_MARK.to_string(),
            }),
        }
    }
}

#[cfg(test)]
impl Probe for DeviceName {
    fn probe(&self) -> Self {
        match self {
            DeviceName::Named(name) => DeviceName::Named(name.probe()),
            DeviceName::Unknown => DeviceName::Named(PROBE_MARK.to_string()),
        }
    }
}

#[cfg(test)]
impl Probe for BackendDetail {
    fn probe(&self) -> Self {
        match self {
            BackendDetail::Message(message) => BackendDetail::Message(message.probe()),
            BackendDetail::NoHost => BackendDetail::Message(PROBE_MARK.to_string()),
        }
    }
}

/// Another kind with another short reason.
#[cfg(test)]
impl Probe for BuildErrorKind {
    fn probe(&self) -> Self {
        if *self == BuildErrorKind::FeedbackExcluded {
            BuildErrorKind::NoDevice
        } else {
            BuildErrorKind::FeedbackExcluded
        }
    }
}

/// An entry to check: its rendering in a language with one field probed
/// (`Some(index)`) or none, and how many fields it has.
#[cfg(test)]
pub struct EntryCheck<'a> {
    pub render: &'a dyn Fn(Lang, Option<usize>) -> String,
    pub fields: usize,
    /// Each field's rendering in Russian, for the letter exception.
    pub values_ru: &'a [String],
    pub reorder_allowed: bool,
    pub same_allowed: bool,
}

/// Where field `index` shows in `lang`'s rendering: the first character
/// (as a byte offset) where the rendering and the one with that field
/// probed differ. `None` when probing changes nothing: the field is
/// dropped. A sample that also occurs in another value or in the prose
/// cannot hide a dropped value.
#[cfg(test)]
fn value_position(
    render: &dyn Fn(Lang, Option<usize>) -> String,
    lang: Lang,
    index: usize,
) -> Option<usize> {
    let plain = render(lang, None);
    let probed = render(lang, Some(index));
    if plain == probed {
        return None;
    }
    let mut at = plain.len();
    for ((offset, a), b) in plain.char_indices().zip(probed.chars()) {
        if a != b {
            at = offset;
            break;
        }
    }
    Some(at)
}

/// Whether `text` holds a Cyrillic letter.
#[cfg(test)]
pub fn has_cyrillic(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_alphabetic() && ('\u{0400}'..='\u{04FF}').contains(&c))
}

/// Checks one entry. It fails on an empty Russian rendering, a Russian
/// rendering equal to the English one (unless `same_allowed`), a Russian
/// rendering without a Cyrillic letter (unless `same_allowed`, or its prose,
/// every value's rendering removed, holds no letter at all), a field that
/// either rendering drops (probing it changes nothing) and two values the
/// Russian rendering shows out of the English order (unless
/// `reorder_allowed`).
#[cfg(test)]
pub fn check_entry(entry: &EntryCheck<'_>) -> Result<(), String> {
    let render = entry.render;
    let en = render(Lang::En, None);
    let ru = render(Lang::Ru, None);
    if ru.trim().is_empty() {
        return Err("the Russian rendering is empty".to_owned());
    }
    if !entry.same_allowed && ru == en {
        return Err(format!(
            "the Russian rendering equals the English one: {en:?}"
        ));
    }
    if !entry.same_allowed && !has_cyrillic(&ru) {
        let prose = entry
            .values_ru
            .iter()
            .fold(ru.clone(), |prose, value| prose.replace(value.as_str(), ""));
        if prose.chars().any(char::is_alphabetic) {
            return Err(format!(
                "the Russian rendering {ru:?} has no Cyrillic letter"
            ));
        }
    }
    let positions = |lang: Lang, name: &str, text: &str| -> Result<Vec<usize>, String> {
        (0..entry.fields)
            .map(|index| {
                value_position(render, lang, index)
                    .ok_or_else(|| format!("the {name} rendering {text:?} drops value {index}"))
            })
            .collect()
    };
    let at_en = positions(Lang::En, "English", &en)?;
    let at_ru = positions(Lang::Ru, "Russian", &ru)?;
    if !entry.reorder_allowed {
        let mut order: Vec<usize> = (0..at_en.len()).collect();
        order.sort_by_key(|&index| at_en[index]);
        for pair in order.windows(2) {
            if at_ru[pair[0]] > at_ru[pair[1]] {
                return Err(format!(
                    "the Russian rendering {ru:?} shows value {} after value {}",
                    pair[0], pair[1]
                ));
            }
        }
    }
    Ok(())
}

/// The check of a catalogue entry, by its sample.
#[cfg(test)]
pub fn check_sample(sample: &Sample) -> Result<(), String> {
    let render = |lang: Lang, probe: Option<usize>| match probe {
        None => sample.text.render(lang),
        Some(index) => sample.text.probed(index).render(lang),
    };
    check_entry(&EntryCheck {
        render: &render,
        fields: sample.text.values(Lang::En).len(),
        values_ru: &sample.text.values(Lang::Ru),
        reorder_allowed: sample.reorder,
        same_allowed: SAME_IN_BOTH.contains(&sample.name),
    })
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
            assert!(!sample.paints.is_empty(), "{} has no painting", sample.name);
            let distinct: HashSet<&Paint> = sample.paints.iter().collect();
            assert_eq!(distinct.len(), sample.paints.len(), "{}", sample.name);
            if sample.text.render(Lang::En).trim().is_empty() {
                failures.push(format!("{}: the English rendering is empty", sample.name));
            }
            if let Err(err) = check_sample(sample) {
                failures.push(format!("{}: {err}", sample.name));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
        // Every allowlisted name is an entry.
        for name in SAME_IN_BOTH {
            assert!(names.contains(name), "{name} is not an entry");
        }
    }

    #[test]
    fn every_probe_changes_the_rendering_in_both_languages() {
        for sample in Text::samples() {
            let fields = sample.text.values(Lang::En).len();
            for index in 0..fields {
                let probed = sample.text.probed(index);
                assert_ne!(probed, sample.text, "{} field {index}", sample.name);
                // Only that field's rendering changed, in each language.
                for lang in Lang::ALL {
                    let before = sample.text.values(lang);
                    let after = probed.values(lang);
                    for (other, (a, b)) in before.iter().zip(&after).enumerate() {
                        assert_eq!(
                            a == b,
                            other != index,
                            "{lang:?} {} field {other}",
                            sample.name
                        );
                    }
                }
            }
            // An index past the last field changes nothing.
            assert_eq!(sample.text.probed(fields), sample.text, "{}", sample.name);
        }
    }

    #[test]
    fn several_paintings_are_declared_where_an_entry_is_painted_several_ways() {
        let paints = |name: &str| -> Vec<Paint> {
            Text::samples()
                .into_iter()
                .find(|sample| sample.name == name)
                .unwrap_or_else(|| panic!("{name} is not an entry"))
                .paints
                .to_vec()
        };
        for name in ["ListCaption", "Settings", "MicBox"] {
            assert_eq!(
                paints(name),
                [Paint::Proportional, Paint::Caption],
                "{name}"
            );
        }
        for name in ["ConfigReadFailed", "ConfigParseFailed"] {
            assert_eq!(
                paints(name),
                [Paint::Proportional, Paint::Monospace],
                "{name}"
            );
        }
        assert_eq!(paints("Play"), [Paint::Proportional]);
    }

    #[test]
    fn a_value_only_entry_needs_no_cyrillic_letter() {
        let owner = Text::OwnerSound {
            name: "Kick".to_owned(),
        };
        assert_eq!(owner.render(Lang::Ru), "«Kick»");
        let sample = Sample {
            name: "OwnerSound",
            text: owner,
            paints: &[Paint::Proportional],
            reorder: false,
        };
        assert_eq!(check_sample(&sample), Ok(()));
        assert!(!SAME_IN_BOTH.contains(&"OwnerSound"));
    }

    /// An entry made by hand: `en` and `ru` render the two languages from
    /// the field values, which start as `values` and become their probe
    /// (`⁂` in front) when probed.
    fn hand_check(
        values: &[&str],
        en: fn(&[String]) -> String,
        ru: fn(&[String]) -> String,
        reorder_allowed: bool,
    ) -> Result<(), String> {
        let render = |lang: Lang, probe: Option<usize>| {
            let fields: Vec<String> = values
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    let value = value.to_string();
                    if probe == Some(index) {
                        value.probe()
                    } else {
                        value
                    }
                })
                .collect();
            match lang {
                Lang::En => en(&fields),
                Lang::Ru => ru(&fields),
            }
        };
        let values_ru: Vec<String> = values.iter().map(|value| value.to_string()).collect();
        check_entry(&EntryCheck {
            render: &render,
            fields: values.len(),
            values_ru: &values_ru,
            reorder_allowed,
            same_allowed: false,
        })
    }

    #[test]
    fn the_checker_accepts_a_good_entry() {
        let en = |v: &[String]| format!("from {} to {}", v[0], v[1]);
        assert_eq!(
            hand_check(
                &["‹a›", "‹b›"],
                en,
                |v| format!("из {} в {}", v[0], v[1]),
                false
            ),
            Ok(())
        );
        // A reordered entry passes where it is allowed.
        assert_eq!(
            hand_check(
                &["‹a›", "‹b›"],
                en,
                |v| format!("в {} из {}", v[1], v[0]),
                true
            ),
            Ok(())
        );
    }

    #[test]
    fn the_checker_accepts_a_valid_entry_whose_samples_overlap() {
        // One sample occurs inside the other, and both in the prose.
        assert_eq!(
            hand_check(
                &["a", "ab"],
                |v| format!("a cab: {} and {}", v[0], v[1]),
                |v| format!("такси ab: {} и {}", v[0], v[1]),
                false,
            ),
            Ok(())
        );
    }

    #[test]
    fn the_checker_rejects_a_dropped_value_hidden_inside_another_value() {
        // The Russian drops "a", whose sample occurs inside "ab".
        let err = hand_check(
            &["a", "ab"],
            |v| format!("{} and {}", v[0], v[1]),
            |v| format!("только {}", v[1]),
            false,
        )
        .unwrap_err();
        assert!(
            err.contains("Russian") && err.contains("drops value 0"),
            "{err}"
        );
        // So does the English.
        let err = hand_check(
            &["a", "ab"],
            |v| format!("only {}", v[1]),
            |v| format!("{} и {}", v[0], v[1]),
            false,
        )
        .unwrap_err();
        assert!(
            err.contains("English") && err.contains("drops value 0"),
            "{err}"
        );
    }

    #[test]
    fn the_checker_rejects_a_dropped_value_hidden_in_the_prose() {
        // The sample "из" is also a word of the Russian prose.
        let err = hand_check(
            &["из", "‹b›"],
            |v| format!("from {} to {}", v[0], v[1]),
            |v| format!("из файла в {}", v[1]),
            false,
        )
        .unwrap_err();
        assert!(
            err.contains("Russian") && err.contains("drops value 0"),
            "{err}"
        );
        // The sample "to" is also a word of the English prose.
        let err = hand_check(
            &["to", "‹b›"],
            |v| format!("from file to {}", v[1]),
            |v| format!("из {} в {}", v[0], v[1]),
            false,
        )
        .unwrap_err();
        assert!(
            err.contains("English") && err.contains("drops value 0"),
            "{err}"
        );
    }

    #[test]
    fn the_checker_rejects_two_swapped_values() {
        let err = hand_check(
            &["‹a›", "‹b›"],
            |v| format!("from {} to {}", v[0], v[1]),
            |v| format!("в {} из {}", v[1], v[0]),
            false,
        )
        .unwrap_err();
        assert!(err.contains("after"), "{err}");
    }

    #[test]
    fn the_checker_rejects_latin_only_prose() {
        // Different from the English, but not Russian.
        let err = hand_check(
            &["‹a›"],
            |v| format!("Open {}", v[0]),
            |v| format!("Otkryt {}", v[0]),
            false,
        )
        .unwrap_err();
        assert!(err.contains("no Cyrillic letter"), "{err}");
        // With the value removed there are still letters: a Latin value
        // does not excuse Latin prose.
        let err = hand_check(
            &["Kick"],
            |v| format!("{:?}", v[0]),
            |v| format!("<{}> x", v[0]),
            false,
        )
        .unwrap_err();
        assert!(err.contains("no Cyrillic letter"), "{err}");
        // Value-only formatting passes.
        assert_eq!(
            hand_check(
                &["Kick"],
                |v| format!("{:?}", v[0]),
                |v| format!("«{}»", v[0]),
                false
            ),
            Ok(())
        );
    }

    #[test]
    fn the_checker_rejects_an_empty_or_untranslated_rendering() {
        let check = |en: fn(&[String]) -> String, ru: fn(&[String]) -> String| {
            hand_check(&[], en, ru, false)
        };
        assert!(check(|_| "Quit".to_owned(), |_| String::new()).is_err());
        assert!(check(|_| "Quit".to_owned(), |_| "  ".to_owned()).is_err());
        assert!(check(|_| "Quit".to_owned(), |_| "Quit".to_owned()).is_err());
        assert_eq!(check(|_| "Quit".to_owned(), |_| "Выход".to_owned()), Ok(()));
    }

    /// Whether a Russian text tells the user to restart («перезагрузить»)
    /// the config: reading the file again is «перечитать».
    fn restarts_the_config(ru: &str) -> bool {
        let lower = ru.to_lowercase();
        lower.contains("перезагруз") && lower.contains("конфигурац")
    }

    #[test]
    fn the_russian_reload_is_a_re_read_and_restarts_stay_restarts() {
        let samples = Text::samples();
        let russian = |name: &str| -> String {
            samples
                .iter()
                .find(|sample| sample.name == name)
                .unwrap_or_else(|| panic!("{name} is not an entry"))
                .text
                .render(Lang::Ru)
        };
        let config_restarts: Vec<String> = samples
            .iter()
            .map(|sample| (sample.name, sample.text.render(Lang::Ru)))
            .filter(|(_, ru)| restarts_the_config(ru))
            .map(|(name, ru)| format!("{name}: {ru}"))
            .collect();
        assert!(config_restarts.is_empty(), "{}", config_restarts.join("\n"));
        // The check itself refuses the old wording.
        assert!(restarts_the_config("Перезагрузить конфигурацию"));
        assert!(restarts_the_config(
            "исправьте её и перезагрузите конфигурацию, прежде чем что-то менять"
        ));
        assert!(!restarts_the_config("Перечитать конфигурацию"));

        // Reading the file again is «перечитать».
        assert_eq!(russian("TrayReload"), "Перечитать конфигурацию");
        assert_eq!(russian("ConfigReload"), "Перечитать");
        assert!(
            russian("EditTargetChanged").ends_with("; перечитайте конфигурацию и попробуйте снова")
        );
        assert!(
            russian("RefusalBroken")
                .ends_with("исправьте её и перечитайте конфигурацию, прежде чем что-то менять")
        );

        // A restart of the Mac or of Windows keeps its wording.
        for name in [
            "BlockRestartFailed",
            "BlockReplacementUnconfirmed",
            "BlockDeviceNotDetected",
        ] {
            let ru = russian(name);
            assert!(
                ru.contains("перезагрузите Mac") || ru.contains("Перезагрузите Mac"),
                "{name}: {ru}"
            );
        }
        let windows = russian("BlockRestartNeeded");
        assert!(windows.contains("Перезагрузите Windows"), "{windows}");
        let notice = russian("BlockVbCableApproval");
        assert!(notice.contains("перезагрузка"), "{notice}");
    }

    #[test]
    fn the_custom_block_quotes_the_pattern_in_each_language() {
        let text = Text::BlockCustomNotFound {
            pattern: "BlackHole 2ch".to_owned(),
        };
        assert_eq!(
            text.render(Lang::En),
            "No output device with \"BlackHole 2ch\" in its name was found. It is the virtual \
             device that [mic] virtual_device in the config names."
        );
        assert_eq!(
            text.render(Lang::Ru),
            "Не найдено устройство вывода, в названии которого есть «BlackHole 2ch». Это \
             виртуальное устройство, которое указано в [mic] virtual_device в конфигурации."
        );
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

    #[test]
    fn ru_plural_picks_the_form_by_the_last_digits() {
        let form = |n| ru_plural(n, "one", "few", "many");
        for (n, expected) in [
            (0, "many"),
            (1, "one"),
            (2, "few"),
            (3, "few"),
            (4, "few"),
            (5, "many"),
            (11, "many"),
            (12, "many"),
            (13, "many"),
            (14, "many"),
            (15, "many"),
            (21, "one"),
            (22, "few"),
            (24, "few"),
            (25, "many"),
            (101, "one"),
            (111, "many"),
            (112, "many"),
            (1014, "many"),
        ] {
            assert_eq!(form(n), expected, "{n}");
        }
    }

    #[test]
    fn counts_inside_russian_sentences_agree() {
        for (n, entries, bytes) in [
            (1, "1 элемент,", "1 байт"),
            (2, "2 элемента,", "2 байта"),
            (5, "5 элементов,", "5 байт"),
            (11, "11 элементов,", "11 байт"),
            (21, "21 элемент,", "21 байт"),
            (111, "111 элементов,", "111 байт"),
        ] {
            let many = Text::PackTooManyEntries {
                count: n as usize,
                max: 128,
            }
            .render(Lang::Ru);
            assert_eq!(
                many,
                format!("в пакете драйвера {entries} а допускается не больше 128")
            );
            let large = Text::PackTooLarge { max: n }.render(Lang::Ru);
            assert_eq!(
                large,
                format!("пакет драйвера при распаковке превышает допустимый размер: {bytes}")
            );
            let length = mismatch_text(&Mismatch {
                path: "Contents/Info.plist".to_owned(),
                kind: MismatchKind::Length {
                    expected: 640,
                    actual: n,
                },
            })
            .render(Lang::Ru);
            assert_eq!(
                length,
                format!("Contents/Info.plist: {bytes}, а в манифесте 640")
            );
        }
        // English keeps today's wording, whatever the count.
        assert_eq!(
            Text::PackTooManyEntries { count: 1, max: 128 }.render(Lang::En),
            "the driver pack has 1 entries, more than the 128 allowed"
        );
        assert_eq!(
            Text::PackTooLarge { max: 21 }.render(Lang::En),
            "the driver pack expands to more than the 21 bytes allowed"
        );
    }

    #[test]
    fn a_mismatch_renders_as_its_display_in_english() {
        let kinds = [
            MismatchKind::Missing,
            MismatchKind::Extra,
            MismatchKind::TypeChanged,
            MismatchKind::Link,
            MismatchKind::Special,
            MismatchKind::Length {
                expected: 3,
                actual: 4,
            },
            MismatchKind::Oversized,
            MismatchKind::Digest,
            MismatchKind::Io("denied".to_owned()),
        ];
        for path in ["", "Contents/MacOS/SoundBaboundMic"] {
            for kind in &kinds {
                let mismatch = Mismatch {
                    path: path.to_owned(),
                    kind: kind.clone(),
                };
                let text = mismatch_text(&mismatch);
                assert_eq!(text.render(Lang::En), mismatch.to_string());
                let ru = text.render(Lang::Ru);
                assert_ne!(ru, mismatch.to_string());
                assert!(ru.starts_with(if path.is_empty() {
                    "корневая папка драйвера: "
                } else {
                    "Contents/MacOS/SoundBaboundMic: "
                }));
            }
        }
    }

    /// Every stream build failure: the English is the error's `Display`
    /// (today's text), and the Russian is an exact, independently written
    /// literal that keeps the pattern, the device name, the format and the
    /// backend's message as they are, and translates only the engine's own
    /// `Unknown` and `NoHost`.
    #[test]
    fn every_build_error_renders_in_both_languages() {
        let errors = [
            (
                BuildError::NoDevice,
                "no audio device",
                "нет аудиоустройства",
            ),
            (
                BuildError::DeviceNotFound("BlackHole".into()),
                "no output device matches \"BlackHole\"",
                "ни одно устройство вывода не подходит под \"BlackHole\"",
            ),
            (
                BuildError::FeedbackExcluded("Sound-Babound Mic".into()),
                "default input \"Sound-Babound Mic\" is the virtual mic device; capture refused",
                "вход по умолчанию «Sound-Babound Mic» — виртуальный микрофон; захват отклонён",
            ),
            (
                BuildError::FeedbackExcluded(DeviceName::Unknown),
                "default input \"<unknown device>\" is the virtual mic device; capture refused",
                "вход по умолчанию «<неизвестное устройство>» — виртуальный микрофон; захват отклонён",
            ),
            (
                BuildError::UnsupportedFormat("i64".into()),
                "unsupported sample format: i64",
                "неподдерживаемый формат сэмплов: i64",
            ),
            (
                BuildError::Backend(BackendDetail::Message("device busy".into())),
                "audio backend error: device busy",
                "ошибка аудиосистемы: device busy",
            ),
            (
                BuildError::Backend(BackendDetail::NoHost),
                "audio backend error: no audio host could be opened",
                "ошибка аудиосистемы: не удалось открыть ни одну аудиосистему",
            ),
        ];
        for (error, en, ru) in errors {
            assert_eq!(error.to_string(), en);
            let text = build_error_text(&error);
            assert_eq!(text.render(Lang::En), en);
            assert_eq!(text.render(Lang::Ru), ru, "{error:?}");
        }
    }
}
