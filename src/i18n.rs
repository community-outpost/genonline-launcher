//! UI languages and the translation catalog of the Rust side.
//!
//! The launcher has ONE catalog per language: the gettext file
//! `i18n/<code>/LC_MESSAGES/generals-online-prototype.po`. Slint reads it through its bundled
//! translations (`@tr(...)` in `ui/`, selected with `slint::select_bundled_translation`), and
//! `build.rs` compiles the same files into a static table for the texts the Rust side produces
//! (`tr!` and `ntr!` below). English is the source language: the message id is the English text,
//! so English needs no catalog and a missing translation falls back to English.
//!
//! Message ids of the Rust side use named placeholders (`"{name} was not found"`); the Slint
//! side uses `{}` (Slint's own syntax). Both are plain text in the `.po` file.

use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// Left-to-right isolate: starts a run that keeps its own direction (a path, a version, a product
/// name) inside right-to-left text, whatever surrounds it.
pub const LRI: char = '\u{2066}';
/// Pop directional isolate: ends the run that [`LRI`] started.
pub const PDI: char = '\u{2069}';

include!(concat!(env!("OUT_DIR"), "/catalog.rs"));

/// A UI language. The serialized names are the values stored in `launcher-ui.json` since the
/// first version (`"English"`, `"German"`), so existing files keep loading.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Language {
    #[default]
    English,
    German,
    Russian,
    Arabic,
}

impl Language {
    /// Every language, in the order of the pickers (the index is the Slint `language` value).
    pub const ALL: [Language; 4] = [
        Language::English,
        Language::German,
        Language::Russian,
        Language::Arabic,
    ];

    /// The locale code: the folder under `i18n/` and the argument of
    /// `slint::select_bundled_translation`.
    pub const fn code(self) -> &'static str {
        match self {
            Language::English => "en",
            Language::German => "de",
            Language::Russian => "ru",
            Language::Arabic => "ar",
        }
    }

    /// The language's own name, as shown in the pickers.
    pub const fn native_name(self) -> &'static str {
        match self {
            Language::English => "English",
            Language::German => "Deutsch",
            Language::Russian => "\u{420}\u{443}\u{441}\u{441}\u{43a}\u{438}\u{439}",
            Language::Arabic => "\u{627}\u{644}\u{639}\u{631}\u{628}\u{64a}\u{629}",
        }
    }

    /// Position in [`Language::ALL`]: the value of the Slint `language` property.
    pub fn index(self) -> i32 {
        Self::ALL
            .iter()
            .position(|l| *l == self)
            .and_then(|i| i32::try_from(i).ok())
            .unwrap_or(0)
    }

    /// The language at a picker index; out-of-range values give English.
    pub fn from_index(index: i32) -> Self {
        usize::try_from(index)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
            .unwrap_or_default()
    }

    /// Languages whose letters join (Arabic): they must not get letter spacing.
    pub const fn joins_letters(self) -> bool {
        matches!(self, Language::Arabic)
    }

    /// Languages that are written right to left: the whole UI is mirrored (`Locale.rtl`).
    pub const fn is_rtl(self) -> bool {
        matches!(self, Language::Arabic)
    }

    /// Keeps a left-to-right value (a path, a version, a file name) intact inside the text of a
    /// right-to-left language: it is wrapped in [`LRI`] ... [`PDI`]. Other languages, and values
    /// that are right-to-left text themselves, come back unchanged.
    pub fn isolate(self, value: &str) -> Cow<'_, str> {
        if !self.is_rtl() || !isolation_is_needed(value) {
            return Cow::Borrowed(value);
        }
        Cow::Owned(format!("{LRI}{value}{PDI}"))
    }

    /// Decimal comma (`17,6`) instead of a decimal point (`17.6`).
    pub const fn decimal_comma(self) -> bool {
        matches!(self, Language::German | Language::Russian)
    }

    /// The separator of an inline list (`Gameplay, Display`; Arabic has its own comma).
    pub const fn list_separator(self) -> &'static str {
        match self {
            Language::Arabic => "\u{60c} ",
            _ => ", ",
        }
    }

    /// The digit group separator of `N0` numbers (`1,234`, `1.234`, `1 234`).
    pub const fn group_separator(self) -> &'static str {
        match self {
            Language::English | Language::Arabic => ",",
            Language::German => ".",
            Language::Russian => "\u{a0}",
        }
    }

    /// The language for a Windows language identifier (`GetUserDefaultUILanguage`): its primary
    /// language, whatever the sublanguage. Anything unsupported is English.
    pub fn from_windows_lang_id(lang_id: u16) -> Self {
        match lang_id & 0x3ff {
            0x07 => Language::German,
            0x19 => Language::Russian,
            0x01 => Language::Arabic,
            _ => Language::English,
        }
    }

    /// The language of the Windows UI (English when it is not one of ours).
    pub fn system() -> Self {
        #[cfg(windows)]
        {
            // SAFETY: GetUserDefaultUILanguage takes no arguments and only returns a number.
            let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
            Self::from_windows_lang_id(id)
        }
        #[cfg(not(windows))]
        {
            Language::English
        }
    }

    /// Selects the language of the Slint `@tr` texts. Call it after the first component exists.
    pub fn select_for_slint(self) {
        if let Err(error) = slint::select_bundled_translation(self.code()) {
            crate::log::warning(
                "Language",
                &format!("Could not select {}: {error:?}", self.code()),
            );
        }
    }

    /// The gettext plural form (the index into `msgstr[n]`) of `n` in this language. The rules
    /// are the `Plural-Forms` headers of the catalogs (a test keeps them in sync).
    pub fn plural_form(self, n: u64) -> usize {
        match self {
            Language::English | Language::German => usize::from(n != 1),
            Language::Russian => {
                if n % 10 == 1 && n % 100 != 11 {
                    0
                } else if (2..=4).contains(&(n % 10)) && !(10..20).contains(&(n % 100)) {
                    1
                } else {
                    2
                }
            }
            Language::Arabic => match n {
                0 => 0,
                1 => 1,
                2 => 2,
                _ if (3..=10).contains(&(n % 100)) => 3,
                _ if n % 100 >= 11 => 4,
                _ => 5,
            },
        }
    }
}

