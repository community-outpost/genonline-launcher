//! Finds the translatable messages in the sources: `tr!` / `ntr!` calls in `src/` and `@tr(...)`
//! in `ui/`. Shared by `tests/i18n_catalog.rs` (every message must be translated) and
//! `examples/i18n_extract.rs` (refreshes the `.pot` template and the `.po` files).

use std::{collections::BTreeMap, fs, path::Path};

/// One message id, as the catalogs key it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Message {
    pub context: Option<String>,
    pub id: String,
    pub plural: Option<String>,
}

impl Message {
    /// The key of the compiled Rust table (`context<EOT>msgid`, or just the id).
    pub fn key(&self) -> String {
        match &self.context {
            Some(context) => format!("{context}\u{4}{}", self.id),
            None => self.id.clone(),
        }
    }
}

/// Every message with the files that use it (relative paths, sorted).
pub type Messages = BTreeMap<Message, Vec<String>>;

/// Scans `src/**/*.rs` and `ui/**/*.slint` under `root`.
pub fn scan(root: &Path) -> Messages {
    let mut found = Messages::new();
    let mut files = Vec::new();
    collect(&root.join("src"), "rs", &mut files);
    collect(&root.join("ui"), "slint", &mut files);
    files.sort();
    for file in files {
        let text = fs::read_to_string(&file)
            .expect("read source")
            .replace("\r\n", "\n");
        let rel = file
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let messages = if rel.ends_with(".rs") {
            scan_rust(&text)
        } else {
            scan_slint(&text)
        };
        for message in messages {
            let files = found.entry(message).or_default();
            if !files.contains(&rel) {
                files.push(rel.clone());
            }
        }
    }
    found
}

fn collect(dir: &Path, extension: &str, out: &mut Vec<std::path::PathBuf>) {
    for entry in fs::read_dir(dir).expect("read dir").flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, extension, out);
        } else if path.extension().is_some_and(|e| e == extension) {
            out.push(path);
        }
    }
}

/// Parses a double-quoted literal at `at` (after optional whitespace). Returns the evaluated
/// text and the index after the closing quote.
fn literal(src: &str, at: usize) -> Option<(String, usize)> {
    let bytes = src.as_bytes();
    let mut i = at;
    while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    if bytes.get(i) != Some(&b'"') {
        return None;
    }
    i += 1;
    let mut out = String::new();
    let mut chars = src[i..].char_indices();
    while let Some((offset, c)) = chars.next() {
        match c {
            '"' => return Some((out, i + offset + 1)),
            '\\' => match chars.next()?.1 {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                '\'' => out.push('\''),
                'u' => {
                    let mut hex = String::new();
                    chars.next()?; // '{'
                    for (_, h) in chars.by_ref() {
                        if h == '}' {
                            break;
                        }
                        hex.push(h);
                    }
                    out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                '\n' | '\r' => {
                    // A line continuation swallows the next line's indentation.
                    let rest = &src[i + offset + 2..];
                    let skip = rest.len() - rest.trim_start().len();
                    for _ in 0..rest[..skip].chars().count() {
                        chars.next();
                    }
                }
                other => panic!("unsupported escape \\{other} in a message"),
            },
            c => out.push(c),
        }
    }
    None
}

/// The index after the first top-level comma of the arguments that start at `at`.
fn skip_first_argument(src: &str, at: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut depth = 0usize;
    let mut i = at;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.checked_sub(1)?,
            b',' if depth == 0 => return Some(i + 1),
            b'"' => i = literal(src, i)?.1 - 1,
            _ => {}
        }
        i += 1;
    }
    None
}

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// `tr!(lang, "id" ...)`, `tr!(lang, "context" => "id" ...)` and `ntr!(lang, "one", "other", n)`.
pub fn scan_rust(src: &str) -> Vec<Message> {
    let mut out = Vec::new();
    let mut offset = 0;
    for line in src.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if !trimmed.starts_with("//") {
            for name in ["ntr!(", "tr!("] {
                let mut from = 0;
                while let Some(found) = line[from..].find(name) {
                    let start = from + found;
                    from = start + name.len();
                    if start > 0 && is_ident(line.as_bytes()[start - 1]) {
                        continue;
                    }
                    let args = offset + from;
                    if let Some(message) = rust_message(src, args, name == "ntr!(") {
                        out.push(message);
                    }
                }
            }
        }
        offset += line.len();
    }
    out
}

fn rust_message(src: &str, args: usize, plural: bool) -> Option<Message> {
    let after_language = skip_first_argument(src, args)?;
    let (first, end) = literal(src, after_language)?;
    let rest = src[end..].trim_start();
    if plural {
        let comma = src[end..].find(',')? + end + 1;
        let (second, _) = literal(src, comma)?;
        return Some(Message {
            context: None,
            id: first,
            plural: Some(second),
        });
    }
    if let Some(after_arrow) = rest.strip_prefix("=>") {
        let at = src.len() - after_arrow.len();
        let (id, _) = literal(src, at)?;
        return Some(Message {
            context: Some(first),
            id,
            plural: None,
        });
    }
    Some(Message {
        context: None,
        id: first,
        plural: None,
    })
}

/// `@tr("id")`, `@tr("context" => "id")` and `@tr("one" | "other" % n)`.
pub fn scan_slint(src: &str) -> Vec<Message> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(found) = src[from..].find("@tr(") {
        let args = from + found + 4;
        from = args;
        let Some((first, end)) = literal(src, args) else {
            continue;
        };
        let rest = src[end..].trim_start();
        let message = if let Some(after_arrow) = rest.strip_prefix("=>") {
            let at = src.len() - after_arrow.len();
            let Some((id, end)) = literal(src, at) else {
                continue;
            };
            let plural = src[end..]
                .trim_start()
                .strip_prefix('|')
                .and_then(|p| literal(src, src.len() - p.len()).map(|(plural, _)| plural));
            Message {
                context: Some(first),
                id,
                plural,
            }
        } else if let Some(after_bar) = rest.strip_prefix('|') {
            let plural = literal(src, src.len() - after_bar.len()).map(|(p, _)| p);
            Message {
                context: None,
                id: first,
                plural,
            }
        } else {
            Message {
                context: None,
                id: first,
                plural: None,
            }
        };
        out.push(message);
    }
    out
}
