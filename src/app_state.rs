//! Application state (porting spec sections 1.3, 13): the setup flow, the persisted setup
//! outcome, the launcher home model and the game monitor shared with the UI.
//!
//! This module has no UI dependency; `main.rs` maps it onto the Slint `App` properties.

use crate::{
    anticheat,
    config::UpdaterSettings,
    detect::{self, DirectoryError, Origin},
    display, fsutil,
    i18n::Language,
    log,
    paths::AppPaths,
    process::{
        self, LaunchError, LaunchInputs, LaunchOptions, LaunchPlan, ProcessTable, SessionTracker,
        Spawner,
    },
    restart,
    settings::{
        ini::IniDocument,
        json::{Channel, ClientsConfig, GameSettingsFile, LauncherSettingsFile, SettingsError},
    },
    version::{self, PatchStatus},
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stage {
    #[default]
    Welcome,
    Game,
    Review,
    Launcher,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Validation {
    PathRequired,
    PathNotAbsolute,
    DriveRoot,
    LinkedPath,
    MissingGameFiles,
    /// A Generals folder without `generals.exe` and `INI.big`.
    MissingGeneralsFiles,
    /// Games step: no game is set up (none found, or every found one switched off).
    NoGameSelected,
    /// Review: Zero Hour is switched off, but finishing setup still needs its folder.
    ZeroHourRequired,
    AcknowledgementRequired,
    InvalidStage,
}

impl From<DirectoryError> for Validation {
    fn from(error: DirectoryError) -> Self {
        match error {
            DirectoryError::Required => Self::PathRequired,
            DirectoryError::NotLocalAbsolute => Self::PathNotAbsolute,
            DirectoryError::DriveRoot => Self::DriveRoot,
            DirectoryError::ReparsePoint => Self::LinkedPath,
            DirectoryError::MissingGameFiles => Self::MissingGameFiles,
        }
    }
}

/// Setup-time validation of a typed or browsed game folder (spec section 2). Returns the
/// normalised folder.
pub fn validate_game(path: &str) -> Result<PathBuf, Validation> {
    detect::validate_setup_directory(path).map_err(Validation::from)
}

/// [`validate_game`] for either game. A Generals folder without its files (or a drive root) says
/// so for Generals.
pub fn validate_setup_game(game: Game, path: &str) -> Result<PathBuf, Validation> {
    match game {
        Game::ZeroHour => validate_game(path),
        Game::Generals => detect::validate_generals_directory(path).map_err(|error| match error {
            DirectoryError::MissingGameFiles | DirectoryError::DriveRoot => {
                Validation::MissingGeneralsFiles
            }
            other => other.into(),
        }),
    }
}

/// The games of the setup's Games step, in row order (Generals first).
pub const SETUP_GAMES: [Game; 2] = [Game::Generals, Game::ZeroHour];

/// Where a game folder of the setup came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderSource {
    Detected(Origin),
    /// Picked in the folder dialog.
    Picked,
}

/// One game of the Games step: the folder detection found, a folder picked by hand (it wins) and
/// whether the player switched the game off. A game without a folder is not set up.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GameSetup {
    pub found: Option<detect::Candidate>,
    pub picked: Option<PathBuf>,
    pub skipped: bool,
}

impl GameSetup {
    /// The folder in use: the one picked by hand, else the one found.
    pub fn folder(&self) -> Option<&Path> {
        self.picked
            .as_deref()
            .or(self.found.as_ref().map(|c| c.path.as_path()))
    }

    pub fn source(&self) -> Option<FolderSource> {
        if self.picked.is_some() {
            Some(FolderSource::Picked)
        } else {
            self.found
                .as_ref()
                .map(|c| FolderSource::Detected(c.origin))
        }
    }

    /// "Use the folder we found" is offered: a folder was picked by hand and one was found.
    pub fn can_use_found(&self) -> bool {
        self.picked.is_some() && self.found.is_some()
    }
}

/// What the user chose, ready to persist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupChoice {
    pub language: Language,
    pub game_directory: PathBuf,
}

#[derive(Default, Debug)]
pub struct Session {
    pub stage: Stage,
    pub language: Language,
    /// The game selected in the launcher's rail.
    pub game: Game,
    /// The Zero Hour folder (the one the launcher plays). The Games step keeps it in step with
    /// `zero_hour`.
    pub game_directory: String,
    pub acknowledged: bool,
    /// The Games step: what was found and chosen for each game. Kept for this session only; only
    /// the Zero Hour folder is persisted (`finish_setup`).
    pub generals: GameSetup,
    pub zero_hour: GameSetup,
}

impl Session {
    /// Straight into the launcher for a folder that was validated earlier.
    pub fn launcher(language: Language, game_directory: String) -> Self {
        Self {
            stage: Stage::Launcher,
            language,
            game: Game::default(),
            game_directory,
            acknowledged: false,
            generals: GameSetup::default(),
            zero_hour: GameSetup::default(),
        }
    }

    pub fn setup(&self, game: Game) -> &GameSetup {
        match game {
            Game::Generals => &self.generals,
            Game::ZeroHour => &self.zero_hour,
        }
    }

    fn setup_mut(&mut self, game: Game) -> &mut GameSetup {
        match game {
            Game::Generals => &mut self.generals,
            Game::ZeroHour => &mut self.zero_hour,
        }
    }

    /// The folder of `game` in use (for Zero Hour, `game_directory`).
    pub fn folder(&self, game: Game) -> Option<PathBuf> {
        match game {
            Game::ZeroHour => {
                (!self.game_directory.is_empty()).then(|| PathBuf::from(&self.game_directory))
            }
            Game::Generals => self.generals.folder().map(Path::to_path_buf),
        }
    }

    /// `game` will be set up: it has a folder and is not switched off.
    pub fn is_on(&self, game: Game) -> bool {
        self.folder(game).is_some() && !self.setup(game).skipped
    }

