//! Refreshes the translation catalogs from the sources.
//!
//! ```text
//! cargo run --example i18n_extract            # rewrite i18n/*.pot and i18n/*/LC_MESSAGES/*.po
//! cargo run --example i18n_extract -- --check # only report what is out of date (exit code 1)
//! ```
//!
//! It scans `src/**/*.rs` for `tr!` / `ntr!` and `ui/**/*.slint` for `@tr(...)` (the same scanner
//! as `tests/i18n_catalog.rs`), writes the template `i18n/genonline-launcher.pot` and
//! merges it into every language: existing translations are kept, new messages get an empty
//! `msgstr` (untranslated, so the launcher shows English until a translator fills it in), messages
//! that are no longer used are dropped. Fuzzy flags are preserved.

#[path = "../tests/it/common/i18n_scan.rs"]
mod scan;

use scan::{Message, Messages};
use std::{collections::HashMap, fmt::Write as _, fs, path::Path, process::ExitCode};

const DOMAIN: &str = "genonline-launcher";

/// Holds each language's code, English name, Plural-Forms header, and header comment text.
const LANGUAGES: [(&str, &str, &str, &str); 3] = [
    (
        "de",
        "German",
        "nplurals=2; plural=(n != 1);",
        "# German translation of the Generals Online launcher.\n# Carried over from the reviewed German UI texts.",
    ),
    (
        "ru",
        "Russian",
        "nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 || n%100>=20) ? 1 : 2);",
        "# Russian translation of the Generals Online launcher.\n# MACHINE-DRAFTED, NEEDS NATIVE REVIEW.",
    ),
    (
        "ar",
        "Arabic",
        "nplurals=6; plural=(n==0 ? 0 : n==1 ? 1 : n==2 ? 2 : n%100>=3 && n%100<=10 ? 3 : n%100>=11 ? 4 : 5);",
        "# Arabic translation of the Generals Online launcher.\n# MACHINE-DRAFTED, NEEDS NATIVE REVIEW.",
    ),
];

/// What a translator filled in for one message.
#[derive(Clone, Default)]
struct Translation {
    msgstr: String,
    plural: Vec<String>,
    fuzzy: bool,
}

fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn render(
    messages: &Messages,
    language: Option<usize>,
    existing: &HashMap<String, Translation>,
) -> String {
    let mut out = String::new();
    let (comment, code, plural_forms) = match language {
        Some(i) => (LANGUAGES[i].3, LANGUAGES[i].0, LANGUAGES[i].2),
        None => (
            "# Translation template of the Generals Online launcher.\n# Source language: English; the message id is the English text.",
            "",
            "nplurals=2; plural=(n != 1);",
        ),
    };
    out.push_str(comment);
    out.push_str(
        "\n#\n# Rust-side messages use named placeholders such as {name}; messages of the .slint files use\n# {} in order. Keep placeholders exactly as written. Refresh with\n# `cargo run --example i18n_extract` (see Translations in README.md).\n",
    );
    out.push_str("msgid \"\"\nmsgstr \"\"\n");
    let _ = writeln!(out, "\"Project-Id-Version: {DOMAIN}\\n\"");
    if !code.is_empty() {
        let _ = writeln!(out, "\"Language: {code}\\n\"");
    }
    out.push_str("\"MIME-Version: 1.0\\n\"\n");
    out.push_str("\"Content-Type: text/plain; charset=UTF-8\\n\"\n");
    out.push_str("\"Content-Transfer-Encoding: 8bit\\n\"\n");
    let _ = writeln!(out, "\"Plural-Forms: {plural_forms}\\n\"");
    let mut sorted: Vec<(&Message, &Vec<String>)> = messages.iter().collect();
    sorted.sort_by(|a, b| a.1[0].cmp(&b.1[0]).then_with(|| a.0.cmp(b.0)));
    for (message, files) in sorted {
        out.push('\n');
        let _ = writeln!(out, "#: {}", files.join(" "));
        let translation = existing.get(&message.key());
        if translation.is_some_and(|t| t.fuzzy) {
            out.push_str("#, fuzzy\n");
        }
        if let Some(context) = &message.context {
            let _ = writeln!(out, "msgctxt {}", quote(context));
        }
        let _ = writeln!(out, "msgid {}", quote(&message.id));
        if let Some(plural) = &message.plural {
            let _ = writeln!(out, "msgid_plural {}", quote(plural));
            let forms = plural_count(plural_forms);
            for n in 0..forms {
                let text = translation
                    .and_then(|t| t.plural.get(n))
                    .map_or("", String::as_str);
                let _ = writeln!(out, "msgstr[{n}] {}", quote(text));
            }
        } else {
            let text = translation.map_or("", |t| t.msgstr.as_str());
            let _ = writeln!(out, "msgstr {}", quote(text));
        }
    }
    out
}

fn plural_count(plural_forms: &str) -> usize {
    plural_forms
        .strip_prefix("nplurals=")
        .and_then(|rest| rest.split(';').next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(2)
}

fn load(path: &Path) -> HashMap<String, Translation> {
    let mut map = HashMap::new();
    let Ok(file) = rspolib::pofile(path) else {
        return map;
    };
    for entry in &file.entries {
        if entry.obsolete {
            continue;
        }
        let key = match &entry.msgctxt {
            Some(context) => format!("{context}\u{4}{}", entry.msgid),
            None => entry.msgid.clone(),
        };
        map.insert(
            key,
            Translation {
                msgstr: entry.msgstr.clone().unwrap_or_default(),
                plural: entry.msgstr_plural.clone(),
                fuzzy: entry.fuzzy(),
            },
        );
    }
    map
}

fn main() -> ExitCode {
    let check = std::env::args().any(|a| a == "--check");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let messages = scan::scan(root);
    let mut stale = Vec::new();
    let mut write = |path: std::path::PathBuf, content: String| {
        if fs::read_to_string(&path)
            .map(|c| c.replace("\r\n", "\n"))
            .ok()
            .as_deref()
            != Some(&content)
        {
            stale.push(path.clone());
            if !check {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(&path, content).unwrap();
            }
        }
    };
    write(
        root.join(format!("i18n/{DOMAIN}.pot")),
        render(&messages, None, &HashMap::new()),
    );
    for (i, (code, name, _, _)) in LANGUAGES.iter().enumerate() {
        let path = root.join(format!("i18n/{code}/LC_MESSAGES/{DOMAIN}.po"));
        let existing = load(&path);
        let keys: std::collections::HashSet<String> = messages.keys().map(Message::key).collect();
        let dropped = existing.keys().filter(|k| !keys.contains(*k)).count();
        let untranslated = messages
            .keys()
            .filter(|m| {
                existing
                    .get(&m.key())
                    .is_none_or(|t| t.msgstr.is_empty() && t.plural.iter().all(String::is_empty))
            })
            .count();
        println!(
            "{name}: {} messages, {untranslated} untranslated, {dropped} dropped",
            messages.len()
        );
        write(path, render(&messages, Some(i), &existing));
    }
    for path in &stale {
        println!(
            "{} {}",
            if check { "out of date:" } else { "wrote:" },
            path.display()
        );
    }
    if check && !stale.is_empty() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
