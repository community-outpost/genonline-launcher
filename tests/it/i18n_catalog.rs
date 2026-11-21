//! The translation catalogs (`i18n/`) must cover every message the code uses, in every language.
//! A missing translation, a stale template or a broken placeholder fails here, in CI, instead of
//! showing English (or a broken sentence) to a player.

use crate::common;

use common::i18n_scan::{Message, scan};
use generals_online_prototype::i18n::{Language, lookup};
use std::{collections::BTreeSet, path::Path};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");
const DOMAIN: &str = "generals-online-prototype";

/// Languages with a catalog and the number of plural forms of their `Plural-Forms` header.
const TRANSLATED: [(Language, usize); 3] = [
    (Language::German, 2),
    (Language::Russian, 3),
    (Language::Arabic, 6),
];

/// Messages whose translation may be identical to the English text: product names, file names and
/// other text that is the same in every language. Everything else must differ from English.
const SAME_AS_ENGLISH: &[&str] = &[
    "2x MSAA",
    "4x MSAA",
    "8x MSAA",
    "Audio",
    "Community Data Patch",
    "Community patch",
    "Community patch: ",
    "Discord",
    "Live",
    "Test",
    "Version {}",
    "Version",
    "{value} GB",
    "Launcher {}",
    "Gameplay",
    "INSTALLATION",
    "INTERNET",
    "Chat",
    "Protocol",
    "Replays",
    "Visual C++: {}",
    "Social",
    "SYSTEM",
    "Offline",
    "online",
];

fn language_name(language: Language) -> &'static str {
    language.code()
}

/// The `{name}` placeholders of a Rust-side message, or the count of `{}` of a Slint one.
fn placeholders(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let tail = &rest[open + 1..];
        match tail.find('}') {
            Some(close) => {
                found.push(tail[..close].to_owned());
                rest = &tail[close + 1..];
            }
            None => break,
        }
    }
    found.sort();
    found
}

fn forms(language: Language, message: &Message) -> Option<&'static [&'static str]> {
    lookup(language, &message.key())
}