/// Letters of the right-to-left scripts the launcher can show (Arabic and its extensions).
fn is_rtl_letter(c: char) -> bool {
    matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{feff}')
}

/// A value needs an isolate when something in it reads left to right (a letter or a digit) and
/// none of it is right-to-left text.
fn isolation_is_needed(value: &str) -> bool {
    value.chars().any(char::is_alphanumeric) && !value.chars().any(is_rtl_letter)
}

/// The catalog of a translated language (English has none).
fn catalog(language: Language) -> &'static [(&'static str, &'static [&'static str])] {
    match language {
        Language::English => &[],
        Language::German => DE,
        Language::Russian => RU,
        Language::Arabic => AR,
    }
}

/// The translated forms of `key` (`"msgid"` or `"context\u{4}msgid"`), if the language has a
/// complete, non-empty translation.
pub fn lookup(language: Language, key: &str) -> Option<&'static [&'static str]> {
    let table = catalog(language);
    let index = table.binary_search_by(|(k, _)| (*k).cmp(key)).ok()?;
    let forms = table[index].1;
    (!forms.is_empty() && forms.iter().all(|f| !f.is_empty())).then_some(forms)
}

/// The text of a message id in `language`, or the English id itself when it is untranslated.
pub fn tr(language: Language, msgid: &'static str) -> &'static str {
    lookup(language, msgid).map_or(msgid, |forms| forms[0])
}

/// Like [`tr`], for a message id with a context (for texts whose English wording is the same
/// but whose translation differs).
pub fn tr_ctx(language: Language, context: &'static str, msgid: &'static str) -> &'static str {
    lookup(language, &format!("{context}\u{4}{msgid}")).map_or(msgid, |forms| forms[0])
}

/// Replaces every `{name}` of `template` with the matching value (unknown names stay as they are).
pub fn fill(template: &str, args: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let tail = &rest[open..];
        let replacement = tail.find('}').and_then(|close| {
            let name = &tail[1..close];
            args.iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| (close, v.as_str()))
        });
        match replacement {
            Some((close, value)) => {
                out.push_str(value);
                rest = &tail[close + 1..];
            }
            None => {
                out.push('{');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// [`tr`] followed by [`fill`].
pub fn tr_fill(language: Language, msgid: &'static str, args: &[(&str, String)]) -> String {
    fill(tr(language, msgid), &isolated(language, args))
}

/// The values of `args`, each isolated when `language` is right to left (see [`Language::isolate`]).
fn isolated<'a>(language: Language, args: &[(&'a str, String)]) -> Vec<(&'a str, String)> {
    args.iter()
        .map(|(name, value)| (*name, language.isolate(value).into_owned()))
        .collect()
}

/// The plural of a message: `singular` and `plural` are the English ids (with `{n}`), `n` selects
/// the form of the language. `args` are extra placeholders besides `{n}`.
pub fn ntr(
    language: Language,
    singular: &'static str,
    plural: &'static str,
    n: u64,
    args: &[(&str, String)],
) -> String {
    let template = match lookup(language, singular) {
        Some(forms) => forms
            .get(language.plural_form(n))
            .copied()
            .unwrap_or(forms[0]),
        None if n == 1 => singular,
        None => plural,
    };
    let mut all = vec![("n", n.to_string())];
    all.extend(isolated(language, args));
    fill(template, &all)
}

#[doc(hidden)]
#[macro_export]
macro_rules! __tr_arg {
    ($k:ident) => {
        $k.to_string()
    };
    ($k:ident, $v:expr) => {
        $v.to_string()
    };
}

/// Translates an English message id: `tr!(language, "Play")` gives a `&'static str`;
/// `tr!(language, "{name} is missing", name)` or `name = expr` gives the filled `String`;
/// `tr!(language, "context" => "Checking")` disambiguates equal English texts.
#[macro_export]
macro_rules! tr {
    ($lang:expr, $ctx:literal => $msg:literal $(,)?) => {
        $crate::i18n::tr_ctx($lang, $ctx, $msg)
    };
    ($lang:expr, $msg:literal $(,)?) => {
        $crate::i18n::tr($lang, $msg)
    };
    ($lang:expr, $msg:literal, $($k:ident $(= $v:expr)?),+ $(,)?) => {
        $crate::i18n::tr_fill($lang, $msg, &[$((stringify!($k), $crate::__tr_arg!($k $(, $v)?))),+])
    };
}

