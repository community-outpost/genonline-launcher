//! Where launcher-owned and game-owned state lives (porting spec sections 1.2 to 1.4), with a
//! data-dir override that redirects all of it into one scratch folder for tests and the
//! screenshot example.

use crate::detect::Game;
use crate::registry;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const DOCUMENTS_DATA_NAME: &str = "Command and Conquer Generals Zero Hour Data";
/// The user data folder of Generals. Its `GameData.ini` names it, and the INI wins over the registry
/// there, so the registry value does not matter for this game.
const GENERALS_DOCUMENTS_DATA_NAME: &str = "Command and Conquer Generals Data";
/// Where the game reads the name of its user data folder from: the current user's value first,
/// then the machine's (`GetStringFromRegistry` of the client).
const GAME_REGISTRY_KEY: &str =
    r"SOFTWARE\Electronic Arts\EA Games\Command and Conquer Generals Zero Hour";
const USER_DATA_LEAF_VALUE: &str = "UserDataLeafName";
const REGISTRY_KEY: &str = r"Software\GeneralsOnline";
const REGISTRY_VALUE: &str = "InstallPath";
/// The file name of the installed launcher (`updater::helper::HELPER_EXE` names the same file).
pub const INSTALLED_EXE: &str = "genonline_launcher.exe";

/// Source of the redirected Documents and Local AppData folders.
pub trait FolderProvider {
    fn documents(&self) -> Option<PathBuf>;
    fn local_app_data(&self) -> Option<PathBuf>;
    /// The `UserDataLeafName` the game's registry key holds, the name of its folder in Documents.
    fn user_data_leaf(&self) -> Option<String> {
        None
    }
}

/// The folder in Documents that the game uses for its user data: the registry value when it is a
/// plain folder name, otherwise the retail name. The game skips a value with a path separator,
/// a colon or `..` in the same way, so a stray value cannot move the launcher's files elsewhere.
fn user_data_folder_name(configured: Option<String>) -> String {
    configured
        .filter(|name| !name.is_empty() && !name.contains(['\\', '/', ':']) && !name.contains(".."))
        .unwrap_or_else(|| DOCUMENTS_DATA_NAME.to_owned())
}

/// The real known folders: `SHGetKnownFolderPath` honours OneDrive-redirected and non-ASCII
/// Documents paths, unlike `%USERPROFILE%\Documents`.
pub struct SystemFolders;

impl FolderProvider for SystemFolders {
    fn documents(&self) -> Option<PathBuf> {
        #[cfg(windows)]
        if let Some(path) = known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_Documents) {
            return Some(path);
        }
        std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Documents"))
    }

    fn local_app_data(&self) -> Option<PathBuf> {
        #[cfg(windows)]
        if let Some(path) = known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_LocalAppData) {
            return Some(path);
        }
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    }

    fn user_data_leaf(&self) -> Option<String> {
        use crate::registry::{Hive, View, read_string};
        [Hive::CurrentUser, Hive::LocalMachine]
            .into_iter()
            .find_map(|hive| {
                read_string(
                    hive,
                    View::Registry32,
                    GAME_REGISTRY_KEY,
                    USER_DATA_LEAF_VALUE,
                )
            })
    }
}

#[cfg(windows)]
pub(crate) fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::{System::Com::CoTaskMemFree, UI::Shell::SHGetKnownFolderPath};
    let mut raw: *mut u16 = std::ptr::null_mut();
    // SAFETY: `raw` is a valid out pointer; on success it holds a NUL-terminated wide string
    // allocated by the shell, which is copied and then released with `CoTaskMemFree`.
    unsafe {
        let hr = SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut raw);
        if hr < 0 || raw.is_null() {
            if !raw.is_null() {
                CoTaskMemFree(raw.cast());
            }
            return None;
        }
        let mut len = 0;
        while *raw.add(len) != 0 {
            len += 1;
        }
        let path = OsString::from_wide(std::slice::from_raw_parts(raw, len));
        CoTaskMemFree(raw.cast());
        Some(PathBuf::from(path))
    }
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
        crate::fsutil::atomic_write(&self.0, path.as_bytes())
    }
}

#[derive(Clone, Debug)]
enum Store {
    Registry,
    File(PathBuf),
}

/// All launcher-owned locations.
#[derive(Clone, Debug)]
pub struct AppPaths {
    local_root: PathBuf,
    /// The Generals Online client folder: the game folders and their install records. It is the
    /// local root unless [`AppPaths::client_root_record`] names another folder.
    client_root: PathBuf,
    /// The Documents folder of the game these paths are for, Zero Hour unless [`AppPaths::for_game`] says otherwise.
    documents_data: PathBuf,
    /// The Documents folder itself, which holds the data folder of each game.
    documents_root: PathBuf,
    store: Store,
    override_root: Option<PathBuf>,
}

