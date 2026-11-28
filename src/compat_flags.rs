//! Windows compatibility settings that stop Easy Anti-Cheat from starting the game: "Run this
//! program as an administrator" (error 740) and the compatibility modes. They live in the
//! `Layers` key, one `REG_SZ` per exe path, as a space separated token list that may start with
//! a marker token such as `~` or `$`. Only those tokens are removed, from our own exes.

use crate::{
    detect::Game,
    layout::{self, Location},
    log,
    paths::AppPaths,
    registry::{self, Hive, View},
    settings::json::{LEGACY_LIVE_EAC_LAUNCHER, LEGACY_LIVE_EXE, LEGACY_TEST_EXE},
};
use std::{
    io,
    path::{Path, PathBuf},
};

const AREA: &str = "Compatibility";
pub const LAYERS_KEY: &str = r"Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\Layers";
/// The Easy Anti-Cheat bootstrapper of the legacy client under its renamed name.
const RENAMED_EAC_LAUNCHER: &str = "eac_launch_genonline.exe";

/// `RUNASADMIN` and the compatibility modes up to Windows 8.1.
const HARMFUL: [&str; 16] = [
    "RUNASADMIN",
    "WIN95",
    "WIN98",
    "WIN2000",
    "NT4SP5",
    "WINXP",
    "WINXPSP2",
    "WINXPSP3",
    "WINSRV03SP1",
    "WINSRV08SP1",
    "VISTARTM",
    "VISTASP1",
    "VISTASP2",
    "WIN7RTM",
    "WIN8RTM",
    "WIN81RTM",
];

fn is_harmful(token: &str) -> bool {
    HARMFUL.iter().any(|h| h.eq_ignore_ascii_case(token))
}

/// The harmful tokens of a layer string, as written.
pub fn harmful_tokens(data: &str) -> Vec<&str> {
    data.split_whitespace().filter(|t| is_harmful(t)).collect()
}

/// A marker is the leading `~` or `$` style token, which is not a setting itself.
fn is_marker(token: &str) -> bool {
    !token.starts_with(|c: char| c.is_ascii_alphanumeric())
}

/// The layer string without its harmful tokens: `None` when nothing changes, `Some("")` when
/// nothing but a marker is left and the value should be deleted.
pub fn clean_layer(data: &str) -> Option<String> {
    if harmful_tokens(data).is_empty() {
        return None;
    }
    let kept: Vec<&str> = data.split_whitespace().filter(|t| !is_harmful(t)).collect();
    if kept.iter().all(|t| is_marker(t)) {
        return Some(String::new());
    }
    Some(kept.join(" "))
}

/// One hive of the `Layers` key.
pub trait Store {
    fn values(&self) -> io::Result<Vec<(String, String)>>;
    fn set(&self, name: &str, data: &str) -> io::Result<()>;
    fn delete(&self, name: &str) -> io::Result<()>;
}

/// The real registry, in the native 64-bit view where Windows keeps these entries.
pub struct SystemStore(pub Hive);

impl SystemStore {
    pub const CURRENT_USER: Self = Self(Hive::CurrentUser);
    pub const LOCAL_MACHINE: Self = Self(Hive::LocalMachine);

    pub fn scope(&self) -> &'static str {
        match self.0 {
            Hive::CurrentUser => "current user",
            Hive::LocalMachine => "all users",
        }
    }
}

impl Store for SystemStore {
    fn values(&self) -> io::Result<Vec<(String, String)>> {
        registry::string_values(self.0, View::Registry64, LAYERS_KEY)
    }
    fn set(&self, name: &str, data: &str) -> io::Result<()> {
        registry::write_string(self.0, View::Registry64, LAYERS_KEY, name, data)
    }
    fn delete(&self, name: &str) -> io::Result<()> {
        registry::delete_value(self.0, View::Registry64, LAYERS_KEY, name)
    }
}

/// A store with nothing in it, for tests of code that must never reach the machine.
pub struct NoStore;

impl Store for NoStore {
    fn values(&self) -> io::Result<Vec<(String, String)>> {
        Ok(Vec::new())
    }
    fn set(&self, _name: &str, _data: &str) -> io::Result<()> {
        Ok(())
    }
    fn delete(&self, _name: &str) -> io::Result<()> {
        Ok(())
    }
}

fn lowercase_paths(exes: &[PathBuf]) -> Vec<String> {
    exes.iter()
        .map(|exe| exe.to_string_lossy().to_lowercase())
        .collect()
}

