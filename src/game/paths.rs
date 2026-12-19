//! Where launcher-owned and game-owned state lives, with a
//! data-dir override that redirects all of it into one scratch folder for tests and the
//! screenshot example.

use crate::{
    game::detect::Game,
    platform::{
        folder_provider::FolderProvider,
        install_path_record::InstallPathRecord,
        profile::{self, Profile},
        registry,
    },
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const DOCUMENTS_DATA_NAME: &str = "Command and Conquer Generals Zero Hour Data";
/// The user data folder of Generals. Its `GameData.ini` names it, and the INI wins over the registry
/// there, so the registry value does not matter for this game.
const GENERALS_DOCUMENTS_DATA_NAME: &str = "Command and Conquer Generals Data";
const REGISTRY_KEY: &str = r"Software\GeneralsOnline";
const REGISTRY_VALUE: &str = "InstallPath";
/// The file that records the Zero Hour folder where the registry value does not.
const INSTALL_PATH_FILE: &str = "install-path.txt";
/// The stem of the launcher's program name, which the game checks never take for a game.
const LAUNCHER_STEM: &str = "genonline_launcher";

/// The file name of the installed launcher, which the update helper also runs as: its stem and
/// the program suffix of the platform profile, `genonline_launcher.exe` on Windows.
pub fn installed_exe_name() -> String {
    format!("{LAUNCHER_STEM}{}", profile::Active::PROGRAM_SUFFIX)
}

/// The folder in Documents that the game uses for its user data: the registry value when it is a
/// plain folder name, otherwise the retail name. The game skips a value with a path separator,
/// a colon or `..` in the same way, so a stray value cannot move the launcher's files elsewhere.
fn user_data_folder_name(configured: Option<String>) -> String {
    configured
        .filter(|name| !name.is_empty() && !name.contains(['\\', '/', ':']) && !name.contains(".."))
        .unwrap_or_else(|| DOCUMENTS_DATA_NAME.to_owned())
}

/// Persists the game directory (`HKCU\Software\GeneralsOnline\InstallPath` in real mode).
pub trait InstallPathStore {
    fn get(&self) -> Option<String>;
    fn set(&self, path: &str) -> io::Result<()>;
}

pub struct RegistryInstallPath;

impl InstallPathStore for RegistryInstallPath {
    fn get(&self) -> Option<String> {
        registry::read_string(
            registry::Hive::CurrentUser,
            registry::View::Default,
            REGISTRY_KEY,
            REGISTRY_VALUE,
        )
        .filter(|value| !value.trim().is_empty())
    }

    fn set(&self, path: &str) -> io::Result<()> {
        registry::write_current_user_string(REGISTRY_KEY, REGISTRY_VALUE, path)
    }
}

/// A plain-file stand-in for the registry value, used with `--data-dir`.
pub struct FileInstallPath(pub PathBuf);

impl InstallPathStore for FileInstallPath {
    fn get(&self) -> Option<String> {
        let text = fs::read_to_string(&self.0).ok()?;
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }

    fn set(&self, path: &str) -> io::Result<()> {
        crate::platform::fsutil::atomic_write(&self.0, path.as_bytes())
    }
}

#[derive(Clone, Debug)]
enum Store {
    Registry,
    File(PathBuf),
}

impl Store {
    /// The record that the platform profile names, with its file in `local_root`.
    fn of_profile(local_root: &Path) -> Self {
        match profile::Active::INSTALL_PATH_RECORD {
            InstallPathRecord::RegistryValue => Self::Registry,
            InstallPathRecord::DataRootFile => Self::File(local_root.join(INSTALL_PATH_FILE)),
        }
    }
}

#[derive(Clone, Debug)]
pub struct AppPaths {
    local_root: PathBuf,
    /// The Generals Online client folder of each game, Zero Hour first: its game folder and its
    /// install record. It is the local root unless a record names another folder.
    client_roots: [PathBuf; 2],
    /// The Documents folder of the game these paths are for, Zero Hour unless [`AppPaths::for_game`] says otherwise.
    documents_data: PathBuf,
    /// The Documents folder itself, which holds the data folder of each game.
    documents_root: PathBuf,
    store: Store,
    override_root: Option<PathBuf>,
}

impl AppPaths {
    /// Real locations: `%LOCALAPPDATA%\genonline`, the Documents data directory and the record
    /// of the Zero Hour folder that the platform profile names (the HKCU registry value on Windows).
    pub fn from_folders(folders: &dyn FolderProvider) -> Self {
        let local = folders
            .local_app_data()
            .unwrap_or_else(std::env::temp_dir)
            .join("genonline");
        let documents_root = folders
            .documents()
            .unwrap_or_else(|| PathBuf::from("Documents"));
        let documents = documents_root.join(user_data_folder_name(folders.user_data_leaf()));
        Self {
            client_roots: recorded_client_roots(&local),
            store: Store::of_profile(&local),
            local_root: local,
            documents_data: documents,
            documents_root,
            override_root: None,
        }
    }

    pub fn system() -> Self {
        Self::from_folders(&profile::Active::folder_provider())
    }

    /// Everything the launcher owns lives below `root`, mirroring the real layout, and the
    /// registry value becomes `<root>\install-path.txt`.
    pub fn with_data_dir(root: &Path) -> Self {
        let local_root = root.join("LocalAppData").join("genonline");
        Self {
            client_roots: recorded_client_roots(&local_root),
            local_root,
            documents_data: root.join("Documents").join(DOCUMENTS_DATA_NAME),
            documents_root: root.join("Documents"),
            store: Store::File(root.join(INSTALL_PATH_FILE)),
            override_root: Some(root.to_path_buf()),
        }
    }

    /// These paths for `game`: its own Documents data folder (`Options.ini`, `GeneralsOnlineData`, Maps,
    /// Replays), with everything else unchanged. Zero Hour is what the paths mean without this call.
    pub fn for_game(&self, game: Game) -> Self {
        let mut paths = self.clone();
        if game == Game::Generals {
            paths.documents_data = self.documents_root.join(GENERALS_DOCUMENTS_DATA_NAME);
        }
        paths
    }

    /// The `--data-dir` root when an override is active.
    pub fn override_root(&self) -> Option<&Path> {
        self.override_root.as_deref()
    }

    pub fn install_store(&self) -> Box<dyn InstallPathStore> {
        match &self.store {
            Store::Registry => Box::new(RegistryInstallPath),
            Store::File(path) => Box::new(FileInstallPath(path.clone())),
        }
    }

    /// `%LOCALAPPDATA%\genonline`.
    pub fn local_root(&self) -> &Path {
        &self.local_root
    }

    /// The Generals Online client folder of `game`, `%LOCALAPPDATA%\genonline` unless the player moved it.
    pub fn client_root(&self, game: Game) -> &Path {
        &self.client_roots[game as usize]
    }

    pub fn with_client_root(&self, game: Game, root: &Path) -> Self {
        let mut paths = self.clone();
        paths.client_roots[game as usize] = root.to_path_buf();
        paths
    }

    /// `client-folder.<game>.txt` in the local root: the client folder the player moved `game` to.
    pub fn client_root_record(&self, game: Game) -> PathBuf {
        self.local_root
            .join(format!("client-folder.{}.txt", game.machine_name()))
    }

    /// `%LOCALAPPDATA%\genonline\genonline_launcher.exe`: the installed launcher, in the same
    /// folder as its data. Below the sandbox with `--data-dir`.
    pub fn installed_exe(&self) -> PathBuf {
        self.local_root.join(installed_exe_name())
    }

    /// `genonline_launcher.exe.old`: the replaced copy, kept until the next start.
    pub fn replaced_exe(&self) -> PathBuf {
        self.local_root
            .join(format!("{}.old", installed_exe_name()))
    }

    /// `run\`: the files that hand something from one process or start to the next (the single
    /// instance, a second start's options, a self-update's journal and result, a pending restart).
    /// Each stays its own file because other processes write them, unlike `state.json`.
    pub fn run_dir(&self) -> PathBuf {
        self.local_root.join("run")
    }

    /// Moves the run files an older launcher or its helper left at the top of the data root into
    /// `run\`, so they are still read once. Called at every start before any of them is read; it
    /// creates `run\` only when there is something to move.
    pub fn move_run_files(&self) {
        for name in RUN_FILES {
            let old = self.local_root.join(name);
            if !old.is_file() {
                continue;
            }
            let new = self.run_dir().join(name);
            let moved = fs::create_dir_all(self.run_dir()).and_then(|()| {
                if new.exists() {
                    // The one in `run\` is the newer: the old one is left over.
                    fs::remove_file(&old)
                } else {
                    fs::rename(&old, &new)
                }
            });
            if let Err(error) = moved {
                crate::platform::log::warning(
                    "Startup",
                    &format!("Could not move {} into run: {error}", old.display()),
                );
            }
        }
    }

    /// `run\launcher-instance.txt`: the process id and creation time of the launcher that owns this
    /// data root (`single_instance`), so a second start can bring its window forward.
    pub fn instance_record(&self) -> PathBuf {
        self.run_dir().join("launcher-instance.txt")
    }

    /// `run\launcher-request.json`: the options of a second start, left for the launcher that runs
    /// (`gui::start_request`).
    pub fn start_request(&self) -> PathBuf {
        self.run_dir().join("launcher-request.json")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.local_root.join("logs")
    }

    /// The UI state is the `ui` object of `settings.launcher.json`, the same file as
    /// [`Self::launcher_json`].
    pub fn ui_state(&self) -> PathBuf {
        self.launcher_json()
    }

    /// `%LOCALAPPDATA%\genonline\<game>\mapcache.json`: the user map cache of the client.
    pub fn client_map_cache(&self, game: crate::game::detect::Game) -> PathBuf {
        self.local_root
            .join(game.machine_name())
            .join("mapcache.json")
    }

    /// `%LOCALAPPDATA%\genonline\packs\maps\<game>\`: what each map pack placed in the game's Maps folder.
    pub fn map_pack_records(&self, game: crate::game::detect::Game) -> PathBuf {
        self.local_root
            .join("packs")
            .join("maps")
            .join(game.machine_name())
    }

    /// `%LOCALAPPDATA%\genonline\packs\store.json`: what the player chose in the Workbench.
    pub fn store_choices(&self) -> PathBuf {
        self.local_root.join("packs").join("store.json")
    }

    pub fn community_patch_cache(&self) -> PathBuf {
        self.local_root.join("community-patch-versions.json")
    }

    /// `run\pending-system-restart.json`: a component the elevated helper installed that needs a
    /// restart of Windows.
    pub fn pending_restart(&self) -> PathBuf {
        self.run_dir().join("pending-system-restart.json")
    }

    /// `profiles\`: one `<id>.json` per profile (`crate::game::profiles`).
    pub fn profiles(&self) -> PathBuf {
        self.local_root.join("profiles")
    }

    /// `steamcmd\`: Valve's SteamCMD, which downloads the games from Steam
    /// (`crate::game::steam_download`).
    pub fn steamcmd_dir(&self) -> PathBuf {
        self.local_root.join("steamcmd")
    }

    /// The Zero Hour folder a Steam download fills, in the Generals Online client folder and named
    /// as Steam names it.
    pub fn steam_download_dir(&self) -> PathBuf {
        self.client_root(crate::game::detect::Game::ZeroHour)
            .join(crate::game::steam_download::INSTALL_FOLDER)
    }

    /// `cleanup.json`: the once-only record of the legacy file cleanup per game
    /// (`updater::v2::cleanup`).
    pub fn cleanup_record(&self) -> PathBuf {
        self.local_root.join("cleanup.json")
    }

    /// `control-bar-pro.json`: which Control Bar Pro files the launcher installed.
    pub fn control_bar_state(&self) -> PathBuf {
        self.local_root.join("control-bar-pro.json")
    }

    /// `Documents\Command and Conquer Generals Zero Hour Data`.
    pub fn documents_data(&self) -> &Path {
        &self.documents_data
    }

    /// `Documents`, which holds the user data folder of each game.
    pub fn documents_root(&self) -> &Path {
        &self.documents_root
    }

    /// `...\GeneralsOnlineData`.
    pub fn game_data_dir(&self) -> PathBuf {
        self.documents_data.join("GeneralsOnlineData")
    }

    /// The system temp folder, where every task stages its downloads and helper copies in a
    /// fresh `genonline-<token>` folder. A `--data-dir` sandbox uses `<root>\Temp` so it never
    /// touches the real temp folder.
    pub fn temp_root(&self) -> PathBuf {
        self.override_root
            .as_ref()
            .map_or_else(std::env::temp_dir, |root| root.join("Temp"))
    }

    /// `%LOCALAPPDATA%\genonline\settings.launcher.json`.
    pub fn launcher_json(&self) -> PathBuf {
        self.local_root.join("settings.launcher.json")
    }

    /// `run\tasks.resume.json`: the tasks a launcher self-update stopped.
    pub fn resume_journal(&self) -> PathBuf {
        self.run_dir().join("tasks.resume.json")
    }

    /// `%LOCALAPPDATA%\genonline\options.reconciled.json`: the Options.ini values both games held
    /// after the last reconciliation.
    pub fn options_snapshot(&self) -> PathBuf {
        self.local_root.join("options.reconciled.json")
    }

    /// `%LOCALAPPDATA%\genonline\settings.client.json`: the client's settings.
    /// The launcher edits only its EOS P2P switch.
    pub fn client_json(&self) -> PathBuf {
        self.local_root.join("settings.client.json")
    }

    /// Where the previous launcher kept `launcher.json`. It is moved once by
    /// [`crate::launcher::app_state::move_launcher_json`].
    pub fn old_launcher_json(&self) -> PathBuf {
        self.game_data_dir().join("launcher.json")
    }

    pub fn options_ini(&self) -> PathBuf {
        self.documents_data.join("Options.ini")
    }

    /// The Options.ini of Generals, which keeps its user data in its own folder next to the one of
    /// Zero Hour: `Documents\Command and Conquer Generals Data`.
    pub fn generals_options_ini(&self) -> Option<PathBuf> {
        Some(
            self.documents_data
                .parent()?
                .join(GENERALS_DOCUMENTS_DATA_NAME)
                .join("Options.ini"),
        )
    }
}

/// The client folder of each game: the one its own record names, else the one `client-folder.txt`
/// names (the record of launchers that moved both games together), else the local root. A record
/// that is not a full local folder path is ignored.
/// The files of [`AppPaths::run_dir`], which older launchers kept at the top of the data root.
const RUN_FILES: [&str; 5] = [
    "launcher-instance.txt",
    "launcher-request.json",
    "tasks.resume.json",
    "pending-system-restart.json",
    crate::updater::selfupdate::RESULT_FILE,
];

fn recorded_client_roots(local_root: &Path) -> [PathBuf; 2] {
    let read = |name: String| {
        fs::read_to_string(local_root.join(name))
            .ok()
            .map(|text| text.trim().to_owned())
            .filter(|text| crate::game::detect::is_local_absolute_directory(text))
            .map(PathBuf::from)
    };
    [Game::ZeroHour, Game::Generals].map(|game| {
        read(format!("client-folder.{}.txt", game.machine_name()))
            .or_else(|| read("client-folder.txt".to_owned()))
            .unwrap_or_else(|| local_root.to_path_buf())
    })
}

/// The folder of 32-bit programs is `%ProgramFiles(x86)%` on 64-bit Windows. 32-bit Windows has no
/// such variable and keeps them in `%ProgramFiles%`.
pub fn program_files_x86() -> Option<PathBuf> {
    program_files_x86_from(
        std::env::var_os("ProgramFiles(x86)"),
        std::env::var_os("ProgramFiles"),
    )
}

fn program_files_x86_from(
    x86: Option<std::ffi::OsString>,
    plain: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    [x86, plain]
        .into_iter()
        .flatten()
        .find(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    #[test]
    fn program_files_x86_falls_back_to_program_files_on_32_bit_windows() {
        use super::program_files_x86_from as pick;
        let some = |s: &str| Some(std::ffi::OsString::from(s));
        assert_eq!(
            pick(some(r"C:\Program Files (x86)"), some(r"C:\Program Files")),
            Some(r"C:\Program Files (x86)".into())
        );
        assert_eq!(
            pick(None, some(r"C:\Program Files")),
            Some(r"C:\Program Files".into())
        );
        assert_eq!(
            pick(some(""), some(r"C:\Program Files")),
            Some(r"C:\Program Files".into())
        );
        assert_eq!(pick(None, None), None);
    }

    use super::*;

    struct Fake;
    impl FolderProvider for Fake {
        fn documents(&self) -> Option<PathBuf> {
            Some(PathBuf::from(r"D:\OneDrive\Dokumente-Ü"))
        }
        fn local_app_data(&self) -> Option<PathBuf> {
            Some(PathBuf::from(r"C:\Users\x\AppData\Local"))
        }
    }

    #[test]
    fn real_layout_follows_the_spec() {
        let p = AppPaths::from_folders(&Fake);
        assert_eq!(
            p.game_data_dir(),
            PathBuf::from(
                r"D:\OneDrive\Dokumente-Ü\Command and Conquer Generals Zero Hour Data\GeneralsOnlineData"
            )
        );
        assert_eq!(
            p.launcher_json(),
            PathBuf::from(r"C:\Users\x\AppData\Local\genonline\settings.launcher.json")
        );
        assert_eq!(
            p.client_json(),
            PathBuf::from(r"C:\Users\x\AppData\Local\genonline\settings.client.json")
        );
        assert_eq!(
            p.old_launcher_json(),
            PathBuf::from(
                r"D:\OneDrive\Dokumente-Ü\Command and Conquer Generals Zero Hour Data\GeneralsOnlineData\launcher.json"
            )
        );
        assert_eq!(
            p.options_ini(),
            PathBuf::from(
                r"D:\OneDrive\Dokumente-Ü\Command and Conquer Generals Zero Hour Data\Options.ini"
            )
        );
        assert_eq!(
            p.logs_dir(),
            PathBuf::from(r"C:\Users\x\AppData\Local\genonline\logs")
        );
        assert_eq!(
            p.installed_exe(),
            PathBuf::from(r"C:\Users\x\AppData\Local\genonline\genonline_launcher.exe")
        );
        assert_eq!(
            p.replaced_exe(),
            PathBuf::from(r"C:\Users\x\AppData\Local\genonline\genonline_launcher.exe.old")
        );
        assert!(p.override_root().is_none());
    }

    struct Leaf(Option<&'static str>);
    impl FolderProvider for Leaf {
        fn documents(&self) -> Option<PathBuf> {
            Some(PathBuf::from(r"C:\Users\x\Documents"))
        }
        fn local_app_data(&self) -> Option<PathBuf> {
            Some(PathBuf::from(r"C:\Users\x\AppData\Local"))
        }
        fn user_data_leaf(&self) -> Option<String> {
            self.0.map(str::to_owned)
        }
    }

    #[test]
    fn the_registry_leaf_names_the_documents_data_folder() {
        let p = AppPaths::from_folders(&Leaf(Some("Generals Online Data")));
        assert_eq!(
            p.documents_data(),
            Path::new(r"C:\Users\x\Documents\Generals Online Data")
        );
        assert_eq!(
            p.options_ini(),
            PathBuf::from(r"C:\Users\x\Documents\Generals Online Data\Options.ini")
        );
    }

    #[test]
    fn a_missing_or_unusable_leaf_keeps_the_retail_folder() {
        let retail = Path::new(r"C:\Users\x\Documents\Command and Conquer Generals Zero Hour Data");
        for leaf in [
            None,
            Some(""),
            Some(r"..\Foo"),
            Some("Foo/Bar"),
            Some(r"Foo\Bar"),
            Some("C:"),
            Some(".."),
            Some("A..B"),
        ] {
            let p = AppPaths::from_folders(&Leaf(leaf));
            assert_eq!(p.documents_data(), retail, "{leaf:?}");
        }
    }

    #[test]
    fn the_data_dir_override_ignores_the_registry_leaf() {
        let dir = tempfile::tempdir().unwrap();
        let p = AppPaths::with_data_dir(dir.path());
        assert!(p.documents_data().ends_with(DOCUMENTS_DATA_NAME));
    }

    #[test]
    fn each_game_has_its_own_documents_data_folder() {
        let p = AppPaths::from_folders(&Leaf(Some("Custom ZH Data")));
        assert_eq!(
            p.for_game(Game::ZeroHour).documents_data(),
            Path::new(r"C:\Users\x\Documents\Custom ZH Data")
        );
        // The registry value is Zero Hour's and Generals keeps its retail folder.
        let generals = p.for_game(Game::Generals);
        assert_eq!(
            generals.documents_data(),
            Path::new(r"C:\Users\x\Documents\Command and Conquer Generals Data")
        );
        assert_eq!(
            generals.options_ini(),
            PathBuf::from(r"C:\Users\x\Documents\Command and Conquer Generals Data\Options.ini")
        );
        assert_eq!(
            generals.game_data_dir(),
            PathBuf::from(
                r"C:\Users\x\Documents\Command and Conquer Generals Data\GeneralsOnlineData"
            )
        );
        assert_eq!(generals.launcher_json(), p.launcher_json());
        assert_eq!(generals.client_json(), p.client_json());
    }

    #[test]
    fn staging_uses_the_system_temp_folder_or_the_sandbox_temp() {
        assert_eq!(AppPaths::system().temp_root(), std::env::temp_dir());
        let dir = tempfile::tempdir().unwrap();
        let p = AppPaths::with_data_dir(dir.path());
        assert_eq!(p.temp_root(), dir.path().join("Temp"));
    }

    #[test]
    fn the_data_dir_override_keeps_both_games_inside_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let p = AppPaths::with_data_dir(dir.path());
        for game in [Game::ZeroHour, Game::Generals] {
            let paths = p.for_game(game);
            assert!(
                crate::platform::fsutil::is_strictly_within(dir.path(), paths.documents_data()),
                "{game:?}"
            );
            assert!(
                crate::platform::fsutil::is_strictly_within(dir.path(), &paths.options_ini()),
                "{game:?}"
            );
        }
        assert_ne!(
            p.for_game(Game::Generals).documents_data(),
            p.for_game(Game::ZeroHour).documents_data()
        );
    }

    #[test]
    fn data_dir_override_keeps_everything_inside_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let p = AppPaths::with_data_dir(dir.path());
        for path in [
            p.launcher_json(),
            p.client_json(),
            p.old_launcher_json(),
            p.options_ini(),
            p.logs_dir(),
            p.ui_state(),
            p.community_patch_cache(),
            p.pending_restart(),
            p.control_bar_state(),
            p.installed_exe(),
            p.replaced_exe(),
        ] {
            assert!(
                crate::platform::fsutil::is_strictly_within(dir.path(), &path),
                "{path:?}"
            );
        }
        assert_eq!(p.override_root(), Some(dir.path()));
    }

    #[test]
    fn each_game_follows_its_own_client_folder_record_before_the_shared_one() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("LocalAppData").join("genonline");
        fs::create_dir_all(&local).unwrap();
        let both = dir.path().join("Both");
        let generals = dir.path().join("Generals");
        fs::write(
            local.join("client-folder.txt"),
            both.to_string_lossy().as_ref(),
        )
        .unwrap();
        fs::write(
            local.join("client-folder.generals.txt"),
            generals.to_string_lossy().as_ref(),
        )
        .unwrap();

        let paths = AppPaths::with_data_dir(dir.path());

        assert_eq!(paths.client_root(Game::ZeroHour), both);
        assert_eq!(paths.client_root(Game::Generals), generals);
        assert_eq!(
            paths.client_root_record(Game::Generals),
            local.join("client-folder.generals.txt")
        );
    }

    #[test]
    fn file_install_store_round_trips_and_trims() {
        let dir = tempfile::tempdir().unwrap();
        let store = AppPaths::with_data_dir(dir.path()).install_store();
        assert_eq!(store.get(), None);
        store.set(r"D:\Games\Zero Hour").unwrap();
        assert_eq!(store.get().as_deref(), Some(r"D:\Games\Zero Hour"));
        std::fs::write(dir.path().join("install-path.txt"), "  \r\n").unwrap();
        assert_eq!(store.get(), None);
    }

    #[test]
    fn run_files_an_older_launcher_left_move_into_run_once() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        let local = paths.local_root().to_path_buf();
        // Nothing to move: no folder is made before the player confirms Install.
        paths.move_run_files();
        assert!(!paths.run_dir().exists());
        fs::create_dir_all(&local).unwrap();
        fs::write(local.join("tasks.resume.json"), "[]").unwrap();
        fs::write(local.join("pending-system-restart.json"), "old").unwrap();
        fs::create_dir_all(paths.run_dir()).unwrap();
        fs::write(paths.pending_restart(), "new").unwrap();
        paths.move_run_files();
        assert_eq!(fs::read_to_string(paths.resume_journal()).unwrap(), "[]");
        assert!(!local.join("tasks.resume.json").exists());
        // The one already in run\ is kept, and the leftover goes.
        assert_eq!(fs::read_to_string(paths.pending_restart()).unwrap(), "new");
        assert!(!local.join("pending-system-restart.json").exists());
        assert_eq!(
            paths.instance_record(),
            paths.run_dir().join("launcher-instance.txt")
        );
    }

    /// Without the registry value, the real layout records the Zero Hour folder in its data root.
    #[test]
    fn the_real_layout_records_the_zero_hour_folder_where_the_profile_names() {
        struct Local(PathBuf);
        impl FolderProvider for Local {
            fn documents(&self) -> Option<PathBuf> {
                Some(self.0.join("Documents"))
            }
            fn local_app_data(&self) -> Option<PathBuf> {
                Some(self.0.join("Local"))
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_folders(&Local(dir.path().to_path_buf()));
        if profile::Active::INSTALL_PATH_RECORD == InstallPathRecord::RegistryValue {
            assert!(matches!(paths.store, Store::Registry));
            return;
        }
        paths.install_store().set("/Games/Zero Hour").unwrap();
        assert_eq!(
            fs::read_to_string(paths.local_root().join("install-path.txt")).unwrap(),
            "/Games/Zero Hour"
        );
        assert_eq!(
            paths.install_store().get().as_deref(),
            Some("/Games/Zero Hour")
        );
    }
}