    /// Detection results of the Games step (the first candidate is offered). A Zero Hour folder
    /// already filled in (an older launcher's) that detection did not find counts as picked.
    pub fn set_detected(&mut self, game: Game, candidates: &[detect::Candidate]) {
        let current = (game == Game::ZeroHour && !self.game_directory.is_empty())
            .then(|| PathBuf::from(&self.game_directory));
        let setup = self.setup_mut(game);
        setup.found = match &current {
            // The filled-in folder, when detection found it too, keeps its source.
            Some(path) => candidates
                .iter()
                .find(|c| c.path == *path)
                .or(candidates.first())
                .cloned(),
            None => candidates.first().cloned(),
        };
        if let Some(path) = current
            && setup.picked.is_none()
            && setup.found.as_ref().is_none_or(|c| c.path != path)
        {
            setup.picked = Some(path);
        }
        self.sync_zero_hour();
    }

    /// A folder picked by hand for `game`: validated for that game, then used (and the game is on).
    pub fn pick_folder(&mut self, game: Game, raw: &str) -> Result<(), Validation> {
        let folder = validate_setup_game(game, raw.trim().trim_matches('"').trim())?;
        let setup = self.setup_mut(game);
        setup.picked = Some(folder);
        setup.skipped = false;
        self.sync_zero_hour();
        Ok(())
    }

    /// "Use the folder we found": drops the folder picked by hand.
    pub fn use_found_folder(&mut self, game: Game) {
        self.setup_mut(game).picked = None;
        self.sync_zero_hour();
    }

    /// "Set up this game" switched on or off.
    pub fn set_game_on(&mut self, game: Game, on: bool) {
        self.setup_mut(game).skipped = !on;
    }

    fn sync_zero_hour(&mut self) {
        if let Some(folder) = self.zero_hour.folder() {
            self.game_directory = folder.to_string_lossy().into_owned();
        }
    }

    /// Trims whitespace and surrounding quotes, as pasted paths often carry them.
    pub fn set_game_directory(&mut self, raw: &str) {
        self.game_directory = raw.trim().trim_matches('"').trim().to_owned();
    }

    pub fn advance(&mut self) -> Result<(), Validation> {
        self.stage = match self.stage {
            Stage::Welcome => Stage::Game,
            Stage::Game => {
                if !self.is_on(Game::ZeroHour) && !self.is_on(Game::Generals) {
                    return Err(Validation::NoGameSelected);
                }
                if self.is_on(Game::Generals)
                    && let Some(folder) = self.generals.folder()
                {
                    // Files removed since they were found or picked are caught here.
                    validate_setup_game(Game::Generals, &folder.to_string_lossy())?;
                }
                if self.is_on(Game::ZeroHour) {
                    self.game_directory = validate_game(&self.game_directory)?
                        .to_string_lossy()
                        .into_owned();
                }
                self.acknowledged = false;
                Stage::Review
            }
            _ => return Err(Validation::InvalidStage),
        };
        Ok(())
    }

    pub fn back(&mut self) {
        self.acknowledged = false;
        self.stage = match self.stage {
            Stage::Review => Stage::Game,
            Stage::Game => Stage::Welcome,
            other => other,
        };
    }

    /// The choice to persist. The folder is validated again here, so files removed after the
    /// earlier check are caught, and the user must have confirmed.
    pub fn choice(&self) -> Result<SetupChoice, Validation> {
        if self.stage != Stage::Review {
            return Err(Validation::InvalidStage);
        }
        // Finishing persists the Zero Hour folder: a setup without Zero Hour cannot finish yet.
        if self.zero_hour.skipped {
            return Err(Validation::ZeroHourRequired);
        }
        let game_directory = validate_game(&self.game_directory)?;
        if !self.acknowledged {
            return Err(Validation::AcknowledgementRequired);
        }
        Ok(SetupChoice {
            language: self.language,
            game_directory,
        })
    }

    pub fn complete(&mut self) {
        self.stage = Stage::Launcher;
        self.acknowledged = false;
    }
}

const UI_STATE_SCHEMA: u32 = 1;
const UI_STATE_LIMIT: u64 = 16 * 1024;

/// The game selected in the launcher's rail (and the games of setup). `launcher-ui.json` keeps the
/// last one; a file from before the rail has none and opens on Zero Hour.
pub use crate::detect::Game;

impl Game {
    /// The rail's index (`game` of the launcher screen): 0 Zero Hour, 1 Generals.
    pub fn index(self) -> i32 {
        match self {
            Game::ZeroHour => 0,
            Game::Generals => 1,
        }
    }

    /// Any other index is Zero Hour.
    pub fn from_index(index: i32) -> Self {
        if index == 1 {
            Game::Generals
        } else {
            Game::ZeroHour
        }
    }
}

/// Launcher-owned UI preferences (`%LOCALAPPDATA%\GeneralsOnline\launcher-ui.json`): the language
/// and the game selected in the rail. The C# launcher has neither; this file is new and ignored by
/// it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiState {
    pub schema: u32,
    pub language: Language,
    /// Added with the game rail, so optional (schema 1 files without it are Zero Hour).
    #[serde(default)]
    pub game: Game,
}

pub fn load_ui_state(path: &Path) -> io::Result<Option<UiState>> {
    let bytes = match fsutil::read_limited(path, UI_STATE_LIMIT) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let state: UiState = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    if state.schema != UI_STATE_SCHEMA {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Unsupported launcher UI state",
        ));
    }
    Ok(Some(state))
}

pub fn save_ui_state(path: &Path, language: Language, game: Game) -> io::Result<()> {
    let state = UiState {
        schema: UI_STATE_SCHEMA,
        language,
        game,
    };
    let json = serde_json::to_vec_pretty(&state).map_err(io::Error::other)?;
    fsutil::atomic_write(path, &json)
}

/// The first session: the launcher when a valid game folder is saved and this launcher finished
/// onboarding before (`launcher-ui.json` exists), otherwise setup. On this launcher's first run a
/// valid folder an older launcher saved is pre-filled.
/// The language is the saved one; on the very first run it is the Windows UI language when the
/// launcher has that translation, else English. A malformed UI state is logged and ignored
/// (English); it is never overwritten until setup finishes.
pub fn initial_session(paths: &AppPaths, updater: &UpdaterSettings) -> Session {
    initial_session_for(paths, updater, Language::system())
}

