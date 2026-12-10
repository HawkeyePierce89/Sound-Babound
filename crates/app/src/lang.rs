//! The UI language, chosen once at startup from the operating system's
//! first preferred UI language. Pure: only reading the system's list is
//! platform code (`platform::system_language`).
//!
//! A first preference whose primary subtag is `ru` gives Russian; anything
//! else, an empty list included, gives English, the default and the
//! fallback. The language is a value passed explicitly to what renders UI
//! texts; nothing keeps it as a global.

/// A UI language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Lang {
    #[default]
    En,
    Ru,
}

impl Lang {
    /// Both languages, English first.
    #[cfg(test)]
    pub const ALL: [Lang; 2] = [Lang::En, Lang::Ru];

    /// The language of one language tag (`ru-RU`, `ru_RU.UTF-8`,
    /// `ru@latin`): its primary subtag is the text before the first `-`,
    /// `_`, `.` or `@`, and it is Russian exactly when that equals `ru`,
    /// ignoring ASCII case.
    pub fn from_tag(tag: &str) -> Lang {
        let primary = tag.split(['-', '_', '.', '@']).next().unwrap_or_default();
        if primary.eq_ignore_ascii_case("ru") {
            Lang::Ru
        } else {
            Lang::En
        }
    }

    /// The language of a preference list, most preferred first: the first
    /// entry decides, and an empty list gives English.
    pub fn from_preferred<I>(preferred: I) -> Lang
    where
        I: IntoIterator,
        I::Item: AsRef<str>,
    {
        preferred
            .into_iter()
            .next()
            .map_or(Lang::En, |tag| Lang::from_tag(tag.as_ref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn russian_tags_give_russian() {
        for tag in [
            "ru",
            "ru-RU",
            "ru_RU.UTF-8",
            "RU-by",
            "ru@latin",
            "ru.",
            "Ru",
        ] {
            assert_eq!(Lang::from_tag(tag), Lang::Ru, "{tag:?}");
        }
    }

    #[test]
    fn every_other_tag_gives_english() {
        for tag in [
            "en-US",
            "uk-UA",
            "be",
            "rus",
            "C",
            "",
            "-ru",
            "r",
            "ru!",
            "\u{0}",
            "русский",
            "ru ",
        ] {
            assert_eq!(Lang::from_tag(tag), Lang::En, "{tag:?}");
        }
    }

    #[test]
    fn the_first_preference_decides() {
        assert_eq!(Lang::from_preferred(["ru-RU", "en-US"]), Lang::Ru);
        assert_eq!(Lang::from_preferred(["en", "ru"]), Lang::En);
        assert_eq!(Lang::from_preferred(["fr", "ru"]), Lang::En);
        assert_eq!(Lang::from_preferred(Vec::<String>::new()), Lang::En);
        assert_eq!(Lang::from_preferred([String::from("ru")]), Lang::Ru);
        assert_eq!(Lang::from_preferred(["garbage", "ru"]), Lang::En);
    }

    #[test]
    fn english_is_the_default() {
        assert_eq!(Lang::default(), Lang::En);
    }
}
