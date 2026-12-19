//! Anti-cheat provider availability (`AntiCheatProviderSelectionService`).

pub mod eac;
pub mod eaclog;
pub mod restart;

use crate::game::detect::Game;
use crate::platform::profile::{self, Profile};
use crate::settings::json::{
    ANTICHEAT_EASY, ANTICHEAT_GENERALS_ONLINE, is_built_in_anticheat_value, is_easy_anticheat_value,
};
use std::{fs, path::Path};

/// The folder of the Easy Anti-Cheat plugin under `plugins/`.
const EOS_PLUGIN_FOLDER: &str = "genonline_eos";

/// An empty suffix names no library, so a client without plugins finds none.
fn has_library(directory: &Path, suffix: &str) -> bool {
    if suffix.is_empty() {
        return false;
    }
    let suffix = suffix.to_ascii_lowercase();
    fs::read_dir(directory).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with(&suffix)
                && entry.path().is_file()
        })
    })
}

/// The EOS plugin folder holds at least one library of the platform and its `plugin.manifest`.
pub fn eos_plugin_installed(game_dir: &Path) -> bool {
    let directory = game_dir.join("plugins").join(EOS_PLUGIN_FOLDER);
    directory.join("plugin.manifest").is_file()
        && has_library(&directory, profile::Active::LIBRARY_SUFFIX)
}

/// Easy Anti-Cheat (either name) is available with the EOS plugin, and the built-in anti-cheat
/// (either name) with the new client, which has it built in. Names containing separators are
/// never available.
pub fn is_available(game_dir: &Path, provider: &str) -> bool {
    if provider.trim().is_empty() || provider.contains(['/', '\\', ':']) || provider == ".." {
        return false;
    }
    if is_easy_anticheat_value(provider) {
        return eos_plugin_installed(game_dir);
    }
    is_built_in_anticheat_value(provider) && new_client_installed(game_dir)
}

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

pub fn installed(game_dir: &Path) -> Vec<&'static str> {
    PROVIDERS
        .into_iter()
        .filter(|provider| is_available(game_dir, provider))
        .collect()
}

pub fn preferred_available(game_dir: &Path) -> &'static str {
    if is_available(game_dir, ANTICHEAT_EASY) {
        ANTICHEAT_EASY
    } else {
        ANTICHEAT_GENERALS_ONLINE
    }
}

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

    fn library(stem: &str) -> String {
        format!("{stem}{}", profile::Active::LIBRARY_SUFFIX)
    }

    #[test]
    fn the_eos_plugin_and_the_renamed_client_are_found() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!eos_plugin_installed(dir.path()));
        assert!(!new_client_installed(dir.path()));
        provider(dir.path(), "genonline_eos", &[&library("genonline_eos")]);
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

    #[test]
    fn only_a_library_with_the_suffix_of_the_platform_counts() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("genonline_eos.so"), "x").unwrap();
        assert!(!has_library(dir.path(), ".dylib"));
        assert!(!has_library(dir.path(), ""));
        fs::write(dir.path().join("GENONLINE_EOS.DYLIB"), "x").unwrap();
        assert!(has_library(dir.path(), ".dylib"));
        fs::create_dir(dir.path().join("folder.dll")).unwrap();
        assert!(!has_library(dir.path(), ".dll"));
    }

    /// Turning EOS P2P on without the plugin installs it through Repair, when Options may.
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
    fn the_eos_plugin_makes_easy_anticheat_available() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!is_available(dir.path(), "easyanticheat"));
        assert!(!is_available(dir.path(), "genonline_eos"));
        provider(
            dir.path(),
            "genonline_eos",
            &[
                &library("genonline_eos"),
                &library("EOSSDK-Shipping"),
                "plugin.manifest",
                "plugin.manifest.minisig",
            ],
        );
        assert!(is_available(dir.path(), "easyanticheat"));
        assert!(is_available(dir.path(), "GenOnline_EOS"));
        assert!(!is_available(dir.path(), ""));
        assert!(!is_available(dir.path(), ".."));
        assert!(!is_available(dir.path(), "..\\plugins\\genonline_eos"));
        assert_eq!(preferred_available(dir.path()), "easyanticheat");
        assert_eq!(display_name("genonline_eos"), "Easy Anti-Cheat");
        assert_eq!(display_name("genonline_anticheat"), "GenOnline Anti-Cheat");
    }

    #[test]
    fn the_built_in_anticheat_needs_the_new_client() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!is_available(dir.path(), "goanticheat"));
        assert!(!is_available(dir.path(), "genonline_anticheat"));
        fs::write(dir.path().join(Game::ZeroHour.client_exe()), "x").unwrap();
        assert!(is_available(dir.path(), "goanticheat"));
        assert!(is_available(dir.path(), "genonline_anticheat"));
        assert_eq!(installed(dir.path()), vec!["goanticheat"]);
    }

    #[test]
    fn resolution_prefers_configured_then_eac_then_builtin() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(resolve(dir.path(), Some("easyanticheat")), "goanticheat");
        assert_eq!(resolve(dir.path(), None), "goanticheat");
        fs::write(dir.path().join(Game::ZeroHour.client_exe()), "x").unwrap();
        provider(
            dir.path(),
            "genonline_eos",
            &[&library("b"), "plugin.manifest"],
        );
        assert_eq!(resolve(dir.path(), Some("goanticheat")), "goanticheat");
        assert_eq!(resolve(dir.path(), Some("missing")), "easyanticheat");
        assert_eq!(resolve(dir.path(), None), "easyanticheat");
    }
}
