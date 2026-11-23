//! Anti-cheat provider availability (`AntiCheatProviderSelectionService`, porting spec section 7).

use crate::settings::json::{
    ANTICHEAT_EASY, ANTICHEAT_GENERALS_ONLINE, is_built_in_anticheat_value,
    is_easy_anticheat_value,
};
use crate::detect::Game;
use std::{fs, path::Path};

/// The folders of the Easy Anti-Cheat plugin under `plugins/`, newest name first: the renamed
/// client's EOS plugin, then the legacy plugin.
pub const EOS_PLUGIN_FOLDERS: [&str; 2] = ["genonline_eos", "easyanticheat"];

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

/// A plugin folder `plugins/<name>` holding at least one `.dll` and its manifest: a `.json` for
/// the legacy plugins, `plugin.manifest` for the renamed client's EOS plugin (`genonline_eos`).
fn has_plugin(game_dir: &Path, name: &str) -> bool {
    let directory = game_dir.join("plugins").join(name);
    let manifest = if name.eq_ignore_ascii_case(EOS_PLUGIN_FOLDERS[0]) {
        directory.join("plugin.manifest").is_file()
    } else {
        has_extension(&directory, "json")
    };
    directory.is_dir() && has_extension(&directory, "dll") && manifest
}

/// A provider is available when its plugin is installed: `plugins/<provider>` holds at least one
/// `.json` and one `.dll`. Easy Anti-Cheat (either name) counts with either EOS plugin folder; the
/// built-in anti-cheat (either name) also counts when the renamed client is installed, which has
/// it built in and no plugin folder. Names containing separators are never available (they would
/// leave the plugins folder).
pub fn is_available(game_dir: &Path, provider: &str) -> bool {
    if provider.trim().is_empty() || provider.contains(['/', '\\', ':']) || provider == ".." {
        return false;
    }
    if is_easy_anticheat_value(provider) {
        return EOS_PLUGIN_FOLDERS
            .iter()
            .any(|folder| has_plugin(game_dir, folder));
    }
    if is_built_in_anticheat_value(provider) {
        return has_plugin(game_dir, ANTICHEAT_GENERALS_ONLINE) || new_client_installed(game_dir);
    }
    has_plugin(game_dir, provider)
}

/// The renamed client's EOS plugin (`plugins/genonline_eos` with a `.dll` and `plugin.manifest`),
/// which EOS P2P needs, is installed in `game_dir`.
pub fn eos_plugin_installed(game_dir: &Path) -> bool {
    has_plugin(game_dir, EOS_PLUGIN_FOLDERS[0])
}

/// The renamed client (`genonline_zerohour.exe`), the one with EOS P2P, is in `game_dir`.
pub fn new_client_installed(game_dir: &Path) -> bool {
    game_dir.join(Game::ZeroHour.client_exe()).is_file()
}

/// Options' EOS P2P switch was turned `on`: the plugin it needs comes through Repair right away
/// when it is missing and Options can start one. Turning it off leaves the files.
pub fn eos_p2p_needs_repair(on: bool, plugin_installed: bool, options_enabled: bool) -> bool {
    on && !plugin_installed && options_enabled
}

/// The providers the launcher knows, in the order they are offered.
pub const PROVIDERS: [&str; 2] = [ANTICHEAT_EASY, ANTICHEAT_GENERALS_ONLINE];

/// The name of a provider for the UI (product names, not translated).
pub fn display_name(provider: &str) -> &'static str {
    if is_easy_anticheat_value(provider) {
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
    fn the_eos_plugin_and_the_renamed_client_are_found() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!eos_plugin_installed(dir.path()));
        assert!(!new_client_installed(dir.path()));
        // The legacy plugin folder is not the renamed client's EOS plugin.
        provider(dir.path(), "easyanticheat", &["a.dll", "a.json"]);
        assert!(!eos_plugin_installed(dir.path()));
        provider(dir.path(), "genonline_eos", &["genonline_eos.dll"]);
        assert!(!eos_plugin_installed(dir.path()));
        provider(dir.path(), "genonline_eos", &["plugin.manifest"]);
        assert!(eos_plugin_installed(dir.path()));
        fs::write(
            dir.path().join(Game::ZeroHour.client_exe()),
            "inert test fixture",
        )
        .unwrap();
        assert!(new_client_installed(dir.path()));
    }

    /// S5: turning EOS P2P on without the plugin installs it through Repair, when Options may.
    #[test]
    fn turning_eos_p2p_on_without_the_plugin_needs_a_repair() {
        assert!(eos_p2p_needs_repair(true, false, true));
        assert!(!eos_p2p_needs_repair(true, true, true));
        assert!(!eos_p2p_needs_repair(true, false, false));
        // Off only stops the client loading the files.
        assert!(!eos_p2p_needs_repair(false, false, true));
        assert!(!eos_p2p_needs_repair(false, true, true));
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
        // plugin.manifest stands in for the .json only in the renamed EOS plugin's folder.
        provider(dir.path(), "goanticheat", &["a.dll", "plugin.manifest"]);
        assert!(!is_available(dir.path(), "goanticheat"));
        assert!(!is_available(dir.path(), ".."));
    }

    #[test]
    fn the_eos_plugin_counts_under_its_new_and_old_folder() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!is_available(dir.path(), "easyanticheat"));
        assert!(!is_available(dir.path(), "genonline_eos"));
        // The layout the client loads (client session, 2026-11-14): no .json, a plugin.manifest.
        provider(
            dir.path(),
            "genonline_eos",
            &[
                "genonline_eos.dll",
                "EOSSDK-Win32-Shipping.dll",
                "plugin.manifest",
                "plugin.manifest.minisig",
            ],
        );
        assert!(is_available(dir.path(), "easyanticheat"));
        assert!(is_available(dir.path(), "GenOnline_EOS"));
        assert_eq!(preferred_available(dir.path()), "easyanticheat");
        assert_eq!(display_name("genonline_eos"), "Easy Anti-Cheat");
        assert_eq!(display_name("genonline_anticheat"), "GenOnline Anti-Cheat");
    }

    #[test]
    fn the_built_in_anticheat_needs_its_plugin_or_the_new_client() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!is_available(dir.path(), "goanticheat"));
        assert!(!is_available(dir.path(), "genonline_anticheat"));
        // The renamed client has the anti-cheat built in; it has no plugin folder.
        fs::write(dir.path().join("genonline_zerohour.exe"), "x").unwrap();
        assert!(is_available(dir.path(), "goanticheat"));
        assert!(is_available(dir.path(), "genonline_anticheat"));
        assert_eq!(installed(dir.path()), vec!["goanticheat"]);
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