/// A plural message: `ntr!(language, "{n} file", "{n} files", count)`; extra placeholders
/// follow like in `tr!`.
#[macro_export]
macro_rules! ntr {
    ($lang:expr, $one:literal, $other:literal, $n:expr $(, $k:ident $(= $v:expr)?)* $(,)?) => {
        $crate::i18n::ntr($lang, $one, $other, u64::try_from($n).unwrap_or(u64::MAX), &[$((stringify!($k), $crate::__tr_arg!($k $(, $v)?))),*])
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_language_ids_map_to_the_supported_languages() {
        // German (Germany, Austria, Switzerland), Russian, Arabic (Saudi Arabia, Egypt), English
        // (US, UK) and an unsupported one (French).
        assert_eq!(Language::from_windows_lang_id(0x0407), Language::German);
        assert_eq!(Language::from_windows_lang_id(0x0c07), Language::German);
        assert_eq!(Language::from_windows_lang_id(0x0807), Language::German);
        assert_eq!(Language::from_windows_lang_id(0x0419), Language::Russian);
        assert_eq!(Language::from_windows_lang_id(0x0401), Language::Arabic);
        assert_eq!(Language::from_windows_lang_id(0x0c01), Language::Arabic);
        assert_eq!(Language::from_windows_lang_id(0x0409), Language::English);
        assert_eq!(Language::from_windows_lang_id(0x0809), Language::English);
        assert_eq!(Language::from_windows_lang_id(0x040c), Language::English);
        assert_eq!(Language::from_windows_lang_id(0), Language::English);
    }

    #[test]
    fn left_to_right_values_are_isolated_in_right_to_left_text_only() {
        let wrapped = format!("{LRI}C:\\Games\\Zero Hour{PDI}");
        assert_eq!(Language::Arabic.isolate("C:\\Games\\Zero Hour"), wrapped);
        assert_eq!(
            Language::Arabic.isolate("240117"),
            format!("{LRI}240117{PDI}")
        );
        // Right-to-left text and text without letters or digits stay as they are.
        assert_eq!(
            Language::Arabic.isolate("\u{645}\u{641}\u{642}\u{648}\u{62f}"),
            "\u{645}\u{641}\u{642}\u{648}\u{62f}"
        );
        assert_eq!(Language::Arabic.isolate("\u{2014}"), "\u{2014}");
        assert_eq!(Language::Arabic.isolate(""), "");
        for language in [Language::English, Language::German, Language::Russian] {
            assert_eq!(
                language.isolate("C:\\Games\\Zero Hour"),
                "C:\\Games\\Zero Hour"
            );
        }
    }

    #[test]
    fn placeholder_values_are_isolated_for_arabic() {
        let id = "Restart Windows to finish {component} setup.";
        let args = [("component", "Visual C++".to_owned())];
        let text = tr_fill(Language::Arabic, id, &args);
        assert!(text.contains(&format!("{LRI}Visual C++{PDI}")), "{text}");
        let english = tr_fill(Language::English, id, &args);
        assert_eq!(english, "Restart Windows to finish Visual C++ setup.");
    }

    #[test]
    fn indexes_round_trip_and_bad_ones_give_english() {
        for language in Language::ALL {
            assert_eq!(Language::from_index(language.index()), language);
        }
        assert_eq!(Language::from_index(-1), Language::English);
        assert_eq!(Language::from_index(99), Language::English);
    }

    #[test]
    fn placeholders_are_filled_by_name_and_unknown_braces_stay() {
        let args = [("name", "A".to_owned()), ("n", "3".to_owned())];
        assert_eq!(
            fill("{name} has {n} {unknown} {", &args),
            "A has 3 {unknown} {"
        );
    }

    #[test]
    fn translations_fall_back_to_english() {
        assert_eq!(tr(Language::English, "No such message"), "No such message");
        assert_eq!(tr(Language::Arabic, "No such message"), "No such message");
        assert_eq!(tr(Language::German, "Play"), "Spielen");
        assert_eq!(tr(Language::Russian, "Play"), "Играть");
    }

    #[test]
    fn plurals_pick_the_form_of_the_language() {
        let one = "{n} managed map file is missing";
        let other = "{n} managed map files are missing";
        assert_eq!(
            ntr(Language::English, one, other, 1, &[]),
            "1 managed map file is missing"
        );
        assert_eq!(
            ntr(Language::English, one, other, 2, &[]),
            "2 managed map files are missing"
        );
        assert_eq!(
            ntr(Language::German, one, other, 1, &[]),
            "1 verwaltete Kartendatei fehlt"
        );
        assert_eq!(
            ntr(Language::German, one, other, 3, &[]),
            "3 verwaltete Kartendateien fehlen"
        );
    }
}
