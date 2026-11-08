//! Anti-cheat provider availability (`AntiCheatProviderSelectionService`, porting spec section 7).

use crate::settings::json::{ANTICHEAT_EASY, ANTICHEAT_GENERALS_ONLINE};
use std::{fs, path::Path};

fn has_extension(directory: &Path, extension: &str) -> bool {
    fs::read_dir(directory).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|entry| {
            entry
                .path()
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case(extension))
                && entry.path().is_file()
        })
    })
}

/// A provider is available when `plugins/<provider>` holds at least one `.json` and one `.dll`.
/// Names containing separators are never available (they would leave the plugins folder).
pub fn is_available(game_dir: &Path, provider: &str) -> bool {
    if provider.trim().is_empty() || provider.contains(['/', '\\', ':']) || provider == ".." {
        return false;
    }
    let directory = game_dir.join("plugins").join(provider);
    directory.is_dir() && has_extension(&directory, "json") && has_extension(&directory, "dll")
}

/// The providers the launcher knows, in the order they are offered.
pub const PROVIDERS: [&str; 2] = [ANTICHEAT_EASY, ANTICHEAT_GENERALS_ONLINE];

/// The name of a provider for the UI (product names, not translated).
pub fn display_name(provider: &str) -> &'static str {
    if provider.eq_ignore_ascii_case(ANTICHEAT_EASY) {
        "Easy Anti-Cheat"
    } else {
        "GenOnline Anti-Cheat"
    }
}

/// The known providers installed in `game_dir`, in [`PROVIDERS`] order.
pub fn installed(game_dir: &Path) -> Vec<&'static str> {
    PROVIDERS
        .into_iter()
        .filter(|provider| is_available(game_dir, provider))
        .collect()
}

/// Easy Anti-Cheat when available, else the built-in provider (also the final fallback).
pub fn preferred_available(game_dir: &Path) -> &'static str {
    if is_available(game_dir, ANTICHEAT_EASY) {
        ANTICHEAT_EASY
    } else {
        ANTICHEAT_GENERALS_ONLINE
    }
}

/// The configured provider when it is available, otherwise the preferred available one.
pub fn resolve(game_dir: &Path, configured: Option<&str>) -> String {
    match configured {
        Some(provider) if is_available(game_dir, provider) => provider.to_owned(),
        _ => preferred_available(game_dir).to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(dir: &Path, name: &str, files: &[&str]) {
        let p = dir.join("plugins").join(name);
        fs::create_dir_all(&p).unwrap();
        for f in files {
            fs::write(p.join(f), "x").unwrap();
        }
    }

    #[test]
    fn availability_needs_json_and_dll() {
        let dir = tempfile::tempdir().unwrap();
        provider(dir.path(), "easyanticheat", &["easyanticheat.json"]);
        assert!(!is_available(dir.path(), "easyanticheat"));
        provider(dir.path(), "easyanticheat", &["EasyAntiCheat.DLL"]);
        assert!(is_available(dir.path(), "easyanticheat"));
        assert!(!is_available(dir.path(), "goanticheat"));
        assert!(!is_available(dir.path(), ""));
        assert!(!is_available(dir.path(), "..\\plugins\\easyanticheat"));
        assert!(!is_available(dir.path(), ".."));
    }

    #[test]
    fn resolution_prefers_configured_then_eac_then_builtin() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(resolve(dir.path(), Some("easyanticheat")), "goanticheat");
        assert_eq!(resolve(dir.path(), None), "goanticheat");
        provider(dir.path(), "goanticheat", &["a.json", "a.dll"]);
        provider(dir.path(), "easyanticheat", &["b.json", "b.dll"]);
        assert_eq!(resolve(dir.path(), Some("goanticheat")), "goanticheat");
        assert_eq!(resolve(dir.path(), Some("missing")), "easyanticheat");
        assert_eq!(resolve(dir.path(), None), "easyanticheat");
    }
}
