//! Path normalization and redaction helpers.

use std::path::{Path, PathBuf};

/// Engine lookup key: `/` becomes `\` and ASCII letters are lower-cased
/// (`ArchiveFileSystem::loadIntoDirectoryTree` lower-cases the tokenizer;
/// `rts::less_than_nocase` compares case-insensitively).
pub fn normalize_key(path: &str) -> String {
    path.chars()
        .map(|c| {
            if c == '/' {
                '\\'
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect()
}

/// Case-insensitive `ends_with` on `\`-normalized strings (`endsWithNoCase`).
pub fn ends_with_nocase(path: &str, suffix: &str) -> bool {
    normalize_key(path).ends_with(&normalize_key(suffix))
}

/// File name component after the last `\` or `/` (`getBaseFilename`).
pub fn base_name(path: &str) -> &str {
    match path.rfind(['\\', '/']) {
        Some(i) => &path[i + 1..],
        None => path,
    }
}

/// Relative path from `root` to `path` using `\` separators.
pub fn relative(root: &Path, path: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(rel) => rel.to_string_lossy().replace('/', "\\"),
        Err(_) => path.to_string_lossy().replace('/', "\\"),
    }
}

/// Recursively lists files below `root` whose extension equals `ext`
/// (case-insensitive), like `getFileListInDirectory(..., TRUE)`. Junctions and symbolic links
/// are skipped (neither listed nor entered), so nothing outside the folder is found or moved.
pub fn walk_files(root: &Path, ext: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(root, ext, 0, &mut out);
    out
}

fn walk(dir: &Path, ext: &str, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 32 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        // Never through a junction or symbolic link: what lies behind one is outside the folder.
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if crate::fsutil::is_reparse_point(&path).unwrap_or(true) {
            continue;
        }
        if meta.is_dir() {
            walk(&path, ext, depth + 1, out);
        } else if path
            .extension()
            .map(|e| e.to_string_lossy().eq_ignore_ascii_case(ext))
            .unwrap_or(false)
        {
            out.push(path);
        }
    }
}

/// UTC calendar fields `(year, month, day, hour, minute, second)` of a Unix
/// time (civil-from-days, Howard Hinnant).
pub fn civil_from_secs(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (
        y,
        m,
        d,
        (rem / 3600) as u32,
        (rem % 3600 / 60) as u32,
        (rem % 60) as u32,
    )
}

/// Replaces the Windows user name in any `C:\Users\<name>\` prefix with
/// `<user>` so reports can be shared.
pub fn redact(text: &str) -> String {
    let mut out = text.to_string();
    let mut names: Vec<String> = Vec::new();
    for var in ["USERNAME", "USER"] {
        if let Ok(v) = std::env::var(var)
            && !v.is_empty()
        {
            names.push(v);
        }
    }
    if let Ok(profile) = std::env::var("USERPROFILE")
        && let Some(n) = Path::new(&profile).file_name()
    {
        names.push(n.to_string_lossy().into_owned());
    }
    names.sort();
    names.dedup();
    for name in names {
        out = replace_user_segment(&out, &name);
    }
    out
}

fn replace_user_segment(text: &str, name: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut result = String::with_capacity(text.len());
    let mut i = 0;
    let needle_bs = format!("\\users\\{}", name.to_ascii_lowercase());
    let needle_fs = format!("/users/{}", name.to_ascii_lowercase());
    while i < text.len() {
        let rest = &lower[i..];
        let hit = if rest.starts_with(&needle_bs) {
            Some('\\')
        } else if rest.starts_with(&needle_fs) {
            Some('/')
        } else {
            None
        };
        if let Some(sep) = hit {
            let end = i + needle_bs.len();
            let boundary = text[end..]
                .chars()
                .next()
                .map(|c| c == '\\' || c == '/' || !c.is_alphanumeric())
                .unwrap_or(true);
            if boundary {
                result.push(sep);
                result.push_str(&text[i + 1..i + 6]); // "Users" with original case
                result.push(sep);
                result.push_str("<user>");
                i = end;
                continue;
            }
        }
        let c = text[i..].chars().next().unwrap();
        result.push(c);
        i += c.len_utf8();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_lowercase_backslash() {
        assert_eq!(
            normalize_key("Data/INI/Object/AmericaInfantry.INI"),
            "data\\ini\\object\\americainfantry.ini"
        );
    }

    #[test]
    fn ends_with_nocase_matches_engine_skip() {
        assert!(ends_with_nocase(
            "Data\\INI\\INIZH.big",
            "Data\\INI\\INIZH.big"
        ));
        assert!(ends_with_nocase(
            "sub/data/ini/inizh.BIG",
            "Data\\INI\\INIZH.big"
        ));
        assert!(!ends_with_nocase("INIZH.big", "Data\\INI\\INIZH.big"));
    }

    #[test]
    fn base_name_uses_last_separator() {
        assert_eq!(
            base_name("C:\\a/b\\500_900_CommunityPatch_CoreINI.big"),
            "500_900_CommunityPatch_CoreINI.big"
        );
        assert_eq!(base_name("x.big"), "x.big");
    }

    #[test]
    fn redacts_user_segment_only_at_boundary() {
        assert_eq!(
            replace_user_segment("C:\\Users\\bob\\Documents", "bob"),
            "C:\\Users\\<user>\\Documents"
        );
        assert_eq!(
            replace_user_segment("C:/Users/Bob/x", "bob"),
            "C:/Users/<user>/x"
        );
        assert_eq!(
            replace_user_segment("C:\\Users\\bobby\\x", "bob"),
            "C:\\Users\\bobby\\x"
        );
    }
}