/// [`initial_session`] with the first-run language given (the Windows UI language).
pub fn initial_session_for(
    paths: &AppPaths,
    updater: &UpdaterSettings,
    first_run_language: Language,
) -> Session {
    // No UI state at all means this launcher never finished onboarding, even when an older
    // launcher already saved the game folder.
    let (language, game, first_run) = match load_ui_state(&paths.ui_state()) {
        Ok(Some(state)) => (state.language, state.game, false),
        Ok(None) => (first_run_language, Game::default(), true),
        Err(error) => {
            log::warning("Startup", &format!("Ignoring launcher UI state: {error}"));
            (Language::default(), Game::default(), false)
        }
    };
    let validation_file = &updater.installation_discovery.validation_file;
    if let Some(saved) = paths.install_store().get()
        && let Some(directory) = detect::normalize_directory(&saved)
        && detect::has_game_installation(&directory, validation_file)
    {
        let directory = directory.to_string_lossy().into_owned();
        if first_run {
            // Onboarding, with the folder the old launcher saved already filled in.
            return Session {
                language,
                game,
                game_directory: directory,
                ..Session::default()
            };
        }
        return Session {
            game,
            ..Session::launcher(language, directory)
        };
    }
    Session {
        language,
        game,
        ..Session::default()
    }
}

/// "Finish setup": persists the language and the game folder into the launcher's real state
/// locations (`HKCU\Software\GeneralsOnline\InstallPath`, or the data-dir stand-in). Never
/// touches the game folder.
pub fn finish_setup(
    paths: &AppPaths,
    updater: &UpdaterSettings,
    choice: &SetupChoice,
) -> io::Result<()> {
    // A game chosen earlier (setup run again) is kept.
    let game = load_ui_state(&paths.ui_state())
        .ok()
        .flatten()
        .map_or(Game::default(), |state| state.game);
    save_ui_state(&paths.ui_state(), choice.language, game)?;
    let saved = detect::persist_if_valid(
        paths.install_store().as_ref(),
        &choice.game_directory,
        &updater.installation_discovery.validation_file,
    )?;
    if saved {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The game files are no longer in the selected folder",
        ))
    }
}

/// Moves the old C# launcher's `launcher.json` (Documents) to LocalAppData, byte for byte, and
/// deletes the Documents copy. A LocalAppData file that already exists wins; the Documents copy is
/// deleted then too. Copy, not rename: Documents is often on another volume. Returns whether a
/// file was moved.
pub fn move_launcher_json(paths: &AppPaths) -> io::Result<bool> {
    let old = paths.old_launcher_json();
    let bytes = match fs::read(&old) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let new = paths.launcher_json();
    let moved = !new.exists();
    if moved {
        fsutil::atomic_write(&new, &bytes)?;
    }
    fs::remove_file(&old)?;
    Ok(moved)
}

/// launcher.json plus the effective launch options for the launcher home.
#[derive(Debug)]
pub struct LauncherState {
    pub game_dir: PathBuf,
    pub launcher: LauncherSettingsFile,
    pub options: LaunchOptions,
}

impl LauncherState {
    /// Mirrors the first-load steps of the C# launcher page (spec 13.3): create
    /// `GeneralsOnlineData`, load or create launcher.json, apply the Options.ini resolution and
    /// the command-line overrides. Problems are logged and fall back to defaults; a malformed
    /// launcher.json is never overwritten.
    pub fn load(paths: &AppPaths, game_dir: PathBuf, args: &[OsString]) -> Self {
        if let Err(error) = fs::create_dir_all(paths.game_data_dir()) {
            log::error(
                "Settings",
                "Could not create the GeneralsOnlineData folder",
                &error,
            );
        }
        let launcher = match LauncherSettingsFile::load_or_create(&paths.launcher_json()) {
            Ok(settings) => settings,
            Err(error) => {
                log::error(
                    "Settings",
                    "Failed to load launcher.json; using defaults",
                    &error,
                );
                LauncherSettingsFile::default()
            }
        };
        let ini = match IniDocument::read(&paths.options_ini()) {
            Ok(document) => document.values(),
            Err(error) => {
                log::warning("Settings", &format!("Options.ini is unreadable: {error}"));
                Default::default()
            }
        };
        let options = LaunchOptions::resolve(&launcher, &ini, display::native_resolution, args);
        Self {
            game_dir,
            launcher,
            options,
        }
    }

    /// The channel selector is only offered when the test executable exists.
    pub fn has_test_client(&self) -> bool {
        process::has_test_client(&self.game_dir, &self.launcher.clients)
    }

    /// `channel` (or the legacy key) selects the test environment.
    pub fn use_test_client(&self) -> bool {
        self.launcher.channel() == Channel::Test
    }

    /// Persists the channel choice. Only `channel` and its legacy mirror change: the file is
    /// read again first so edits made elsewhere survive, and unknown fields are kept.
    pub fn set_use_test_client(
        &mut self,
        paths: &AppPaths,
        use_test: bool,
    ) -> Result<(), SettingsError> {
        let path = paths.launcher_json();
        let mut latest = LauncherSettingsFile::load_or_create(&path)?;
        latest.set_channel(if use_test {
            Channel::Test
        } else {
            Channel::Live
        });
        latest.save(&path)?;
        self.launcher = latest;
        Ok(())
    }