/// The entries of `exes` that carry harmful tokens: the exe path as stored and the tokens.
pub fn find(store: &dyn Store, exes: &[PathBuf]) -> io::Result<Vec<(String, Vec<String>)>> {
    let wanted = lowercase_paths(exes);
    Ok(store
        .values()?
        .into_iter()
        .filter(|(name, _)| wanted.contains(&name.to_lowercase()))
        .filter_map(|(name, data)| {
            let tokens: Vec<String> = harmful_tokens(&data)
                .into_iter()
                .map(str::to_owned)
                .collect();
            (!tokens.is_empty()).then_some((name, tokens))
        })
        .collect())
}

/// Removes the harmful tokens from the entries of `exes` and logs each change. A failure is a
/// warning, never an error for the caller. Returns the exe paths that changed.
pub fn clean(store: &dyn Store, scope: &str, exes: &[PathBuf]) -> Vec<String> {
    let wanted = lowercase_paths(exes);
    let values = match store.values() {
        Ok(values) => values,
        Err(error) => {
            log::warning(
                AREA,
                &format!("The compatibility settings ({scope}) could not be read: {error}"),
            );
            return Vec::new();
        }
    };
    let mut changed = Vec::new();
    for (name, data) in values {
        if !wanted.contains(&name.to_lowercase()) {
            continue;
        }
        let Some(cleaned) = clean_layer(&data) else {
            continue;
        };
        let result = if cleaned.is_empty() {
            store.delete(&name)
        } else {
            store.set(&name, &cleaned)
        };
        match result {
            Ok(()) => {
                log::info(
                    AREA,
                    &format!(
                        "Removed {} from the compatibility settings of {name} ({scope})",
                        harmful_tokens(&data).join(", ")
                    ),
                );
                changed.push(name);
            }
            Err(error) => log::warning(
                AREA,
                &format!(
                    "The compatibility settings of {name} ({scope}) were not changed: {error}"
                ),
            ),
        }
    }
    changed
}

/// Our exes in the `live` and `test` folders of `game_folders`, plus the legacy client in
/// `retail` for Zero Hour.
fn exes(game: Game, retail: &Path, game_folders: &[PathBuf]) -> Vec<PathBuf> {
    let mut exes = Vec::new();
    if game == Game::ZeroHour && !retail.as_os_str().is_empty() {
        for name in [
            LEGACY_LIVE_EXE,
            LEGACY_TEST_EXE,
            LEGACY_LIVE_EAC_LAUNCHER,
            RENAMED_EAC_LAUNCHER,
        ] {
            exes.push(retail.join(name));
        }
    }
    let names = [
        game.client_exe(),
        game.protected_exe(),
        format!("genonline_{}_test.exe", game.machine_name()),
    ];
    for folder in game_folders {
        for channel in [layout::LIVE_FOLDER, layout::TEST_FOLDER] {
            exes.extend(names.iter().map(|name| folder.join(channel).join(name)));
        }
    }
    exes
}

/// Our exes of `game` that the launcher resolves for the player: both install locations.
pub fn user_exes(paths: &AppPaths, game: Game, retail: &Path) -> Vec<PathBuf> {
    let mut folders = vec![layout::game_folder(paths, game, Location::AppData, retail)];
    if !retail.as_os_str().is_empty() {
        folders.push(layout::game_folder(
            paths,
            game,
            Location::InsideRetail,
            retail,
        ));
    }
    exes(game, retail, &folders)
}

/// Our exes of `game` in one retail folder, which is all the elevated helper resolves itself.
pub fn retail_exes(game: Game, retail: &Path) -> Vec<PathBuf> {
    exes(game, retail, &[retail.join(layout::INSIDE_RETAIL_NAME)])
}

