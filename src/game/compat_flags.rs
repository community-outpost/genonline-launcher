//! Windows compatibility settings that stop Easy Anti-Cheat from starting the game: "Run this
//! program as an administrator" (error 740) and the compatibility modes. They live in the
//! `Layers` key, one `REG_SZ` per exe path, as a space separated token list that may start with
//! a marker token such as `~` or `$`. Only those tokens are removed, from the launcher's own exes.

use crate::{
    game::{
        detect::Game,
        layout::{self, Location},
        paths::{AppPaths, INSTALLED_EXE},
    },
    platform::{
        log,
        registry::{self, Hive, View},
    },
};
use std::{
    fs, io,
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

/// Returns the layer string without its harmful tokens, or `None` when nothing changes.
/// An empty string means only a marker is left, so the value is deleted.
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

/// The comparable form of an exe path. Windows stores the path as the program was started, so
/// forward slashes, another case, 8.3 short names and links name the same exe.
fn normalized(path: &str) -> String {
    let slashed = path.replace('/', "\\");
    let long = fs::canonicalize(&slashed)
        .ok()
        .map(|real| {
            let real = real.to_string_lossy();
            real.strip_prefix(r"\\?\").unwrap_or(&real).to_owned()
        })
        .unwrap_or(slashed);
    long.to_lowercase()
}

fn normalized_paths(exes: &[PathBuf]) -> Vec<String> {
    exes.iter()
        .map(|exe| normalized(&exe.to_string_lossy()))
        .collect()
}

/// The entries of `exes` that carry harmful tokens: the exe path as stored and the tokens.
pub fn find(store: &dyn Store, exes: &[PathBuf]) -> io::Result<Vec<(String, Vec<String>)>> {
    let wanted = normalized_paths(exes);
    Ok(store
        .values()?
        .into_iter()
        .filter(|(name, _)| wanted.contains(&normalized(name)))
        .filter_map(|(name, data)| {
            let tokens: Vec<String> = harmful_tokens(&data)
                .into_iter()
                .map(str::to_owned)
                .collect();
            (!tokens.is_empty()).then_some((name, tokens))
        })
        .collect())
}

/// A failure is only logged as a warning, never returned as an error.
pub fn clean(store: &dyn Store, scope: &str, exes: &[PathBuf]) -> Vec<String> {
    let wanted = normalized_paths(exes);
    clean_where(store, scope, &|name| wanted.contains(&normalized(name))).0
}

/// The file names of every exe of both games that the launcher runs, in lowercase.
pub fn launcher_exe_names() -> Vec<String> {
    let mut names: Vec<String> = [Game::ZeroHour, Game::Generals]
        .into_iter()
        .flat_map(|game| retail_exes(game, Path::new(r"C:\")))
        .filter_map(|exe| Some(exe.file_name()?.to_string_lossy().to_lowercase()))
        .collect();
    names.push(INSTALLED_EXE.to_owned());
    names.sort();
    names.dedup();
    names
}

/// The harmful tokens of `__COMPAT_LAYER`, the compatibility mode the launcher was started with.
pub fn launcher_compat_layer() -> Vec<String> {
    std::env::var("__COMPAT_LAYER")
        .map(|layer| {
            harmful_tokens(&layer)
                .into_iter()
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The `__COMPAT_LAYER` a child process gets, without the harmful tokens, or `None` when nothing
/// is left, because a child inherits the launcher's compatibility mode through it.
pub fn child_compat_layer(layer: &str) -> Option<String> {
    match clean_layer(layer) {
        None => Some(layer.to_owned()),
        Some(kept) if kept.is_empty() => None,
        Some(kept) => Some(kept),
    }
}

fn has_launcher_exe_name(entry: &str, names: &[String]) -> bool {
    let normalized = normalized(entry);
    normalized
        .rsplit('\\')
        .next()
        .is_some_and(|name| names.iter().any(|known| known == name))
}

/// The elevated repair: removes the harmful tokens of every entry whose exe has one of the
/// launcher's exe names, wherever it lives, because the helper takes no path from the launcher.
/// Returns the entries changed, or every reason an entry or the key could not be changed.
pub fn clean_launcher_exes(store: &dyn Store, scope: &str) -> Result<Vec<String>, String> {
    let names = launcher_exe_names();
    let (changed, failures) =
        clean_where(store, scope, &|name| has_launcher_exe_name(name, &names));
    if failures.is_empty() {
        Ok(changed)
    } else {
        Err(failures.join("; "))
    }
}

/// The harmful all-users entries of `game`'s exes that Play and the repair cannot clean
/// without administrator rights.
pub fn all_users_findings(
    paths: &AppPaths,
    game: Game,
    retail: &Path,
) -> io::Result<Vec<(String, Vec<String>)>> {
    find(&SystemStore::LOCAL_MACHINE, &user_exes(paths, game, retail))
}

/// The entries changed and the reasons of the failures, which are also logged.
fn clean_where(
    store: &dyn Store,
    scope: &str,
    wanted: &dyn Fn(&str) -> bool,
) -> (Vec<String>, Vec<String>) {
    let values = match store.values() {
        Ok(values) => values,
        Err(error) => {
            let why = format!("The compatibility settings ({scope}) could not be read: {error}");
            log::warning(AREA, &why);
            return (Vec::new(), vec![why]);
        }
    };
    let mut changed = Vec::new();
    let mut failures = Vec::new();
    for (name, data) in values {
        if !wanted(&name) {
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
            Err(error) => {
                let why = format!(
                    "The compatibility settings of {name} ({scope}) were not changed: {error}"
                );
                log::warning(AREA, &why);
                failures.push(why);
            }
        }
    }
    (changed, failures)
}

fn exes(game: Game, retail: &Path, game_folders: &[PathBuf]) -> Vec<PathBuf> {
    let mut exes = Vec::new();
    if game == Game::ZeroHour && !retail.as_os_str().is_empty() {
        exes.push(retail.join(RENAMED_EAC_LAUNCHER));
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

/// The launcher itself: the installed copy and the running one, which may be another copy.
fn launcher_exes(paths: &AppPaths) -> Vec<PathBuf> {
    let mut exes = vec![paths.installed_exe()];
    if let Ok(running) = std::env::current_exe()
        && !exes.contains(&running)
    {
        exes.push(running);
    }
    exes
}

/// The exes of `game` that the launcher resolves for the player, in both install locations, and
/// the launcher itself, whose compatibility mode the game inherits.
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
    let mut exes = exes(game, retail, &folders);
    exes.extend(launcher_exes(paths));
    exes
}

/// The exes of `game` in one retail folder, which is all the elevated helper resolves itself.
pub fn retail_exes(game: Game, retail: &Path) -> Vec<PathBuf> {
    exes(game, retail, &[retail.join(layout::INSIDE_RETAIL_NAME)])
}

/// The `Layers` key is read once.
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

    /// The Zero Hour client of the live channel, as Windows records it in the store.
    fn live_client() -> String {
        format!(
            r"C:\Games\Zero Hour\genonline\live\{}",
            Game::ZeroHour.client_exe()
        )
    }

    #[test]
    fn the_store_clean_touches_only_our_exes() {
        let protected = r"C:\Games\Zero Hour\genonline\live\genonline_zerohour_protected.exe";
        let client = live_client();
        let store = Memory::with(&[
            (client.as_str(), "~ RUNASADMIN HIGHDPIAWARE"),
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
                (client, "~ HIGHDPIAWARE".to_owned()),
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
        let client = format!(
            r"c:\GAMES\zero hour\genonline\live\{}",
            Game::ZeroHour.client_exe().to_uppercase()
        );
        let store = Memory::with(&[(client.as_str(), "~ WIN98")]);
        assert_eq!(clean(&store, "test", &zero_hour_exes()).len(), 1);
        assert!(store.all().is_empty());
    }

    #[test]
    fn forward_slashes_and_case_name_the_same_exe() {
        let exe = Game::ZeroHour.client_exe();
        let forward = format!("c:/games/ZERO HOUR/genonline/live/{exe}");
        let mixed = format!(r"C:\Games\Zero Hour\genonline/live\{}", exe.to_uppercase());
        let store = Memory::with(&[
            (forward.as_str(), "~ RUNASADMIN"),
            (mixed.as_str(), "~ WIN7RTM"),
        ]);
        assert_eq!(find(&store, &zero_hour_exes()).unwrap().len(), 2);
        assert_eq!(clean(&store, "test", &zero_hour_exes()).len(), 2);
        assert!(store.all().is_empty());
    }

    #[test]
    fn a_short_or_linked_spelling_of_an_existing_exe_matches() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("genonline_zerohour.exe");
        fs::write(&exe, "x").unwrap();
        // The parent spelled through `..` stands for any other spelling that resolves to the same file.
        let other = dir
            .path()
            .join("sub")
            .join("..")
            .join("genonline_zerohour.exe");
        fs::create_dir(dir.path().join("sub")).unwrap();
        let store = Memory::with(&[(&other.to_string_lossy(), "~ RUNASADMIN")]);
        assert_eq!(find(&store, &[exe]).unwrap().len(), 1);
    }

    #[test]
    fn the_elevated_repair_cleans_the_launcher_exes_by_name_only() {
        let client = format!(
            "C:/Users/x/AppData/Local/genonline/{}",
            Game::ZeroHour.client_exe()
        );
        let backup = format!(r"C:\Games\Other\{}.bak", Game::Generals.client_exe());
        let store = Memory::with(&[
            (
                r"D:\Elsewhere\genonline_generals_protected.exe",
                "~ RUNASADMIN",
            ),
            (client.as_str(), "$ WINXPSP3 HIGHDPIAWARE"),
            (r"C:\Games\Zero Hour\generals.exe", "~ RUNASADMIN"),
            (backup.as_str(), "~ RUNASADMIN"),
        ]);
        assert_eq!(clean_launcher_exes(&store, "test").unwrap().len(), 2);
        assert_eq!(
            store.all(),
            [
                (client, "$ HIGHDPIAWARE".to_owned()),
                (
                    r"C:\Games\Zero Hour\generals.exe".to_owned(),
                    "~ RUNASADMIN".to_owned()
                ),
                (backup, "~ RUNASADMIN".to_owned()),
            ]
        );
    }

    struct Denied;

    impl Store for Denied {
        fn values(&self) -> io::Result<Vec<(String, String)>> {
            Ok(vec![(
                format!(r"C:\G\{}", Game::Generals.client_exe()),
                "~ RUNASADMIN".into(),
            )])
        }
        fn set(&self, _name: &str, _data: &str) -> io::Result<()> {
            Err(io::Error::other("access denied"))
        }
        fn delete(&self, _name: &str) -> io::Result<()> {
            Err(io::Error::other("access denied"))
        }
    }

    #[test]
    fn the_elevated_repair_names_what_it_could_not_change() {
        let error = clean_launcher_exes(&Denied, "all users").unwrap_err();
        assert!(error.contains(&Game::Generals.client_exe()) && error.contains("access denied"));
    }

    #[test]
    fn the_launcher_itself_is_one_of_the_exes() {
        let paths = AppPaths::with_data_dir(Path::new(r"C:\Sandbox"));
        let exes = user_exes(&paths, Game::Generals, Path::new(r"C:\G"));
        assert!(exes.contains(&paths.installed_exe()));
        assert!(exes.contains(&std::env::current_exe().unwrap()));
        assert!(launcher_exe_names().contains(&INSTALLED_EXE.to_owned()));
    }

    #[test]
    fn a_child_gets_the_launcher_layer_without_the_harmful_tokens() {
        assert_eq!(child_compat_layer("Win7RTM"), None);
        assert_eq!(
            child_compat_layer("~ WINXPSP3 HIGHDPIAWARE").as_deref(),
            Some("~ HIGHDPIAWARE")
        );
        assert_eq!(
            child_compat_layer("HIGHDPIAWARE").as_deref(),
            Some("HIGHDPIAWARE")
        );
    }

    #[test]
    fn find_reports_the_tokens_without_changing_anything() {
        let client = live_client();
        let store = Memory::with(&[(client.as_str(), "~ RUNASADMIN WINXPSP3 HIGHDPIAWARE")]);
        let found = find(&store, &zero_hour_exes()).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1, ["RUNASADMIN", "WINXPSP3"]);
        assert!(store.all()[0].1.contains("RUNASADMIN"));
    }

    #[test]
    fn generals_has_no_retail_eac_launcher_and_zero_hour_has_all_the_names() {
        let generals = retail_exes(Game::Generals, Path::new(r"C:\G"));
        assert!(generals.iter().all(|p| !p.ends_with(RENAMED_EAC_LAUNCHER)));
        assert!(
            generals
                .iter()
                .any(|p| p.ends_with("genonline_generals_protected.exe"))
        );
        let zero_hour = zero_hour_exes();
        for name in [
            RENAMED_EAC_LAUNCHER,
            &Game::ZeroHour.client_exe(),
            "genonline_zerohour_test.exe",
        ] {
            assert!(zero_hour.iter().any(|p| p.ends_with(name)), "{name}");
        }
    }
}