    /// Resolves the launch (exe choice, EAC, pending restart, arguments) without starting it.
    pub fn plan_play(
        &self,
        paths: &AppPaths,
        game_args: &[OsString],
        offline: bool,
    ) -> Result<LaunchPlan, LaunchError> {
        let settings = match GameSettingsFile::try_load(&paths.settings_json()) {
            Ok(settings) => settings,
            Err(error) => {
                // An unreadable settings.json simply disables EAC, as in the C# launcher.
                log::warning("Game", &format!("settings.json could not be read: {error}"));
                None
            }
        };
        let pending = restart::pending_now(&paths.pending_restart()).map(|p| p.component);
        process::plan_launch(&LaunchInputs {
            game_dir: &self.game_dir,
            clients: &self.launcher.clients,
            incoming_args: game_args,
            options: self.options,
            use_test_client: self.use_test_client(),
            settings: settings.as_ref(),
            offline,
            pending_restart: pending,
        })
    }
}

/// The process monitor shared by the UI thread (which starts the game) and the 1 s polling
/// thread.
pub struct GameMonitor {
    tracker: Mutex<SessionTracker>,
    table: Arc<dyn ProcessTable>,
}

impl GameMonitor {
    pub fn new(table: Arc<dyn ProcessTable>) -> Self {
        Self {
            tracker: Mutex::new(SessionTracker::default()),
            table,
        }
    }

    /// One poll; returns whether the game counts as running.
    pub fn poll(&self) -> bool {
        self.lock().poll(self.table.as_ref())
    }