/// Cleans the player's own entries. One read of the `Layers` key.
pub fn clean_current_user(paths: &AppPaths, game: Game, retail: &Path) {
    let store = SystemStore::CURRENT_USER;
    clean(&store, store.scope(), &user_exes(paths, game, retail));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn only_run_as_administrator_deletes_the_value() {
        assert_eq!(clean_layer("~ RUNASADMIN").as_deref(), Some(""));
        assert_eq!(clean_layer("RUNASADMIN").as_deref(), Some(""));
    }

    #[test]
    fn a_compatibility_mode_goes_and_the_marker_and_other_tokens_stay() {
        assert_eq!(
            clean_layer("~ WINXPSP3 HIGHDPIAWARE").as_deref(),
            Some("~ HIGHDPIAWARE")
        );
        assert_eq!(
            clean_layer("$ RUNASADMIN DPIUNAWARE WIN7RTM DISABLEDXMAXIMIZEDWINDOWEDMODE")
                .as_deref(),
            Some("$ DPIUNAWARE DISABLEDXMAXIMIZEDWINDOWEDMODE")
        );
    }

    #[test]
    fn harmless_settings_are_left_alone() {
        assert_eq!(clean_layer("~ HIGHDPIAWARE"), None);
        assert_eq!(clean_layer("~ DPIUNAWARE WINXPLIKE"), None);
        assert_eq!(clean_layer(""), None);
    }

    #[test]
    fn tokens_match_in_any_case_and_extra_spaces_collapse() {
        assert_eq!(
            clean_layer("~   runasadmin   HighDpiAware  winxpsp3 ").as_deref(),
            Some("~ HighDpiAware")
        );
        assert_eq!(clean_layer("~ WinXP").as_deref(), Some(""));
    }

    #[derive(Default)]
    struct Memory(Mutex<Vec<(String, String)>>);

    impl Memory {
        fn with(entries: &[(&str, &str)]) -> Self {
            Self(Mutex::new(
                entries
                    .iter()
                    .map(|(name, data)| ((*name).into(), (*data).into()))
                    .collect(),
            ))
        }
        fn all(&self) -> Vec<(String, String)> {
            self.0.lock().unwrap().clone()
        }
    }

    impl Store for Memory {
        fn values(&self) -> io::Result<Vec<(String, String)>> {
            Ok(self.all())
        }
        fn set(&self, name: &str, data: &str) -> io::Result<()> {
            for entry in self.0.lock().unwrap().iter_mut().filter(|e| e.0 == name) {
                entry.1 = data.into();
            }
            Ok(())
        }
        fn delete(&self, name: &str) -> io::Result<()> {
            self.0.lock().unwrap().retain(|e| e.0 != name);
            Ok(())
        }
    }

    fn zero_hour_exes() -> Vec<PathBuf> {
        retail_exes(Game::ZeroHour, Path::new(r"C:\Games\Zero Hour"))
    }

    #[test]
    fn the_store_clean_touches_only_our_exes() {
        let protected = r"C:\Games\Zero Hour\genonline\live\genonline_zerohour_protected.exe";
        let store = Memory::with(&[
            (
                r"C:\Games\Zero Hour\GeneralsOnlineZH_60.exe",
                "~ RUNASADMIN HIGHDPIAWARE",
            ),
            (r"C:\Games\Zero Hour\eac_launch_genonline.exe", "~ WINXPSP3"),
            (protected, "~ RUNASADMIN"),
            (r"C:\Games\Other\game.exe", "~ RUNASADMIN WINXP"),
            (r"C:\Games\Zero Hour\generals.exe", "~ RUNASADMIN"),
        ]);

        let changed = clean(&store, "test", &zero_hour_exes());

        assert_eq!(changed.len(), 3);
        assert_eq!(
            store.all(),
            [
                (
                    r"C:\Games\Zero Hour\GeneralsOnlineZH_60.exe".to_owned(),
                    "~ HIGHDPIAWARE".to_owned()
                ),
                (
                    r"C:\Games\Other\game.exe".to_owned(),
                    "~ RUNASADMIN WINXP".to_owned()
                ),
                (
                    r"C:\Games\Zero Hour\generals.exe".to_owned(),
                    "~ RUNASADMIN".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn exe_paths_match_case_insensitively() {
        let store = Memory::with(&[(r"c:\GAMES\zero hour\generalsonlinezh_60.EXE", "~ WIN98")]);
        assert_eq!(clean(&store, "test", &zero_hour_exes()).len(), 1);
        assert!(store.all().is_empty());
    }

    #[test]
    fn find_reports_the_tokens_without_changing_anything() {
        let store = Memory::with(&[(
            r"C:\Games\Zero Hour\GeneralsOnlineZH_60.exe",
            "~ RUNASADMIN WINXPSP3 HIGHDPIAWARE",
        )]);
        let found = find(&store, &zero_hour_exes()).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1, ["RUNASADMIN", "WINXPSP3"]);
        assert!(store.all()[0].1.contains("RUNASADMIN"));
    }

    #[test]
    fn generals_has_no_legacy_exe_and_zero_hour_has_all_the_names() {
        let generals = retail_exes(Game::Generals, Path::new(r"C:\G"));
        assert!(
            generals
                .iter()
                .all(|p| !p.to_string_lossy().contains("GeneralsOnlineZH"))
        );
        assert!(
            generals
                .iter()
                .any(|p| p.ends_with("genonline_generals_protected.exe"))
        );
        let zero_hour = zero_hour_exes();
        for name in [
            LEGACY_LIVE_EXE,
            LEGACY_TEST_EXE,
            LEGACY_LIVE_EAC_LAUNCHER,
            RENAMED_EAC_LAUNCHER,
            "genonline_zerohour.exe",
            "genonline_zerohour_test.exe",
        ] {
            assert!(zero_hour.iter().any(|p| p.ends_with(name)), "{name}");
        }
    }
}