impl AppPaths {
    /// Real locations: `%LOCALAPPDATA%\genonline`, the Documents data directory and the
    /// HKCU registry value.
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
            client_root: recorded_client_root(&local),
            local_root: local,
            documents_data: documents,
            documents_root,
            store: Store::Registry,
            override_root: None,
        }
    }

    pub fn system() -> Self {
        Self::from_folders(&SystemFolders)
    }

    /// Everything the launcher owns lives below `root`, mirroring the real layout, and the
    /// registry value becomes `<root>\install-path.txt`.
    pub fn with_data_dir(root: &Path) -> Self {
        let local_root = root.join("LocalAppData").join("genonline");
        Self {
            client_root: recorded_client_root(&local_root),
            local_root,
            documents_data: root.join("Documents").join(DOCUMENTS_DATA_NAME),
            documents_root: root.join("Documents"),
            store: Store::File(root.join("install-path.txt")),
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

    /// The Generals Online client folder, `%LOCALAPPDATA%\genonline` unless the player moved it.
    pub fn client_root(&self) -> &Path {
        &self.client_root
    }

    /// These paths with the client folder at `root`.
    pub fn with_client_root(&self, root: &Path) -> Self {
        let mut paths = self.clone();
        paths.client_root = root.to_path_buf();
        paths
    }

    /// `client-folder.txt` in the local root: the client folder the player moved to.
    pub fn client_root_record(&self) -> PathBuf {
        client_root_record(&self.local_root)
    }

    /// `%LOCALAPPDATA%\genonline\genonline_launcher.exe`: the installed launcher, in the same
    /// folder as its data (LAUNCHER_LIFECYCLE §2.1 step 3, §5). Below the sandbox with `--data-dir`.
    pub fn installed_exe(&self) -> PathBuf {
        self.local_root.join(INSTALLED_EXE)
    }

    /// `genonline_launcher.exe.old`: the replaced copy, kept until the next start (§6).
    pub fn replaced_exe(&self) -> PathBuf {
        self.local_root.join(format!("{INSTALLED_EXE}.old"))
    }

    /// `launcher-instance.txt`: the process id and creation time of the launcher that owns this
    /// data root (`single_instance`), so a second start can bring its window forward.
    pub fn instance_record(&self) -> PathBuf {
        self.local_root.join("launcher-instance.txt")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.local_root.join("logs")
    }

    /// The UI state is the `ui` object of `settings.launcher.json`, the same file as
    /// [`Self::launcher_json`].
    pub fn ui_state(&self) -> PathBuf {
        self.launcher_json()
    }

    pub fn community_patch_cache(&self) -> PathBuf {
        self.local_root.join("community-patch-versions.json")
    }

    pub fn pending_restart(&self) -> PathBuf {
        self.local_root.join("pending-system-restart.json")
    }

    /// `content-channels.json`: the highest channel pointer `sequence` the signed content check
    /// accepted, per channel and game (PATCH_FORMAT 5.4, `updater::v2`).
    pub fn content_channels(&self) -> PathBuf {
        self.local_root.join("content-channels.json")
    }

    /// `store\`: the PATCH_FORMAT v2 hard-link store (7.1): `files\<aa>\<sha256>` bodies,
    /// `manifests\` and `tmp\` (`updater::v2::store`).
    pub fn content_store(&self) -> PathBuf {
        self.local_root.join("store")
    }

    /// `client\`: the PATCH_FORMAT v2 client folders (3.1, 6.3), per channel and game:
    /// `<channel>\<game>\`, `<channel>\<game>.json`, `<channel>\.<game>-new\` and
    /// `<channel>\releases\<game>\<id>\` (`updater::v2::client_folder`).
    pub fn client_folders(&self) -> PathBuf {
        self.local_root.join("client")
    }

    /// `packs\`: the PATCH_FORMAT v2 pack release folders (3.2, 6.4), per game:
    /// `<game>\<name>\<folder>\`, `<game>\<name>\.<folder>.partial\` and
    /// `<game>\<name>\current.json` (`updater::v2::packs`).
    pub fn pack_folders(&self) -> PathBuf {
        self.local_root.join("packs")
    }

    /// `profiles\`: one `<id>.json` per profile (PATCH_FORMAT 9.2, `crate::profiles`).
    pub fn profiles(&self) -> PathBuf {
        self.local_root.join("profiles")
    }

    /// `quarantine\`: files moved out of the retail game folder, never deleted, one
    /// `<date>\<relative path>` folder per run (PATCH_FORMAT 7.1, 8, 13.1 step 5,
    /// `updater::v2::cleanup`).
    pub fn quarantine(&self) -> PathBuf {
        self.local_root.join("quarantine")
    }

    /// `cleanup.json`: the once-only record of the legacy file cleanup per game (PATCH_FORMAT 13.1
    /// step 5, `updater::v2::cleanup`).
    pub fn cleanup_record(&self) -> PathBuf {
        self.local_root.join("cleanup.json")
    }

    /// `v2-home.json`, beside `cleanup.json`: the home's once-only v2 facts per game, the first-run
    /// settings import that ran and the v2 client that started once (`crate::v2_home`).
    pub fn v2_home_state(&self) -> PathBuf {
        self.local_root.join("v2-home.json")
    }

    /// `control-bar-pro.json`: which Control Bar Pro files the launcher installed.
    pub fn control_bar_state(&self) -> PathBuf {
        self.local_root.join("control-bar-pro.json")
    }

    /// `Documents\Command and Conquer Generals Zero Hour Data`.
    pub fn documents_data(&self) -> &Path {
        &self.documents_data
    }

    /// `...\GeneralsOnlineData`.
    pub fn game_data_dir(&self) -> PathBuf {
        self.documents_data.join("GeneralsOnlineData")
    }

    pub fn settings_json(&self) -> PathBuf {
        self.game_data_dir().join("settings.json")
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

    /// `%LOCALAPPDATA%\genonline\tasks.resume.json`: the tasks a launcher self-update stopped.
    pub fn resume_journal(&self) -> PathBuf {
        self.local_root.join("tasks.resume.json")
    }

    /// `%LOCALAPPDATA%\genonline\options.reconciled.json`: the Options.ini values both games held
    /// after the last reconciliation.
    pub fn options_snapshot(&self) -> PathBuf {
        self.local_root.join("options.reconciled.json")
    }

    /// `%LOCALAPPDATA%\genonline\settings.client.json`: the client's settings (PATCH_FORMAT
    /// 6.8); the launcher edits only its EOS P2P switch.
    pub fn client_json(&self) -> PathBuf {
        self.local_root.join("settings.client.json")
    }

    /// Where the old C# launcher kept `launcher.json`; moved once by
    /// [`crate::app_state::move_launcher_json`].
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

fn client_root_record(local_root: &Path) -> PathBuf {
    local_root.join("client-folder.txt")
}

/// The client folder [`client_root_record`] names, else the local root. A record that is not a
/// full local folder path is ignored.
fn recorded_client_root(local_root: &Path) -> PathBuf {
    fs::read_to_string(client_root_record(local_root))
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|text| crate::detect::is_local_absolute_directory(text))
        .map_or_else(|| local_root.to_path_buf(), PathBuf::from)
}

/// The folder of 32-bit programs: `%ProgramFiles(x86)%` on 64-bit Windows; 32-bit Windows has no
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
            p.settings_json(),
            PathBuf::from(
                r"D:\OneDrive\Dokumente-Ü\Command and Conquer Generals Zero Hour Data\GeneralsOnlineData\settings.json"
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
        // the registry value is Zero Hour's, Generals keeps its retail folder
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
        // nothing else moves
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
                crate::fsutil::is_strictly_within(dir.path(), paths.documents_data()),
                "{game:?}"
            );
            assert!(
                crate::fsutil::is_strictly_within(dir.path(), &paths.options_ini()),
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
            p.settings_json(),
            p.launcher_json(),
            p.client_json(),
            p.old_launcher_json(),
            p.options_ini(),
            p.logs_dir(),
            p.ui_state(),
            p.community_patch_cache(),
            p.pending_restart(),
            p.control_bar_state(),
            p.content_channels(),
            p.installed_exe(),
            p.replaced_exe(),
        ] {
            assert!(
                crate::fsutil::is_strictly_within(dir.path(), &path),
                "{path:?}"
            );
        }
        assert_eq!(p.override_root(), Some(dir.path()));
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

    #[cfg(windows)]
    #[test]
    #[ignore = "reads the real machine's known folders"]
    fn system_known_folders_resolve() {
        let docs = SystemFolders.documents().unwrap();
        assert!(docs.is_absolute());
        assert!(SystemFolders.local_app_data().unwrap().is_absolute());
    }
}