    pub fn launch(&self, plan: &LaunchPlan, spawner: &dyn Spawner) -> Result<(), LaunchError> {
        process::launch(plan, spawner, &mut self.lock())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SessionTracker> {
        self.tracker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// What the launcher home shows about the installation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Home {
    pub release: Option<String>,
    pub patch: PatchStatus,
    /// `data_packs.use_community_data_patch` (a disabled patch never recommends a repair).
    pub patch_enabled: bool,
    pub anticheat_provider: String,
    pub anticheat_available: bool,
    /// The known providers installed in the game folder (the Options picker offers these).
    pub anticheat_installed: Vec<&'static str>,
    /// The Easy Anti-Cheat launcher the selected client starts online and whether it is in the
    /// game folder (`None`: Easy Anti-Cheat is not used for it). A missing file makes Play fail.
    pub eac_launcher: Option<process::EacLauncherFile>,
}

/// `use_community_data_patch` of the `settings.json` at `path` (true when it cannot be read).
pub fn community_patch_enabled_in(path: &Path) -> bool {
    version::community_patch_enabled(GameSettingsFile::try_load(path).ok().flatten().as_ref())
}

/// Reads the executable, the patch file and the anti-cheat files, so run it off the UI thread.
/// `clients` and `use_test_client` pick the client whose Easy Anti-Cheat launcher is checked.
pub fn gather_home(
    paths: &AppPaths,
    updater: &UpdaterSettings,
    game_dir: &Path,
    clients: &ClientsConfig,
    use_test_client: bool,
) -> Home {
    let facts = version::gather_facts(
        game_dir,
        paths.documents_data(),
        updater,
        &paths.community_patch_cache(),
    );
    let settings = GameSettingsFile::try_load(&paths.settings_json())
        .ok()
        .flatten();
    let configured = settings.as_ref().map(|s| s.plugins.anticheat.clone());
    let provider = anticheat::resolve(game_dir, configured.as_deref());
    let available = anticheat::is_available(game_dir, &provider);
    Home {
        release: facts.release,
        patch: facts.patch,
        patch_enabled: version::community_patch_enabled(settings.as_ref()),
        anticheat_provider: provider,
        anticheat_available: available,
        anticheat_installed: anticheat::installed(game_dir),
        eac_launcher: process::eac_launcher_file(
            game_dir,
            clients,
            use_test_client,
            settings.as_ref(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox() -> (tempfile::TempDir, AppPaths) {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        (dir, paths)
    }

    fn put(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn launcher_json_moves_from_documents_once() {
        let (_dir, paths) = sandbox();
        let old = r#"{"prefer_experiemental_client":false,"windowed_width":1280,"future":1}"#;
        put(&paths.old_launcher_json(), old);
        assert!(move_launcher_json(&paths).unwrap());
        assert!(!paths.old_launcher_json().exists());
        // Carried over byte for byte; loading reads the old launcher's keys.
        assert_eq!(fs::read_to_string(paths.launcher_json()).unwrap(), old);
        let loaded = LauncherSettingsFile::load_or_create(&paths.launcher_json()).unwrap();
        assert_eq!(loaded.channel(), Channel::Test);
        assert_eq!(loaded.resolution_width, 1280);
        // Nothing left to move.
        assert!(!move_launcher_json(&paths).unwrap());
    }

    #[test]
    fn the_local_launcher_json_wins_and_the_documents_copy_goes() {
        let (_dir, paths) = sandbox();
        put(&paths.launcher_json(), r#"{"channel":"live"}"#);
        put(&paths.old_launcher_json(), r#"{"channel":"test"}"#);
        assert!(!move_launcher_json(&paths).unwrap());
        assert!(!paths.old_launcher_json().exists());
        assert_eq!(
            fs::read_to_string(paths.launcher_json()).unwrap(),
            r#"{"channel":"live"}"#
        );
    }

    #[test]
    fn a_malformed_documents_launcher_json_is_moved_unchanged() {
        let (_dir, paths) = sandbox();
        put(&paths.old_launcher_json(), "{ not json");
        assert!(move_launcher_json(&paths).unwrap());
        assert_eq!(
            fs::read_to_string(paths.launcher_json()).unwrap(),
            "{ not json"
        );
        // And a load still never overwrites it.
        assert!(LauncherSettingsFile::load_or_create(&paths.launcher_json()).is_err());
        assert_eq!(
            fs::read_to_string(paths.launcher_json()).unwrap(),
            "{ not json"
        );
    }

    #[test]
    fn no_launcher_json_anywhere_moves_nothing() {
        let (_dir, paths) = sandbox();
        assert!(!move_launcher_json(&paths).unwrap());
        assert!(!paths.launcher_json().exists());
    }
    use crate::process::{GameChild, GameProcess, LIVE_EXE, TEST_EXE};
    use std::sync::atomic::{AtomicBool, Ordering};

    fn game() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Generals.exe"), "inert test fixture").unwrap();
        fs::write(dir.path().join("W3DZH.big"), "inert test fixture").unwrap();
        dir
    }

    fn updater() -> UpdaterSettings {
        UpdaterSettings::load_validated().unwrap()
    }

    #[test]
    fn first_frame_is_setup() {
        assert_eq!(Session::default().stage, Stage::Welcome);
    }

    #[test]
    fn invalid_game_stays_in_setup() {
        let mut s = Session::default();
        s.advance().unwrap();
        // No folder for either game: nothing to set up.
        assert_eq!(s.advance(), Err(Validation::NoGameSelected));
        assert_eq!(s.stage, Stage::Game);
        // A Zero Hour folder that is not one stays in setup with the folder message, as before.
        let empty = tempfile::tempdir().unwrap();
        s.set_game_directory(&empty.path().to_string_lossy());
        assert_eq!(s.advance(), Err(Validation::MissingGameFiles));
        assert_eq!(s.stage, Stage::Game);
    }

    fn generals() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("generals.exe"), "inert test fixture").unwrap();
        fs::write(dir.path().join("INI.big"), "inert test fixture").unwrap();
        dir
    }

    fn candidate(path: &Path, origin: Origin, game: Game) -> detect::Candidate {
        detect::Candidate {
            path: path.to_path_buf(),
            origin,
            game,
        }
    }

    fn at_games() -> Session {
        let mut s = Session::default();
        s.advance().unwrap();
        s
    }

    #[test]
    fn found_games_are_on_and_missing_ones_are_not_set_up() {
        let zh = game();
        let mut s = at_games();
        s.set_detected(
            Game::ZeroHour,
            &[candidate(zh.path(), Origin::Steam, Game::ZeroHour)],
        );
        s.set_detected(Game::Generals, &[]);
        assert!(s.is_on(Game::ZeroHour));
        assert!(!s.is_on(Game::Generals));
        assert_eq!(
            s.setup(Game::ZeroHour).source(),
            Some(FolderSource::Detected(Origin::Steam))
        );
        assert_eq!(s.game_directory, zh.path().to_string_lossy());
        s.advance().unwrap();
        assert_eq!(s.stage, Stage::Review);
    }

    #[test]
    fn at_least_one_game_must_stay_on() {
        let (zh, gn) = (game(), generals());
        let mut s = at_games();
        s.set_detected(
            Game::ZeroHour,
            &[candidate(zh.path(), Origin::EaApp, Game::ZeroHour)],
        );
        s.set_detected(
            Game::Generals,
            &[candidate(gn.path(), Origin::FirstDecade, Game::Generals)],
        );
        s.set_game_on(Game::ZeroHour, false);
        s.set_game_on(Game::Generals, false);
        assert_eq!(s.advance(), Err(Validation::NoGameSelected));
        s.set_game_on(Game::Generals, true);
        s.advance().unwrap();
        assert_eq!(s.stage, Stage::Review);
        // Finishing still needs Zero Hour (its folder is what is persisted).
        s.acknowledged = true;
        assert_eq!(s.choice(), Err(Validation::ZeroHourRequired));
    }

    #[test]
    fn a_folder_picked_by_hand_wins_and_the_found_one_comes_back() {
        let (found, picked) = (generals(), generals());
        let mut s = at_games();
        s.set_detected(
            Game::Generals,
            &[candidate(found.path(), Origin::EaRegistry, Game::Generals)],
        );
        assert!(!s.setup(Game::Generals).can_use_found());
        s.set_game_on(Game::Generals, false);
        s.pick_folder(Game::Generals, &picked.path().to_string_lossy())
            .unwrap();
        assert_eq!(s.folder(Game::Generals).as_deref(), Some(picked.path()));
        assert_eq!(s.setup(Game::Generals).source(), Some(FolderSource::Picked));
        assert!(
            s.is_on(Game::Generals),
            "picking a folder switches the game on"
        );
        assert!(s.setup(Game::Generals).can_use_found());
        s.use_found_folder(Game::Generals);
        assert_eq!(s.folder(Game::Generals).as_deref(), Some(found.path()));
        assert!(!s.setup(Game::Generals).can_use_found());
    }

    #[test]
    fn a_picked_folder_must_hold_that_game() {
        let (zh, gn) = (game(), generals());
        let mut s = at_games();
        assert_eq!(
            s.pick_folder(Game::Generals, &zh.path().to_string_lossy()),
            Err(Validation::MissingGeneralsFiles)
        );
        assert_eq!(
            s.pick_folder(Game::ZeroHour, &gn.path().to_string_lossy()),
            Err(Validation::MissingGameFiles)
        );
        assert_eq!(s.folder(Game::Generals), None);
        assert_eq!(s.game_directory, "");
        s.pick_folder(Game::ZeroHour, &format!(" \"{}\" ", zh.path().display()))
            .unwrap();
        assert_eq!(s.game_directory, zh.path().to_string_lossy());
        assert_eq!(s.setup(Game::ZeroHour).source(), Some(FolderSource::Picked));
    }

    #[test]
    fn generals_files_are_checked_again_on_next() {
        let (zh, gn) = (game(), generals());
        let mut s = at_games();
        s.set_detected(
            Game::ZeroHour,
            &[candidate(zh.path(), Origin::Steam, Game::ZeroHour)],
        );
        s.set_detected(
            Game::Generals,
            &[candidate(gn.path(), Origin::Steam, Game::Generals)],
        );
        fs::remove_file(gn.path().join("INI.big")).unwrap();
        assert_eq!(s.advance(), Err(Validation::MissingGeneralsFiles));
        // Switched off, Generals no longer blocks.
        s.set_game_on(Game::Generals, false);
        s.advance().unwrap();
    }

    #[test]
    fn a_prefilled_zero_hour_folder_keeps_its_place() {
        let (saved, steam) = (game(), game());
        let mut s = Session {
            game_directory: saved.path().to_string_lossy().into(),
            ..at_games()
        };
        // Detection found another folder first: the filled-in one stays, as picked.
        s.set_detected(
            Game::ZeroHour,
            &[candidate(steam.path(), Origin::Steam, Game::ZeroHour)],
        );
        assert_eq!(s.game_directory, saved.path().to_string_lossy());
        assert_eq!(s.setup(Game::ZeroHour).source(), Some(FolderSource::Picked));
        s.use_found_folder(Game::ZeroHour);
        assert_eq!(s.game_directory, steam.path().to_string_lossy());
        // Detection that found the filled-in folder keeps its source.
        let mut t = Session {
            game_directory: saved.path().to_string_lossy().into(),
            ..at_games()
        };
        t.set_detected(
            Game::ZeroHour,
            &[
                candidate(steam.path(), Origin::Steam, Game::ZeroHour),
                candidate(saved.path(), Origin::Saved, Game::ZeroHour),
            ],
        );
        assert_eq!(
            t.setup(Game::ZeroHour).source(),
            Some(FolderSource::Detected(Origin::Saved))
        );
    }

    #[test]
    fn relative_game_is_rejected() {
        assert_eq!(validate_game("."), Err(Validation::PathNotAbsolute));
        assert_eq!(
            validate_game("\\\\server\\share"),
            Err(Validation::PathNotAbsolute)
        );
    }

    #[test]
    fn missing_files_and_drive_roots_are_rejected() {
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            validate_game(&empty.path().to_string_lossy()),
            Err(Validation::MissingGameFiles)
        );
        assert_eq!(validate_game("C:\\\\"), Err(Validation::DriveRoot));
    }

    #[test]
    fn review_never_installs_automatically() {
        let dir = game();
        let mut s = Session::default();
        s.set_game_directory(&dir.path().to_string_lossy());
        s.advance().unwrap();
        s.advance().unwrap();
        assert_eq!(s.stage, Stage::Review);
        assert_eq!(s.choice(), Err(Validation::AcknowledgementRequired));
    }

    #[test]
    fn pasted_paths_lose_quotes_and_spaces() {
        let dir = game();
        let mut s = Session::default();
        s.set_game_directory(&format!("  \"{}\"  ", dir.path().display()));
        assert_eq!(s.game_directory, dir.path().to_string_lossy());
        s.advance().unwrap();
        s.advance().unwrap();
        assert_eq!(s.game_directory, dir.path().to_string_lossy());
    }

    #[test]
    fn back_revokes_acknowledgement() {
        let mut s = Session {
            stage: Stage::Review,
            acknowledged: true,
            ..Default::default()
        };
        s.back();
        assert!(!s.acknowledged);
        assert_eq!(s.stage, Stage::Game);
    }

    #[test]
    fn changing_language_preserves_state() {
        let mut s = Session {
            stage: Stage::Review,
            game_directory: "example".into(),
            acknowledged: true,
            ..Default::default()
        };
        s.language = Language::German;
        assert_eq!(s.stage, Stage::Review);
        assert!(s.acknowledged);
        assert_eq!(s.game_directory, "example");
    }

    #[test]
    fn files_rechecked_at_confirmation() {
        let dir = game();
        let mut s = Session {
            stage: Stage::Review,
            game_directory: dir.path().to_string_lossy().into(),
            acknowledged: true,
            ..Default::default()
        };
        fs::remove_file(dir.path().join("Generals.exe")).unwrap();
        assert_eq!(s.choice(), Err(Validation::MissingGameFiles));
        s.back();
        assert!(!s.acknowledged);
    }

    #[test]
    fn finish_setup_persists_and_the_next_start_opens_the_launcher() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let updater = updater();
        // Nothing saved yet: setup.
        assert_eq!(
            initial_session_for(&paths, &updater, Language::English).stage,
            Stage::Welcome
        );

        let s = Session {
            stage: Stage::Review,
            game_directory: game.path().to_string_lossy().into(),
            acknowledged: true,
            language: Language::German,
            game: Game::default(),
            ..Session::default()
        };
        let choice = s.choice().unwrap();
        finish_setup(&paths, &updater, &choice).unwrap();
        // Finishing twice is fine (the real state is overwritten, not create-only).
        finish_setup(&paths, &updater, &choice).unwrap();

        let reopened = initial_session_for(&paths, &updater, Language::English);
        assert_eq!(reopened.stage, Stage::Launcher);
        assert_eq!(reopened.language, Language::German);
        assert_eq!(reopened.game_directory, game.path().to_string_lossy());
        // The game folder is untouched.
        assert_eq!(
            fs::read_to_string(game.path().join("Generals.exe")).unwrap(),
            "inert test fixture"
        );
        assert_eq!(fs::read_dir(game.path()).unwrap().count(), 2);
    }

    #[test]
    fn a_folder_saved_by_the_old_launcher_still_gets_onboarding_prefilled() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let updater = updater();
        // The old launcher saved a valid folder, but this launcher never ran: no launcher-ui.json.
        paths
            .install_store()
            .set(&game.path().to_string_lossy())
            .unwrap();
        let session = initial_session_for(&paths, &updater, Language::German);
        assert_eq!(session.stage, Stage::Welcome);
        assert_eq!(session.language, Language::German);
        assert_eq!(session.game_directory, game.path().to_string_lossy());
        assert!(!paths.ui_state().exists());

        // Finishing onboarding marks the first run done: the next start opens the launcher.
        let mut s = session;
        s.advance().unwrap();
        s.advance().unwrap();
        s.acknowledged = true;
        finish_setup(&paths, &updater, &s.choice().unwrap()).unwrap();
        let reopened = initial_session_for(&paths, &updater, Language::English);
        assert_eq!(reopened.stage, Stage::Launcher);
        assert_eq!(reopened.language, Language::German);
    }

    #[test]
    fn a_saved_folder_that_is_not_a_game_is_not_prefilled() {
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let empty = tempfile::tempdir().unwrap();
        paths
            .install_store()
            .set(&empty.path().to_string_lossy())
            .unwrap();
        let session = initial_session_for(&paths, &updater(), Language::English);
        assert_eq!(session.stage, Stage::Welcome);
        assert_eq!(session.game_directory, "");
    }

    #[test]
    fn saved_folder_that_lost_its_files_returns_to_setup_with_the_language() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let updater = updater();
        let choice = SetupChoice {
            language: Language::German,
            game_directory: game.path().to_path_buf(),
        };
        finish_setup(&paths, &updater, &choice).unwrap();
        fs::remove_file(game.path().join("W3DZH.big")).unwrap();
        let session = initial_session_for(&paths, &updater, Language::English);
        assert_eq!(session.stage, Stage::Welcome);
        assert_eq!(session.language, Language::German);
    }

    #[test]
    fn finish_setup_fails_when_files_vanished() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        fs::remove_file(game.path().join("W3DZH.big")).unwrap();
        let choice = SetupChoice {
            language: Language::English,
            game_directory: game.path().to_path_buf(),
        };
        let error = finish_setup(&paths, &updater(), &choice).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(paths.install_store().get(), None);
    }