#[test]
fn every_message_is_translated_in_every_language() {
    let messages = scan(Path::new(ROOT));
    assert!(
        messages.len() > 300,
        "the scanner found only {}",
        messages.len()
    );
    let mut problems = Vec::new();
    for (language, nplurals) in TRANSLATED {
        for (message, files) in &messages {
            let Some(translated) = forms(language, message) else {
                problems.push(format!(
                    "{}: no translation for {:?} ({})",
                    language_name(language),
                    message.id,
                    files.join(", ")
                ));
                continue;
            };
            let expected = if message.plural.is_some() {
                nplurals
            } else {
                1
            };
            if translated.len() != expected {
                problems.push(format!(
                    "{}: {:?} has {} forms, expected {expected}",
                    language_name(language),
                    message.id,
                    translated.len()
                ));
            }
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

#[test]
fn translations_keep_the_placeholders_of_the_english_text() {
    let messages = scan(Path::new(ROOT));
    let mut problems = Vec::new();
    for (language, _) in TRANSLATED {
        for message in messages.keys() {
            let Some(translated) = forms(language, message) else {
                continue;
            };
            let english = placeholders(&message.id);
            let english_plural = message.plural.as_deref().map(placeholders);
            for (index, form) in translated.iter().enumerate() {
                let want = match (&english_plural, index) {
                    (Some(plural), i) if i > 0 && !plural.is_empty() => plural,
                    _ => &english,
                };
                // A plural message may leave out {n} in forms that are always plural.
                let mut got = placeholders(form);
                let mut want = want.clone();
                if message.plural.is_some() {
                    got.retain(|p| p != "n");
                    want.retain(|p| p != "n");
                }
                if got != want {
                    problems.push(format!(
                        "{}: {:?} form {index}: placeholders {got:?}, expected {want:?}",
                        language_name(language),
                        message.id
                    ));
                }
            }
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

#[test]
fn translations_differ_from_english_unless_allowed() {
    let messages = scan(Path::new(ROOT));
    let mut problems = Vec::new();
    for (language, _) in TRANSLATED {
        for message in messages.keys() {
            let Some(translated) = forms(language, message) else {
                continue;
            };
            if translated[0] == message.id && !SAME_AS_ENGLISH.contains(&message.id.as_str()) {
                problems.push(format!(
                    "{}: {:?} is still the English text",
                    language_name(language),
                    message.id
                ));
            }
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

/// Parses `.pot` / `.po` files with the same library `build.rs` uses.
fn entries(path: &Path) -> BTreeSet<String> {
    let file = rspolib::pofile(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    file.entries
        .iter()
        .filter(|e| !e.obsolete)
        .map(|e| match &e.msgctxt {
            Some(context) => format!("{context}\u{4}{}", e.msgid),
            None => e.msgid.clone(),
        })
        .collect()
}

#[test]
fn the_template_and_the_catalogs_list_exactly_the_messages_in_the_sources() {
    let messages = scan(Path::new(ROOT));
    let used: BTreeSet<String> = messages.keys().map(Message::key).collect();
    let mut files = vec![Path::new(ROOT).join(format!("i18n/{DOMAIN}.pot"))];
    for (language, _) in TRANSLATED {
        files.push(
            Path::new(ROOT).join(format!("i18n/{}/LC_MESSAGES/{DOMAIN}.po", language.code())),
        );
    }
    for file in files {
        let listed = entries(&file);
        let missing: Vec<_> = used.difference(&listed).collect();
        let stale: Vec<_> = listed.difference(&used).collect();
        assert!(
            missing.is_empty() && stale.is_empty(),
            "{} is out of date (run `cargo run --example i18n_extract`): missing {missing:?}, unused {stale:?}",
            file.display()
        );
    }
}

#[test]
fn the_plural_rules_match_the_catalog_headers() {
    // (n, form index) pairs of the gettext rules written in the catalog headers.
    let russian = [
        (0, 2),
        (1, 0),
        (2, 1),
        (4, 1),
        (5, 2),
        (11, 2),
        (12, 2),
        (21, 0),
        (22, 1),
        (25, 2),
        (100, 2),
        (101, 0),
        (102, 1),
        (111, 2),
    ];
    let arabic = [
        (0, 0),
        (1, 1),
        (2, 2),
        (3, 3),
        (10, 3),
        (11, 4),
        (99, 4),
        (100, 5),
        (101, 5),
        (102, 5),
        (103, 3),
        (111, 4),
    ];
    for (n, form) in russian {
        assert_eq!(Language::Russian.plural_form(n), form, "ru n={n}");
    }
    for (n, form) in arabic {
        assert_eq!(Language::Arabic.plural_form(n), form, "ar n={n}");
    }
    for n in [0, 1, 2, 5] {
        let form = usize::from(n != 1);
        assert_eq!(Language::German.plural_form(n), form);
        assert_eq!(Language::English.plural_form(n), form);
    }
    let headers = [
        (Language::German, "nplurals=2; plural=(n != 1);"),
        (
            Language::Russian,
            "nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 || n%100>=20) ? 1 : 2);",
        ),
        (
            Language::Arabic,
            "nplurals=6; plural=(n==0 ? 0 : n==1 ? 1 : n==2 ? 2 : n%100>=3 && n%100<=10 ? 3 : n%100>=11 ? 4 : 5);",
        ),
    ];
    for (language, header) in headers {
        let path =
            Path::new(ROOT).join(format!("i18n/{}/LC_MESSAGES/{DOMAIN}.po", language.code()));
        let file = rspolib::pofile(path.as_path()).unwrap();
        assert_eq!(
            file.metadata.get("Plural-Forms").map(String::as_str),
            Some(header),
            "{}",
            language.code()
        );
    }
}

#[test]
fn the_machine_drafted_catalogs_say_so() {
    for code in ["ru", "ar"] {
        let path = Path::new(ROOT).join(format!("i18n/{code}/LC_MESSAGES/{DOMAIN}.po"));
        let text = std::fs::read_to_string(path).unwrap();
        assert!(
            text.contains("MACHINE-DRAFTED, NEEDS NATIVE REVIEW"),
            "{code}"
        );
    }
}

/// Bidirectional control characters that must not appear in a catalog: the marks (LRM, RLM, ALM),
/// the embeddings and overrides, and the right-to-left and first-strong isolates. They are the
/// "ad-hoc" way of fixing a run of Latin text and they leak into the UI when copied around.
const STRAY_BIDI: [char; 12] = [
    '\u{200e}', '\u{200f}', '\u{61c}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}',
    '\u{2067}', '\u{2068}', '\u{200b}', '\u{feff}',
];

fn is_rtl_letter(c: char) -> bool {
    matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{feff}')
}

/// Every form of every message of a language, with its id (for the failure message).
fn all_forms(language: Language) -> Vec<(String, String)> {
    let path = Path::new(ROOT).join(format!("i18n/{}/LC_MESSAGES/{DOMAIN}.po", language.code()));
    let file = rspolib::pofile(path.as_path()).unwrap();
    let mut out = Vec::new();
    for entry in file.entries.iter().filter(|e| !e.obsolete) {
        out.push((
            entry.msgid.clone(),
            entry.msgstr.clone().unwrap_or_default(),
        ));
        for form in entry.msgstr_plural.iter() {
            out.push((entry.msgid.clone(), form.clone()));
        }
    }
    out
}

#[test]
fn catalogs_have_no_stray_bidi_controls() {
    let mut problems = Vec::new();
    for (language, _) in TRANSLATED {
        for (id, text) in all_forms(language) {
            if let Some(c) = text.chars().find(|c| STRAY_BIDI.contains(c)) {
                problems.push(format!(
                    "{}: {id:?} has the stray control U+{:04X} (wrap a left-to-right run in LRI/PDI instead)",
                    language.code(),
                    c as u32
                ));
            }
            // Only Arabic needs isolates; they must pair up, not nest, and wrap left-to-right
            // text only.
            let mut open = false;
            let mut inside = String::new();
            for c in text.chars() {
                match c {
                    '\u{2066}' => {
                        if open || language != Language::Arabic {
                            problems
                                .push(format!("{}: {id:?} has a misplaced LRI", language.code()));
                        }
                        open = true;
                        inside.clear();
                    }
                    '\u{2069}' => {
                        if !open {
                            problems.push(format!(
                                "{}: {id:?} has a PDI without an LRI",
                                language.code()
                            ));
                        }
                        if inside.chars().any(is_rtl_letter)
                            || !inside.chars().any(char::is_alphanumeric)
                        {
                            problems.push(format!(
                                "{}: {id:?} isolates {inside:?}, which is not left-to-right text",
                                language.code()
                            ));
                        }
                        open = false;
                    }
                    _ if open => inside.push(c),
                    _ => {}
                }
            }
            if open {
                problems.push(format!(
                    "{}: {id:?} has an LRI without a PDI",
                    language.code()
                ));
            }
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}
