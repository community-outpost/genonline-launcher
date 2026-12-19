//! The `data.exclude` list of `settings.client.json`, read as the client reads it in
//! `GenOnlineSettings::Data_ExcludePaths` and matched as `PathExcludeList` in FileSystem.cpp does.
//!
//! An entry starts with `game:` or `user:` or is an absolute path, and an entry with neither gets `game:`.
//! `*` matches any text, folders included, `?` one character, and an entry ending in a slash matches the
//! folder and everything in it. Case and slash direction do not matter.

/// The patterns of the valid entries. An entry that is not valid is left out, as the client does.
#[derive(Debug, Clone, Default)]
pub struct ExcludeList {
    patterns: Vec<String>,
}

fn normalize(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c == '/' {
                '\\'
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect()
}

fn strip_current_folder(value: &str) -> &str {
    let mut rest = value;
    while let Some(stripped) = rest.strip_prefix(".\\") {
        rest = stripped;
    }
    rest
}

fn is_absolute(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() > 2
        && ((b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\')
            || value.starts_with("\\\\"))
}

/// `Data_ExcludePaths`: an entry with neither prefix nor drive or share gets `game:`.
fn with_base(entry: &str) -> String {
    let prefix = entry.get(..5).unwrap_or("");
    let has_base = prefix.eq_ignore_ascii_case("game:") || prefix.eq_ignore_ascii_case("user:");
    let b = entry.as_bytes();
    let absolute =
        (b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/'))
            || (b.len() > 1 && matches!(b[0], b'\\' | b'/') && matches!(b[1], b'\\' | b'/'));
    if has_base || absolute {
        entry.to_owned()
    } else {
        format!("game:{entry}")
    }
}

/// `PathExcludeList::parse`, `None` for an entry the client rejects.
fn parse(text: &str) -> Option<String> {
    let value = normalize(text.trim_matches(|c: char| c.is_ascii_whitespace()));
    if value.is_empty()
        || value
            .chars()
            .any(|c| (c as u32) < 32 || "<>\"|".contains(c))
    {
        return None;
    }
    let (prefix, mut rest) = if value.starts_with("game:") || value.starts_with("user:") {
        let rest = strip_current_folder(&value[5..]).to_owned();
        if rest.is_empty() || rest.starts_with('\\') || rest.contains(':') {
            return None;
        }
        (value[..5].to_owned(), rest)
    } else if is_absolute(&value) {
        (String::new(), value)
    } else {
        return None;
    };
    if rest.split('\\').any(|part| part == "..") {
        return None;
    }
    if rest.ends_with('\\') {
        rest.push('*');
    }
    Some(prefix + &rest)
}

/// `PathExcludeList::makeKey` with one argument, which `matchesPath` uses, so a `user:` entry
/// never matches a path the client checks.
fn key(path: &str) -> String {
    let value = normalize(path);
    let value = strip_current_folder(&value);
    if is_absolute(value) {
        value.to_owned()
    } else {
        format!("game:{value}")
    }
}

/// `matchesExcludePattern`, a `*` and `?` wildcard match that backtracks to the last star.
fn wildcard(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        if p < pattern.len() && pattern[p] == b'*' {
            p += 1;
            star = Some((p, t));
        } else if p < pattern.len() && (pattern[p] == b'?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if let Some((sp, st)) = star {
            p = sp;
            t = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

impl ExcludeList {
    pub fn new<S: AsRef<str>>(entries: &[S]) -> Self {
        Self {
            patterns: entries
                .iter()
                .filter_map(|entry| parse(&with_base(entry.as_ref())))
                .collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    /// `path` is relative to the game folder or absolute, as the client names an archive or loose file.
    pub fn matches_path(&self, path: &str) -> bool {
        let key = key(path);
        self.patterns
            .iter()
            .any(|pattern| wildcard(pattern.as_bytes(), key.as_bytes()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(entries: &[&str]) -> ExcludeList {
        ExcludeList::new(entries)
    }

    #[test]
    fn a_bare_entry_is_relative_to_the_game_folder() {
        let l = list(&["Mods/Extra.big"]);
        assert!(l.matches_path("mods\\extra.big"));
        assert!(l.matches_path(".\\Mods\\EXTRA.BIG"));
        assert!(!l.matches_path("Extra.big"));
    }

    #[test]
    fn wildcards_span_folders_and_a_trailing_slash_takes_the_folder() {
        assert!(list(&["game:*.big"]).matches_path("Data\\Sub\\x.big"));
        assert!(list(&["game:?.big"]).matches_path("a.big"));
        assert!(!list(&["game:?.big"]).matches_path("ab.big"));
        let folder = list(&["game:Data/INI/Object/"]);
        assert!(folder.matches_path("Data\\INI\\Object\\Tank.ini"));
        assert!(!folder.matches_path("Data\\INI\\Weapon.ini"));
    }

    #[test]
    fn absolute_entries_match_absolute_paths() {
        let l = list(&["D:/Games/Generals/Extra.big"]);
        assert!(l.matches_path("d:\\games\\generals\\extra.big"));
        assert!(!l.matches_path("Extra.big"));
        assert!(list(&["\\\\server\\share\\*"]).matches_path("\\\\Server\\Share\\a.big"));
    }

    #[test]
    fn user_entries_never_match_what_the_client_checks() {
        assert!(!list(&["user:*"]).matches_path("x.big"));
    }

    #[test]
    fn invalid_entries_are_left_out() {
        for entry in [
            "",
            "   ",
            "game:",
            "game:\\x",
            "game:..\\x.big",
            "game:a|b",
            "game:c:x",
        ] {
            assert!(list(&[entry]).is_empty(), "{entry:?}");
        }
        assert!(!list(&["", "game:x.big"]).is_empty());
    }
}