    #[test]
    fn unsupported_ui_state_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher-ui.json");
        fs::write(&path, r#"{"schema":2,"language":"English"}"#).unwrap();
        assert!(load_ui_state(&path).is_err());
        fs::write(&path, r#"{"schema":1,"language":"English","extra":1}"#).unwrap();
        assert!(load_ui_state(&path).is_err());
        // The app ignores it and shows setup in English instead of crashing.
        let paths = AppPaths::with_data_dir(dir.path());
        assert_eq!(
            initial_session_for(&paths, &updater(), Language::English).language,
            Language::English
        );
    }

    #[test]
    fn oversized_ui_state_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher-ui.json");
        fs::write(&path, vec![b' '; 16385]).unwrap();
        assert!(load_ui_state(&path).is_err());
        assert_eq!(
            load_ui_state(&dir.path().join("missing.json")).unwrap(),
            None
        );
    }

    #[test]
    fn launcher_state_creates_files_and_resolves_options() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        fs::create_dir_all(paths.documents_data()).unwrap();
        fs::write(paths.options_ini(), "Resolution = 1600 900\r\n").unwrap();
        let state = LauncherState::load(&paths, game.path().to_path_buf(), &["-win".into()]);
        assert!(paths.launcher_json().is_file());
        assert_eq!((state.options.width, state.options.height), (1600, 900));
        assert!(state.options.windowed);
        assert!(!state.use_test_client());
        assert!(!state.has_test_client());
    }

    #[test]
    fn channel_choice_persists_only_the_channel_flag() {
        let game = game();
        fs::write(game.path().join(TEST_EXE), "x").unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        fs::create_dir_all(paths.local_root()).unwrap();
        fs::write(
            paths.launcher_json(),
            r#"{"prefer_experiemental_client":true,"windowed":true,"resolution_width":1280,"resolution_height":720,"future":{"a":1}}"#,
        )
        .unwrap();
        let mut state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
        assert!(state.has_test_client());
        state.set_use_test_client(&paths, true).unwrap();
        assert!(state.use_test_client());
        let saved =
            LauncherSettingsFile::parse(&fs::read_to_string(paths.launcher_json()).unwrap())
                .unwrap();
        assert_eq!(saved.channel, Some(Channel::Test));
        assert!(
            !fs::read_to_string(paths.launcher_json())
                .unwrap()
                .contains("prefer_experiemental_client")
        );
        assert!(saved.windowed);
        assert_eq!(saved.resolution_width, 1280);
        assert_eq!(saved.extra["future"]["a"], 1);
        // A fresh load sees the saved channel.
        assert!(LauncherState::load(&paths, game.path().to_path_buf(), &[]).use_test_client());
        state.set_use_test_client(&paths, false).unwrap();
        assert!(!state.use_test_client());
    }

    #[test]
    fn malformed_launcher_json_is_not_overwritten_by_load() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        fs::create_dir_all(paths.local_root()).unwrap();
        fs::write(paths.launcher_json(), "{ broken").unwrap();
        let mut state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
        assert_eq!(
            fs::read_to_string(paths.launcher_json()).unwrap(),
            "{ broken"
        );
        assert!(state.set_use_test_client(&paths, true).is_err());
        assert_eq!(
            fs::read_to_string(paths.launcher_json()).unwrap(),
            "{ broken"
        );
    }

    struct NoProcesses;
    impl ProcessTable for NoProcesses {
        fn processes(&self) -> io::Result<Vec<GameProcess>> {
            Ok(Vec::new())
        }
    }

    struct Exited(Arc<AtomicBool>);
    impl GameChild for Exited {
        fn has_exited(&mut self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    struct RecordingSpawner(Arc<AtomicBool>, std::cell::RefCell<Vec<LaunchPlan>>);
    impl Spawner for RecordingSpawner {
        fn spawn(&self, plan: &LaunchPlan) -> io::Result<Box<dyn GameChild>> {
            self.1.borrow_mut().push(plan.clone());
            Ok(Box::new(Exited(self.0.clone())))
        }
    }

    #[test]
    fn play_launches_through_the_spawner_and_the_monitor_tracks_it() {
        let game = game();
        fs::write(game.path().join(LIVE_EXE), "inert").unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
        let plan = state
            .plan_play(&paths, &["-quickstart".into()], false)
            .unwrap();
        assert_eq!(plan.exe_name, LIVE_EXE);
        assert_eq!(plan.working_dir, game.path());
        assert_eq!(plan.args[0], "-quickstart");

        let exited = Arc::new(AtomicBool::new(false));
        let spawner = RecordingSpawner(exited.clone(), Default::default());
        let monitor = GameMonitor::new(Arc::new(NoProcesses));
        assert!(!monitor.poll());
        monitor.launch(&plan, &spawner).unwrap();
        assert_eq!(spawner.1.borrow().len(), 1);
        assert!(monitor.poll());
        exited.store(true, Ordering::SeqCst);
        assert!(monitor.poll());
        assert!(monitor.poll());
        assert!(!monitor.poll(), "three quiet polls end the session");
    }

    #[test]
    fn play_without_the_game_executable_reports_it() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
        assert!(matches!(
            state.plan_play(&paths, &[], false),
            Err(LaunchError::ExecutableMissing(name)) if name == LIVE_EXE
        ));
    }

    #[test]
    fn play_respects_eac_settings_and_restart_marker() {
        let game = game();
        fs::write(game.path().join(LIVE_EXE), "x").unwrap();
        fs::write(game.path().join(process::EAC_EXE), "x").unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
        // No settings.json: no EAC.
        assert_eq!(
            state.plan_play(&paths, &[], false).unwrap().exe_name,
            LIVE_EXE
        );
        GameSettingsFile::update(&paths.settings_json(), |s| {
            s.plugins.anticheat = "easyanticheat".into();
        })
        .unwrap();
        assert_eq!(
            state.plan_play(&paths, &[], false).unwrap().exe_name,
            process::EAC_EXE
        );
        assert_eq!(
            state.plan_play(&paths, &[], true).unwrap().exe_name,
            LIVE_EXE
        );
        // A restart marker written during the current boot blocks EAC play.
        restart::mark_required(
            &paths.pending_restart(),
            "Easy Anti-Cheat",
            chrono::Utc::now(),
            restart::uptime_millis(),
        )
        .unwrap();
        assert!(matches!(
            state.plan_play(&paths, &[], false),
            Err(LaunchError::RestartRequired(_))
        ));
    }

    #[test]
    fn home_facts_report_anticheat_and_missing_patch() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let clients = ClientsConfig::default();
        let home = gather_home(&paths, &updater(), game.path(), &clients, false);
        assert_eq!(home.release, None);
        assert_eq!(home.patch, PatchStatus::Missing);
        assert_eq!(home.anticheat_provider, "goanticheat");
        assert!(!home.anticheat_available);
        // No settings.json: Easy Anti-Cheat is off, so no launcher file is expected.
        assert_eq!(home.eac_launcher, None);
        // With Easy Anti-Cheat on, the launcher file the launch needs is reported as missing.
        let mut settings = GameSettingsFile::default();
        settings.plugins.anticheat = "easyanticheat".into();
        fs::create_dir_all(paths.settings_json().parent().unwrap()).unwrap();
        fs::write(paths.settings_json(), settings.to_pretty_json()).unwrap();
        let home = gather_home(&paths, &updater(), game.path(), &clients, false);
        assert_eq!(
            home.eac_launcher,
            Some(process::EacLauncherFile {
                name: process::EAC_EXE.to_owned(),
                present: false
            })
        );
        fs::write(game.path().join(process::EAC_EXE), "inert test fixture").unwrap();
        let home = gather_home(&paths, &updater(), game.path(), &clients, false);
        assert!(home.eac_launcher.is_some_and(|file| file.present));
    }

    #[test]
    fn the_first_run_uses_the_given_system_language_and_a_saved_choice_wins() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        for language in Language::ALL {
            assert_eq!(
                initial_session_for(&paths, &updater(), language).language,
                language
            );
        }
        save_ui_state(&paths.ui_state(), Language::Russian, Game::ZeroHour).unwrap();
        assert_eq!(
            initial_session_for(&paths, &updater(), Language::Arabic).language,
            Language::Russian
        );
    }

    #[test]
    fn stored_language_names_of_every_version_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher-ui.json");
        for (name, language) in [
            ("English", Language::English),
            ("German", Language::German),
            ("Russian", Language::Russian),
            ("Arabic", Language::Arabic),
        ] {
            fs::write(&path, format!(r#"{{"schema":1,"language":"{name}"}}"#)).unwrap();
            assert_eq!(load_ui_state(&path).unwrap().unwrap().language, language);
        }
        fs::write(&path, r#"{"schema":1,"language":"Klingon"}"#).unwrap();
        assert!(load_ui_state(&path).is_err());
    }

    #[test]
    fn the_selected_game_is_remembered_and_older_files_mean_zero_hour() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher-ui.json");
        for game in [Game::Generals, Game::ZeroHour] {
            save_ui_state(&path, Language::German, game).unwrap();
            let state = load_ui_state(&path).unwrap().unwrap();
            assert_eq!((state.language, state.game), (Language::German, game));
        }
        // A file from before the rail has no game: Zero Hour.
        fs::write(&path, r#"{"schema":1,"language":"Russian"}"#).unwrap();
        let state = load_ui_state(&path).unwrap().unwrap();
        assert_eq!(
            (state.language, state.game),
            (Language::Russian, Game::ZeroHour)
        );
        // An unknown game fails closed like an unknown language.
        fs::write(&path, r#"{"schema":1,"language":"English","game":"Kane"}"#).unwrap();
        assert!(load_ui_state(&path).is_err());
        // The rail's indices.
        assert_eq!(Game::from_index(Game::Generals.index()), Game::Generals);
        assert_eq!(Game::from_index(7), Game::ZeroHour);
    }

    #[test]
    fn the_session_opens_on_the_saved_game_and_setup_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        save_ui_state(&paths.ui_state(), Language::English, Game::Generals).unwrap();
        assert_eq!(
            initial_session_for(&paths, &updater(), Language::English).game,
            Game::Generals
        );
        let game = tempfile::tempdir().unwrap();
        fs::write(game.path().join("W3DZH.big"), "x").unwrap();
        fs::write(game.path().join("Generals.exe"), "x").unwrap();
        let choice = SetupChoice {
            language: Language::German,
            game_directory: game.path().to_path_buf(),
        };
        finish_setup(&paths, &updater(), &choice).unwrap();
        let state = load_ui_state(&paths.ui_state()).unwrap().unwrap();
        assert_eq!(
            (state.language, state.game),
            (Language::German, Game::Generals)
        );
    }

    #[test]
    fn every_language_survives_a_save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher-ui.json");
        for language in Language::ALL {
            save_ui_state(&path, language, Game::ZeroHour).unwrap();
            assert_eq!(load_ui_state(&path).unwrap().unwrap().language, language);
        }
    }
}
