//! Application state (spec sections 1.3, 13): the setup flow, the persisted setup
//! outcome, the launcher home model and the game monitor shared with the UI.
//!
//! This module has no UI dependency; `main.rs` maps it onto the Slint `App` properties.

use crate::{
    anticheat,
    config::UpdaterSettings,
    datapacks,
    detect::{self, DirectoryError, Origin},
    display, exemeta, fsutil,
    i18n::Language,
    inicheck::RetailHealth,
    layout, legacy, log, patch_pack,
    paths::AppPaths,
    process::{
        self, LaunchError, LaunchInputs, LaunchOptions, LaunchPlan, ProcessTable, SessionTracker,
        Spawner,
    },
    profiles, restart,
    settings::{
        client::{self, read_client_anticheat},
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
    /// The License Agreement in full, accepted with a checkbox before anything else is chosen.
    Agreement,
    Game,
    /// The anti-cheat step: Easy Anti-Cheat (its terms accepted) or Generals Online Anti-Cheat.
    AntiCheat,
    /// "Ready to install": what setup will do, the shortcut and crash report switches.
    Ready,
    Launcher,
    /// After the Install click: the progress and a state per line (`install::run`).
    Installing,
    /// "You're ready to play": one button that opens the launcher home.
    Finished,
    /// "Setup couldn't install": the administrator prompt was declined (nothing changed) or an
    /// item failed; Try again or Exit.
    Declined,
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
    /// Anti-cheat step: neither card is picked.
    AntiCheatRequired,
    /// Agreement step: the License Agreement is not accepted.
    AgreementRequired,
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

/// Whether the launcher offers Generals: setup detects, restores and shows it, and the home plays
/// it (`App.generals-offered` follows it).
pub const GENERALS_ENABLED: bool = true;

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

/// The anti-cheat chosen in setup, in [`anticheat::PROVIDERS`] order (the order of its cards).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AntiCheat {
    /// Easy Anti-Cheat, the recommended provider; its terms must be accepted.
    #[default]
    Easy,
    /// Generals Online Anti-Cheat, built into the client.
    GeneralsOnline,
}

impl AntiCheat {
    /// The card index (0 Easy Anti-Cheat, 1 Generals Online Anti-Cheat).
    pub fn index(self) -> i32 {
        match self {
            AntiCheat::Easy => 0,
            AntiCheat::GeneralsOnline => 1,
        }
    }

    /// The choice of a card index; any other index is Easy Anti-Cheat.
    pub fn from_index(index: i32) -> Self {
        if index == 1 {
            AntiCheat::GeneralsOnline
        } else {
            AntiCheat::Easy
        }
    }

    /// The provider identifier (`plugins.anticheat` of settings.json).
    pub fn provider(self) -> &'static str {
        anticheat::PROVIDERS[self.index() as usize]
    }

    /// The choice for a provider identifier (case-insensitive); `None` for an unknown one.
    pub fn from_provider(provider: &str) -> Option<Self> {
        [AntiCheat::Easy, AntiCheat::GeneralsOnline]
            .into_iter()
            .find(|choice| choice.provider().eq_ignore_ascii_case(provider.trim()))
    }
}

/// What the user chose, ready to persist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupChoice {
    pub language: Language,
    /// The Zero Hour folder; `None` when only Generals is set up (S13).
    pub game_directory: Option<PathBuf>,
    /// The Generals folder, when Generals is set up.
    pub generals_directory: Option<PathBuf>,
    /// "Send crash reports" (`send_crash_reports` of launcher.json).
    pub send_crash_reports: bool,
    /// The folders as entered when a junction or link leads to them (S3).
    pub links: FolderLinks,
}

/// The folder each game was entered as when a junction or symbolic link is on its path. The
/// launcher saves the real folder and follows the link again before each launch (S3).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderLinks {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zero_hour: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generals: Option<PathBuf>,
}

impl FolderLinks {
    pub fn get(&self, game: Game) -> Option<&Path> {
        match game {
            Game::ZeroHour => self.zero_hour.as_deref(),
            Game::Generals => self.generals.as_deref(),
        }
    }

    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl SetupChoice {
    /// The game the launcher opens on after setup: Generals when only Generals is set up;
    /// otherwise `None` (the game chosen earlier is kept, Zero Hour by default).
    pub fn start_game(&self) -> Option<Game> {
        (self.game_directory.is_none() && self.generals_directory.is_some())
            .then_some(Game::Generals)
    }

    /// The games set up, Generals first.
    pub fn games(&self) -> Vec<Game> {
        let mut games = Vec::new();
        if self.generals_directory.is_some() {
            games.push(Game::Generals);
        }
        if self.game_directory.is_some() {
            games.push(Game::ZeroHour);
        }
        games
    }
}

/// The switches of the Ready step: the shortcuts (a fresh install only) and crash reports. All on
/// by default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadyChoices {
    pub desktop_shortcut: bool,
    pub start_menu_shortcut: bool,
    pub send_crash_reports: bool,
}

impl Default for ReadyChoices {
    fn default() -> Self {
        Self {
            desktop_shortcut: true,
            start_menu_shortcut: true,
            send_crash_reports: true,
        }
    }
}

/// One line of the Ready step's list of what setup will do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadyItem {
    /// The Visual C++ runtime the game needs.
    Runtime,
    EasyAntiCheat,
    /// The Generals Online launcher itself.
    Launcher,
    /// An upgrade's removal of the old Inno install's all-users pieces (its uninstall entry and
    /// shortcuts; the `retire_old_launcher_machine` job, needs administrator rights).
    OldLauncher,
    /// "Fix common problems" (LAUNCHER_LIFECYCLE §2.4): game folder write access (the
    /// `grant_*_folder_access` jobs, administrator) and the retail INI fix of each game
    /// (unelevated), as [`Session::fixes`] found them.
    CommonFixes,
    /// Generals Online for one game.
    Game(Game),
}

/// A line of the Ready step's list: whether it needs administrator rights, and whether it is
/// already done (nothing to install).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadyStep {
    pub item: ReadyItem,
    pub admin: bool,
    pub done: bool,
}

#[derive(Debug)]
pub struct Session {
    pub stage: Stage,
    pub language: Language,
    /// The game selected in the launcher's rail.
    pub game: Game,
    /// The Zero Hour folder (the one the launcher plays). The Games step keeps it in step with
    /// `zero_hour`. Empty after a Generals-only setup.
    pub game_directory: String,
    /// The Games step: what was found and chosen for each game. `finish_setup` persists the Zero
    /// Hour folder (install store) and the Generals folder (launcher-ui.json).
    pub generals: GameSetup,
    pub zero_hour: GameSetup,
    /// The anti-cheat step: the provider picked (`None` until picked or read from settings.json;
    /// Easy Anti-Cheat then). Kept for this session only; installing and saving the choice are
    /// part of the install step.
    pub anticheat: Option<AntiCheat>,
    /// The License Agreement checkbox of the Agreement step (this session; Install records it).
    pub agreement_accepted: bool,
    /// The anti-cheat step's "EOS P2P" switch (on by default). Easy Anti-Cheat keeps EOS P2P on
    /// whatever it says ([`Session::eos_p2p`]). Saved to client.json by the install step.
    pub eos_p2p: bool,
    /// The Ready step's switches. Kept for this session; `send_crash_reports` is saved by
    /// `finish_setup`, the shortcuts are created by the install.
    pub ready: ReadyChoices,
    /// Setup replaces an older launcher (LAUNCHER_LIFECYCLE §2.2, "Welcome › Upgrade"): only the
    /// launcher is replaced, its shortcuts are kept (so none are offered), and the game folder
    /// and the anti-cheat choice carry over. Set by [`Session::check_old_install`].
    pub upgrade: bool,
    /// The upgrade also removes the old Inno install's all-users pieces, which needs
    /// administrator rights (one prompt).
    pub retire_machine: bool,
    /// The Visual C++ runtime is installed (read when the Ready step opens; until then it counts
    /// as missing).
    pub runtime_installed: bool,
    /// What "Fix common problems" does, found off the UI thread after the Games step
    /// ([`find_common_fixes`]); empty until then and on an upgrade (S3: nothing with the games).
    pub fixes: CommonFixes,
}

/// The common problems setup fixes during the install (S14, S17; LAUNCHER_LIFECYCLE §2.4, §4.1).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommonFixes {
    /// The games whose chosen folder is not writable and will be opened by the elevated helper
    /// for the `Users` group (an administrator-only record names it): one job each.
    pub write_access: Vec<Game>,
    /// Every folder those jobs open (all recorded folders of those games that pass the rules),
    /// named on Ready.
    pub access_folders: Vec<PathBuf>,
    /// The retail INI check (S14) of each chosen game folder that found extra or loose files to
    /// move aside, Generals first.
    pub ini: Vec<IniFix>,
    /// Standard retail archives the retail INI check found changed (not fixable: Ready tells the
    /// player to verify the game files), Generals first.
    pub changed_archives: Vec<PathBuf>,
    /// The folders this was found for (Generals, Zero Hour), to drop a result that arrives after
    /// the choice changed.
    pub checked: (Option<PathBuf>, Option<PathBuf>),
}

/// The INI fix of one game folder: the retail INI check found these files making the game
/// differ from retail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IniFix {
    pub game: Game,
    pub files: Vec<PathBuf>,
    /// The folder is not writable and setup cannot change that: this fix is skipped.
    pub blocked: bool,
}

impl CommonFixes {
    /// Nothing to list: no "Fix common problems" row.
    pub fn is_empty(&self) -> bool {
        self.write_access.is_empty() && self.ini.is_empty()
    }

    /// The row needs the administrator job (write access).
    pub fn needs_admin(&self) -> bool {
        !self.write_access.is_empty()
    }

    /// An INI fix runs during the install.
    pub fn runs_ini_fix(&self) -> bool {
        self.ini.iter().any(|fix| !fix.blocked)
    }
}

/// The retail reference of a game for the retail INI check.
pub fn retail_reference(game: Game) -> crate::inicheck::known_good::Reference {
    match game {
        Game::ZeroHour => crate::inicheck::known_good::Reference::ZeroHour,
        Game::Generals => crate::inicheck::known_good::Reference::Generals,
    }
}

/// What setup can tell about a game folder without elevation; faked in tests.
pub trait FixProbe {
    /// Setup's preview of the folder access job of `game` for its chosen `folder`
    /// (`acl::preview`), and the folders that job would open (`acl::would_grant` over the same
    /// `HKLM` records the helper reads).
    fn folder_access(&self, game: Game, folder: &Path) -> (crate::acl::Preview, Vec<PathBuf>);
    /// The retail INI check of `game`'s chosen `folder` (`inicheck::retail::check`).
    fn retail_ini(&self, game: Game, folder: &Path) -> RetailHealth;
}

/// The real machine: the `HKLM` install records, the folders' access lists and the INI check.
pub struct SystemFixProbe {
    machine: Vec<detect::Candidate>,
}

impl SystemFixProbe {
    /// Reads the machine's install records once (read-only).
    pub fn new() -> Self {
        Self {
            machine: detect::machine_game_folders(&detect::MachineRecords),
        }
    }
}

impl Default for SystemFixProbe {
    fn default() -> Self {
        Self::new()
    }
}

impl FixProbe for SystemFixProbe {
    fn folder_access(&self, game: Game, folder: &Path) -> (crate::acl::Preview, Vec<PathBuf>) {
        let recorded: Vec<PathBuf> = self
            .machine
            .iter()
            .filter(|candidate| candidate.game == game)
            .map(|candidate| candidate.path.clone())
            .collect();
        let access = &crate::acl::SystemFolderAccess;
        (
            crate::acl::preview(folder, &recorded, access),
            crate::acl::would_grant(&recorded, access),
        )
    }
    fn retail_ini(&self, game: Game, folder: &Path) -> RetailHealth {
        let health = crate::inicheck::retail::check(folder, retail_reference(game));
        log::info(
            "Setup",
            &format!("Retail INI check of {game:?}: {health:?}"),
        );
        health
    }
}

/// Finds the common problems of the chosen folders (blocking; run it off the UI thread): each
/// chosen folder that is not writable but will be opened by the helper gets write access, and
/// each chosen folder gets the retail INI check (S14: setup validates retail, no Generals Online
/// files needed). Files to move aside become that game's INI fix, skipped when the folder is not
/// writable and setup cannot change that; a changed retail archive is only reported.
pub fn find_common_fixes(
    generals: Option<&Path>,
    zero_hour: Option<&Path>,
    probe: &dyn FixProbe,
) -> CommonFixes {
    use crate::acl::Preview;
    let mut fixes = CommonFixes {
        checked: (
            generals.map(Path::to_path_buf),
            zero_hour.map(Path::to_path_buf),
        ),
        ..CommonFixes::default()
    };
    for (game, folder) in [(Game::Generals, generals), (Game::ZeroHour, zero_hour)] {
        let Some(folder) = folder else { continue };
        let (access, opened) = probe.folder_access(game, folder);
        if access == Preview::WillGrant {
            fixes.write_access.push(game);
            fixes.access_folders.extend(opened);
        }
        match probe.retail_ini(game, folder) {
            RetailHealth::Movable { files } if !files.is_empty() => fixes.ini.push(IniFix {
                game,
                files,
                blocked: access == Preview::CannotFix,
            }),
            RetailHealth::ArchiveChanged { archive } => fixes.changed_archives.push(archive),
            _ => {}
        }
    }
    fixes
}

impl Default for Session {
    fn default() -> Self {
        Self {
            stage: Stage::default(),
            language: Language::default(),
            game: Game::default(),
            game_directory: String::new(),
            generals: GameSetup::default(),
            zero_hour: GameSetup::default(),
            anticheat: None,
            agreement_accepted: false,
            eos_p2p: true,
            ready: ReadyChoices::default(),
            upgrade: false,
            retire_machine: false,
            runtime_installed: false,
            fixes: CommonFixes::default(),
        }
    }
}

impl Session {
    /// Straight into the launcher for a folder that was validated earlier.
    pub fn launcher(language: Language, game_directory: String) -> Self {
        Self {
            stage: Stage::Launcher,
            language,
            game_directory,
            ..Self::default()
        }
    }

    /// The shortcut switches are offered on a fresh install only.
    pub fn offers_shortcuts(&self) -> bool {
        !self.upgrade
    }

    /// The changed retail archives the Ready step reports (S14); none on an upgrade, which does
    /// nothing with the games.
    pub fn changed_archives(&self) -> &[PathBuf] {
        if self.upgrade {
            &[]
        } else {
            &self.fixes.changed_archives
        }
    }

    /// On onboarding's Welcome: an old Generals Online install (the Velopack or Inno launcher, or
    /// `GeneralsOnlineZH.exe` in a game folder) turns setup into the upgrade. The Zero Hour folder
    /// carries over: the one the old launcher saved (already filled in), else the detected folder
    /// with the old launcher in it, else the first detected one. Without any Zero Hour folder
    /// there is nothing to carry over and setup stays a fresh install.
    pub fn check_old_install(
        &mut self,
        folders: &legacy::Folders,
        registry: &dyn legacy::Registry,
        candidates: &[detect::Candidate],
    ) {
        let mut game_folders: Vec<PathBuf> = candidates.iter().map(|c| c.path.clone()).collect();
        if !self.game_directory.is_empty() {
            game_folders.insert(0, PathBuf::from(&self.game_directory));
        }
        let old = legacy::find_old_install(folders, registry, &game_folders);
        if !old.found() {
            return;
        }
        if self.game_directory.is_empty() {
            let zero_hour = || candidates.iter().filter(|c| c.game == Game::ZeroHour);
            let carried = zero_hour()
                .find(|c| c.path.join(legacy::GAME_FOLDER_LAUNCHER).is_file())
                .or_else(|| zero_hour().next());
            if let Some(candidate) = carried {
                self.zero_hour.found = Some(candidate.clone());
                self.sync_zero_hour();
            }
        }
        if self.game_directory.is_empty() {
            log::info(
                "Setup",
                "An old Generals Online install was found without a Zero Hour folder: fresh install",
            );
            return;
        }
        log::info(
            "Setup",
            &format!(
                "Upgrade from the old launcher (Velopack {}, Inno {}, in the game folder {})",
                old.velopack, old.inno, old.game_folder
            ),
        );
        self.upgrade = true;
        self.retire_machine = old.inno;
    }

    /// What setup will do, in install order: the runtime first, Easy Anti-Cheat when chosen, the
    /// launcher, then Generals Online for each game that is on (Generals first).
    /// An upgrade only replaces the launcher: the old install's all-users pieces (when it has
    /// them) and the launcher, nothing for the games.
    pub fn ready_steps(&self) -> Vec<ReadyStep> {
        if self.upgrade {
            let mut steps = Vec::new();
            if self.retire_machine {
                steps.push(ReadyStep {
                    item: ReadyItem::OldLauncher,
                    admin: true,
                    done: false,
                });
            }
            steps.push(ReadyStep {
                item: ReadyItem::Launcher,
                admin: false,
                done: false,
            });
            return steps;
        }
        let runtime = self.runtime_installed;
        let mut steps = vec![ReadyStep {
            item: ReadyItem::Runtime,
            admin: !runtime,
            done: runtime,
        }];
        // The fixes come right after the runtime (LAUNCHER_LIFECYCLE §2.2), only when setup
        // found something.
        if !self.fixes.is_empty() {
            steps.push(ReadyStep {
                item: ReadyItem::CommonFixes,
                admin: self.fixes.needs_admin(),
                done: false,
            });
        }
        if self.anticheat() == AntiCheat::Easy {
            steps.push(ReadyStep {
                item: ReadyItem::EasyAntiCheat,
                admin: true,
                done: false,
            });
        }
        steps.push(ReadyStep {
            item: ReadyItem::Launcher,
            admin: false,
            done: false,
        });
        steps.extend(
            SETUP_GAMES
                .iter()
                .filter(|&&game| self.is_on(game))
                .map(|&game| ReadyStep {
                    item: ReadyItem::Game(game),
                    admin: false,
                    done: false,
                }),
        );
        steps
    }

    /// Some line of the list still needs administrator rights (Windows asks once).
    pub fn needs_admin(&self) -> bool {
        self.ready_steps()
            .iter()
            .any(|step| step.admin && !step.done)
    }

    /// The anti-cheat of the anti-cheat step: the one picked, else Easy Anti-Cheat.
    pub fn anticheat(&self) -> AntiCheat {
        self.anticheat.unwrap_or_default()
    }

    /// The provider already configured (settings.json of an earlier install) preselects its card,
    /// unless the player picked one in this session. Unknown providers are ignored.
    pub fn preselect_anticheat(&mut self, configured: Option<&str>) {
        if self.anticheat.is_none() {
            self.anticheat = configured.and_then(AntiCheat::from_provider);
        }
    }

    /// EOS P2P after setup: always on with Easy Anti-Cheat, else the switch.
    pub fn eos_p2p(&self) -> bool {
        self.anticheat() == AntiCheat::Easy || self.eos_p2p
    }

    /// The card index of the anti-cheat step: -1 while nothing is picked (the player chooses).
    pub fn anticheat_index(&self) -> i32 {
        self.anticheat.map_or(-1, |choice| choice.index())
    }

    /// A card of the anti-cheat step was picked.
    pub fn set_anticheat(&mut self, choice: AntiCheat) {
        self.anticheat = Some(choice);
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

    /// Fills an empty Zero Hour folder from the saved install path (`saved`) while that folder
    /// still holds the game, so the legacy client keeps the folder it updates and starts from.
    /// Returns whether the folder was filled.
    pub fn fill_game_directory(&mut self, saved: Option<String>, validation_file: &str) -> bool {
        if !self.game_directory.is_empty() {
            return false;
        }
        let Some(folder) = saved
            .as_deref()
            .and_then(detect::normalize_directory)
            .filter(|folder| detect::has_game_installation(folder, validation_file))
        else {
            return false;
        };
        self.game_directory = folder.to_string_lossy().into_owned();
        true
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
        let raw = raw.trim().trim_matches('"').trim();
        let folder = validate_setup_game(game, raw)?;
        let setup = self.setup_mut(game);
        // A linked folder stays as entered, so the choice can remember its link.
        setup.picked = Some(detect::entered_link(raw).unwrap_or(folder));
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
            // Welcome › Upgrade: no Games and no Anti-cheat step.
            Stage::Welcome => Stage::Agreement,
            Stage::Agreement => {
                if !self.agreement_accepted {
                    return Err(Validation::AgreementRequired);
                }
                // An upgrade has no Games and no Anti-cheat step.
                if self.upgrade {
                    Stage::Ready
                } else {
                    Stage::Game
                }
            }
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
                    let folder = validate_game(&self.game_directory)?;
                    self.game_directory = detect::entered_link(&self.game_directory)
                        .unwrap_or(folder)
                        .to_string_lossy()
                        .into_owned();
                }
                Stage::AntiCheat
            }
            Stage::AntiCheat => {
                if self.anticheat.is_none() {
                    return Err(Validation::AntiCheatRequired);
                }
                Stage::Ready
            }
            _ => return Err(Validation::InvalidStage),
        };
        Ok(())
    }

    pub fn back(&mut self) {
        self.stage = match self.stage {
            Stage::Ready if self.upgrade => Stage::Agreement,
            Stage::Ready => Stage::AntiCheat,
            Stage::AntiCheat => Stage::Game,
            Stage::Game => Stage::Agreement,
            Stage::Agreement => Stage::Welcome,
            other => other,
        };
    }

    /// The choice to persist. The folders are validated again here, so files removed after the
    /// earlier check are caught. A setup with only Generals on finishes too (S13).
    pub fn choice(&self) -> Result<SetupChoice, Validation> {
        if self.stage != Stage::Ready {
            return Err(Validation::InvalidStage);
        }
        let mut links = FolderLinks::default();
        let generals_directory = match self.generals.folder() {
            Some(folder) if self.is_on(Game::Generals) => {
                let folder = folder.to_string_lossy();
                links.generals = detect::entered_link(&folder);
                Some(validate_setup_game(Game::Generals, &folder)?)
            }
            _ => None,
        };
        // Zero Hour switched off, or Generals alone without any Zero Hour folder: none is saved.
        let zero_hour_off = self.zero_hour.skipped
            || (generals_directory.is_some() && self.game_directory.is_empty());
        let game_directory = if zero_hour_off {
            None
        } else {
            links.zero_hour = detect::entered_link(&self.game_directory);
            Some(validate_game(&self.game_directory)?)
        };
        if game_directory.is_none() && generals_directory.is_none() {
            return Err(Validation::NoGameSelected);
        }
        Ok(SetupChoice {
            language: self.language,
            game_directory,
            generals_directory,
            send_crash_reports: self.ready.send_crash_reports,
            links,
        })
    }

    pub fn complete(&mut self) {
        self.stage = Stage::Launcher;
    }

    /// "Open Generals Online" after setup: the launcher on `game`, with the Zero Hour folder
    /// setup saved; none when Zero Hour was not set up (a switched-off game is never loaded).
    pub fn open_launcher(&mut self, game: Game, zero_hour: Option<&Path>) {
        self.game = game;
        self.game_directory = zero_hour
            .map(|folder| folder.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.complete();
    }
}

const UI_STATE_SCHEMA: u32 = 1;
const UI_STATE_LIMIT: u64 = 256 * 1024;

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

/// Launcher-owned UI preferences (the `ui` object of `%LOCALAPPDATA%\genonline\settings.launcher.json`): the language,
/// the game selected in the rail and the Generals folder setup confirmed.
///
/// Fields added later are optional and keep schema 1: a file without them is read as before, and
/// one without a Generals folder is written in the older shape, so an older launcher still reads
/// it. Unknown fields (a newer launcher's) still fail closed: the file is ignored, never rewritten.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiState {
    pub schema: u32,
    pub language: Language,
    /// Added with the game rail, so optional (schema 1 files without it are Zero Hour).
    #[serde(default)]
    pub game: Game,
    /// The Generals folder setup confirmed (S13; the Zero Hour folder lives in the install
    /// store). Added with the installer, so optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generals_folder: Option<PathBuf>,
    /// The linked folders setup was given (S3). Added with link support, so optional.
    #[serde(default, skip_serializing_if = "FolderLinks::is_empty")]
    pub links: FolderLinks,
}

/// The key of `settings.launcher.json` that holds the [`UiState`].
const UI_KEY: &str = crate::settings::json::UI_KEY;

pub fn load_ui_state(path: &Path) -> io::Result<Option<UiState>> {
    let bytes = match fsutil::read_limited(path, UI_STATE_LIMIT) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut file: serde_json::Value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    let Some(ui) = file.get_mut(UI_KEY) else {
        return Ok(None);
    };
    let state: UiState = serde_json::from_value(ui.take()).map_err(io::Error::other)?;
    if state.schema != UI_STATE_SCHEMA {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Unsupported launcher UI state",
        ));
    }
    Ok(Some(state))
}

/// Saves the language and the rail's game, keeping the Generals folder and the links of a
/// readable file.
pub fn save_ui_state(path: &Path, language: Language, game: Game) -> io::Result<()> {
    let (generals_folder, links) = load_ui_state(path)
        .ok()
        .flatten()
        .map(|state| (state.generals_folder, state.links))
        .unwrap_or_default();
    save_setup_ui_state(path, language, game, generals_folder.as_deref(), &links)
}

/// Writes the whole UI state (setup: the Generals folder is replaced, `None` removes it) into the
/// `ui` object and keeps every other key of the file. A file that is not a JSON object is left
/// as it is and reported.
pub fn save_setup_ui_state(
    path: &Path,
    language: Language,
    game: Game,
    generals_folder: Option<&Path>,
    links: &FolderLinks,
) -> io::Result<()> {
    let mut file = match fsutil::read_limited(path, UI_STATE_LIMIT) {
        Ok(bytes) => {
            serde_json::from_slice::<serde_json::Value>(&bytes).map_err(io::Error::other)?
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => serde_json::json!({}),
        Err(e) => return Err(e),
    };
    let state = UiState {
        schema: UI_STATE_SCHEMA,
        language,
        game,
        generals_folder: generals_folder.map(Path::to_path_buf),
        links: links.clone(),
    };
    let object = file
        .as_object_mut()
        .ok_or_else(|| io::Error::other("settings.launcher.json is not an object"))?;
    object.insert(
        UI_KEY.to_owned(),
        serde_json::to_value(&state).map_err(io::Error::other)?,
    );
    let json = serde_json::to_vec_pretty(&file).map_err(io::Error::other)?;
    fsutil::atomic_write(path, &json)
}

/// The version of the License Agreement this launcher shows (`docs/legal/EULA.md`).
pub const AGREEMENT_VERSION: &str = "1.0";

/// The License Agreement as plain text for the Agreement step: the draft banner, the markdown
/// marks and the review notes at the end are left out.
pub fn agreement_text() -> String {
    plain_text(include_str!("../docs/legal/EULA.md"))
}

fn plain_text(markdown: &str) -> String {
    let mut out = String::new();
    for line in markdown.lines() {
        if line.starts_with("## Notes for review") {
            break;
        }
        if line.starts_with('>') || line.trim() == "---" {
            continue;
        }
        let line = line.replace(['*', '`'], "");
        let text = if let Some(title) = line.strip_prefix("# ") {
            title.to_uppercase()
        } else if let Some(heading) = line.strip_prefix("## ") {
            if !out.is_empty() && !out.ends_with("\n\n") {
                out.push('\n');
            }
            heading.to_owned()
        } else if let Some(item) = line.strip_prefix("- ") {
            format!("\u{2022} {item}")
        } else {
            line
        };
        if text.trim().is_empty() && out.ends_with("\n\n") {
            continue;
        }
        out.push_str(&text);
        out.push('\n');
    }
    out.trim().to_owned()
}

/// Records that the License Agreement was accepted (`agreement` of `settings.launcher.json`, with
/// its version and the UTC time), keeping every other key of the file.
pub fn record_agreement(path: &Path) -> io::Result<()> {
    let mut file = match fsutil::read_limited(path, UI_STATE_LIMIT) {
        Ok(bytes) => {
            serde_json::from_slice::<serde_json::Value>(&bytes).map_err(io::Error::other)?
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => serde_json::json!({}),
        Err(e) => return Err(e),
    };
    let object = file
        .as_object_mut()
        .ok_or_else(|| io::Error::other("settings.launcher.json is not an object"))?;
    object.insert(
        "agreement".to_owned(),
        serde_json::json!({
            "version": AGREEMENT_VERSION,
            "accepted_at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        }),
    );
    let json = serde_json::to_vec_pretty(&file).map_err(io::Error::other)?;
    fsutil::atomic_write(path, &json)
}

/// The first session: the launcher when a valid game folder is saved and this launcher finished
/// onboarding before (`launcher-ui.json` exists), otherwise setup. On this launcher's first run a
/// valid folder an older launcher saved is pre-filled.
/// The language is the saved one; on the very first run it is the Windows UI language when the
/// launcher has that translation, else English. A malformed UI state is logged and ignored
/// (English); it is never overwritten until setup finishes.
///
/// `installed` is the start-up's answer to "is a launcher installed" (`role`, LAUNCHER_LIFECYCLE
/// §2.1 step 1): without an installed launcher setup runs even when `launcher-ui.json` exists,
/// pre-filled from it ([`without_install`]).
pub fn initial_session(paths: &AppPaths, updater: &UpdaterSettings, installed: bool) -> Session {
    let session = initial_session_for(paths, updater, Language::system());
    if installed {
        session
    } else {
        without_install(session)
    }
}

/// The session of a start with no installed launcher (one-launcher S2): setup, pre-filled with
/// what was saved before (the language, the game to open on, the Zero Hour and Generals
/// folders), so a download after an uninstall installs again instead of opening the home.
pub fn without_install(session: Session) -> Session {
    Session {
        stage: Stage::default(),
        ..session
    }
}

/// [`initial_session`] with the first-run language given (the Windows UI language).
pub fn initial_session_for(
    paths: &AppPaths,
    updater: &UpdaterSettings,
    first_run_language: Language,
) -> Session {
    // No UI state at all means this launcher never finished onboarding, even when an older
    // launcher already saved the game folder.
    let (language, game, first_run, generals_folder) = match load_ui_state(&paths.ui_state()) {
        Ok(Some(state)) => (state.language, state.game, false, state.generals_folder),
        Ok(None) => (first_run_language, Game::default(), true, None),
        Err(error) => {
            log::warning("Startup", &format!("Ignoring launcher UI state: {error}"));
            (Language::default(), Game::default(), false, None)
        }
    };
    // Without Generals, a saved Generals tab opens on Zero Hour.
    let game = if GENERALS_ENABLED {
        game
    } else {
        Game::ZeroHour
    };
    // The Generals folder setup confirmed, while it still holds Generals.
    let generals = generals_folder
        .filter(|_| GENERALS_ENABLED)
        .filter(|folder| validate_setup_game(Game::Generals, &folder.to_string_lossy()).is_ok());
    let with_generals = |mut session: Session| {
        session.generals.picked = generals.clone();
        session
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
        return with_generals(Session {
            game,
            ..Session::launcher(language, directory)
        });
    }
    // A Generals-only setup (S13): the launcher, on the Generals tab.
    if !first_run && generals.is_some() {
        return with_generals(Session {
            game: Game::Generals,
            ..Session::launcher(language, String::new())
        });
    }
    Session {
        language,
        game,
        ..Session::default()
    }
}

/// "Finish setup": persists "Send crash reports" (`send_crash_reports` of launcher.json), the
/// language, the Generals folder and the game to open on (launcher-ui.json) and the Zero Hour
/// folder into the launcher's real state locations (`HKCU\Software\GeneralsOnline\InstallPath`,
/// or the data-dir stand-in). A Generals-only setup saves no Zero Hour folder and opens on
/// Generals (S13). Never touches the game folders.
///
/// launcher.json comes first and is read again, so every other key survives; a malformed one is
/// never overwritten and stops setup before anything else is saved (the player's crash report
/// choice must not be lost). settings.client.json gets the same key right after, because the
/// game client reads only that file and sends reports when the key is missing.
pub fn finish_setup(
    paths: &AppPaths,
    updater: &UpdaterSettings,
    choice: &SetupChoice,
) -> io::Result<()> {
    save_send_crash_reports(paths, choice.send_crash_reports)?;
    // A game chosen earlier (setup run again) is kept, unless only Generals is set up.
    let game = choice.start_game().unwrap_or_else(|| {
        load_ui_state(&paths.ui_state())
            .ok()
            .flatten()
            .map_or(Game::default(), |state| state.game)
    });
    save_setup_ui_state(
        &paths.ui_state(),
        choice.language,
        game,
        choice.generals_directory.as_deref(),
        &choice.links,
    )?;
    let Some(game_directory) = &choice.game_directory else {
        return Ok(());
    };
    let saved = detect::persist_if_valid(
        paths.install_store().as_ref(),
        game_directory,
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

/// Writes `send_crash_reports` at the top level of launcher.json (created with the defaults when
/// missing), keeping every other key, then into settings.client.json.
fn save_send_crash_reports(paths: &AppPaths, on: bool) -> io::Result<()> {
    let path = paths.launcher_json();
    let mut file = LauncherSettingsFile::load_or_create(&path).map_err(io::Error::other)?;
    file.set_send_crash_reports(on);
    file.save(&path).map_err(io::Error::other)?;
    crate::crash_report::set_enabled(on);
    save_client_crash_reports(paths, on);
    Ok(())
}

/// Follows the saved link of `game`'s folder again before a launch (S3). Returns the real folder,
/// saved in place of `current`, when the link now leads to another game folder, and `None` when
/// the folder has no link or still leads to `current`. A link that no longer leads to the game is
/// refused with the reason setup would give.
pub fn relink_folder(
    paths: &AppPaths,
    game: Game,
    current: &Path,
) -> Result<Option<PathBuf>, Validation> {
    let Some(state) = load_ui_state(&paths.ui_state()).ok().flatten() else {
        return Ok(None);
    };
    let Some(link) = state.links.get(game) else {
        return Ok(None);
    };
    let real = validate_setup_game(game, &link.to_string_lossy())?;
    if real == current {
        return Ok(None);
    }
    let saved = match game {
        Game::ZeroHour => paths.install_store().set(&real.to_string_lossy()),
        Game::Generals => save_setup_ui_state(
            &paths.ui_state(),
            state.language,
            state.game,
            Some(&real),
            &state.links,
        ),
    };
    if let Err(error) = saved {
        log::error(
            "Game",
            "Could not save the new target of the game folder link",
            &error,
        );
    }
    Ok(Some(real))
}

/// Saves `real`, the folder [`validate_setup_game`] made of `raw`, as `game`'s retail folder from
/// Settings (S4), where setup saves it. The link of `raw` is kept to follow before each launch (S3).
pub fn save_retail_folder(paths: &AppPaths, game: Game, raw: &str, real: &Path) -> io::Result<()> {
    let state = load_ui_state(&paths.ui_state()).ok().flatten();
    let (language, rail, mut generals, mut links) = state.map_or_else(
        || {
            (
                Language::default(),
                Game::default(),
                None,
                FolderLinks::default(),
            )
        },
        |state| {
            (
                state.language,
                state.game,
                state.generals_folder,
                state.links,
            )
        },
    );
    let link = detect::entered_link(raw);
    match game {
        Game::ZeroHour => {
            paths.install_store().set(&real.to_string_lossy())?;
            links.zero_hour = link;
        }
        Game::Generals => {
            generals = Some(real.to_path_buf());
            links.generals = link;
        }
    }
    save_setup_ui_state(
        &paths.ui_state(),
        language,
        rail,
        generals.as_deref(),
        &links,
    )
}

/// Writes `send_crash_reports` into settings.client.json. A failure is logged and never stops
/// setup or Play, because Play writes it again and a newer client file is left as it is.
fn save_client_crash_reports(paths: &AppPaths, on: bool) {
    if let Err(error) = client::save_value(
        &paths.client_json(),
        &["send_crash_reports"],
        on.into(),
        false,
    ) {
        log::warning(
            "Settings",
            &format!("Could not write send_crash_reports: {error}"),
        );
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

/// This launcher finished onboarding before: `launcher-ui.json` exists (a malformed one counts,
/// like in [`initial_session_for`]).
pub fn setup_completed(paths: &AppPaths) -> bool {
    !matches!(load_ui_state(&paths.ui_state()), Ok(None))
}

/// The start-up retirement of the old launchers (LAUNCHER_LIFECYCLE §2.3): once setup was
/// completed, every start runs `retire` (the Velopack launcher) and moves the old launcher's
/// `launcher.json` ([`move_launcher_json`]). On a first run nothing happens while the player is
/// still in onboarding: both wait for Install. Returns whether they ran.
pub fn startup_retirement(paths: &AppPaths, retire: impl FnOnce()) -> bool {
    if !setup_completed(paths) {
        log::info(
            "Startup",
            "First run: the old launchers are retired at Install, not now",
        );
        return false;
    }
    retire();
    match move_launcher_json(paths) {
        Ok(true) => log::info("Startup", "Moved launcher.json to LocalAppData"),
        Ok(false) => {}
        Err(error) => log::error("Startup", "Could not move launcher.json", &error),
    }
    true
}

/// The client Play runs (`LauncherState::play_client`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayClient {
    /// The new client in this game folder.
    New(PathBuf),
    /// The legacy Zero Hour client in the retail folder.
    Legacy,
}

/// launcher.json plus the effective launch options for the launcher home.
#[derive(Debug)]
pub struct LauncherState {
    /// The game of the rail.
    pub game: Game,
    /// The Zero Hour retail folder: the legacy update and launch pipeline works on it.
    pub game_dir: PathBuf,
    /// The Generals retail folder (empty when Generals is not set up).
    pub generals_dir: PathBuf,
    pub launcher: LauncherSettingsFile,
    pub options: LaunchOptions,
    /// The channels serve the new clients (a content key is configured). Without it the launcher
    /// knows the legacy client and any new client it finds in a game folder.
    pub delivery: bool,
    /// The games whose live channel follows the new feed (a live pointer is published). The
    /// others stay on the legacy client on live.
    pub new_on_live: Vec<Game>,
}

fn resolve_options(
    launcher: &LauncherSettingsFile,
    paths: &AppPaths,
    args: &[OsString],
) -> LaunchOptions {
    let ini = match IniDocument::read(&paths.options_ini()) {
        Ok(document) => document.values(),
        Err(error) => {
            log::warning("Settings", &format!("Options.ini is unreadable: {error}"));
            Default::default()
        }
    };
    LaunchOptions::resolve(launcher, &ini, display::native_resolution, args)
}

impl LauncherState {
    /// The first load of the home (spec 13.3): create `GeneralsOnlineData`, load or create
    /// launcher.json, apply the Options.ini resolution and the command-line overrides. Problems
    /// are logged and fall back to defaults; a malformed launcher.json is never overwritten.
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
        let options = resolve_options(&launcher, paths, args);
        Self {
            game: Game::ZeroHour,
            game_dir,
            generals_dir: PathBuf::new(),
            launcher,
            options,
            delivery: false,
            new_on_live: Vec::new(),
        }
    }

    /// Resolves the launch options again from the Options.ini of the game of the rail, because
    /// the game reads the command line after Options.ini and a stale resolution overrides it.
    pub fn reread_options(&mut self, paths: &AppPaths, args: &[OsString]) {
        self.options = resolve_options(&self.launcher, &paths.for_game(self.game), args);
    }

    /// The game of the rail can be played. With delivery the live channel is the legacy Zero Hour
    /// client in its retail folder and the test channel is the new client in its game folder.
    /// Without it Zero Hour always plays and another game needs its client in its game folder.
    pub fn client_installed(&self, paths: &AppPaths) -> bool {
        if self.follows_new_client() {
            return installed_client(paths, self.game, self.retail_dir(), self.delivery_channel())
                .is_some();
        }
        if self.delivery {
            return self.game == Game::ZeroHour;
        }
        self.game == Game::ZeroHour || self.new_client_folder(paths).is_some()
    }

    /// No feed offers a client of the game of the rail on this channel: it has no legacy client
    /// here and no pointer is published for the channel.
    pub fn nothing_offered(&self, paths: &AppPaths) -> bool {
        !self.client_installed(paths) && !self.follows_new_client()
    }

    /// The Live channel has a client of the game of the rail: the legacy client or a published
    /// live pointer.
    pub fn live_offered(&self) -> bool {
        self.game == Game::ZeroHour || self.new_on_live.contains(&self.game)
    }

    /// The Test channel offers new clients, which the Live channel may not.
    pub fn test_channel_offered(&self) -> bool {
        self.delivery
    }

    /// The game of the rail runs the new client: the test channel, or the live channel once its
    /// pointer is published. Without delivery nothing follows the new feed.
    pub fn follows_new_client(&self) -> bool {
        self.delivery && (self.use_test_client() || self.new_on_live.contains(&self.game))
    }

    /// The channel the new client of the game of the rail is fetched from.
    pub fn delivery_channel(&self) -> Channel {
        if self.use_test_client() {
            Channel::Test
        } else {
            Channel::Live
        }
    }

    /// The game folder of the new client that Play runs. With delivery it runs only while the
    /// channel follows the new feed, because until then live is the legacy client.
    fn new_client_folder(&self, paths: &AppPaths) -> Option<PathBuf> {
        if !self.new_client_allowed() {
            return None;
        }
        installed_client(paths, self.game, self.retail_dir(), self.delivery_channel())
    }

    /// The client Play runs for the game of the rail, the one the Troubleshooting repairs act
    /// on. `None` when the game has no client on its channel yet, because only Zero Hour has a
    /// legacy client and a channel on the new feed needs its client installed first.
    pub fn play_client(&self, paths: &AppPaths) -> Option<PlayClient> {
        if let Some(folder) = self.new_client_folder(paths) {
            return Some(PlayClient::New(folder));
        }
        (self.game == Game::ZeroHour && !self.follows_new_client()).then_some(PlayClient::Legacy)
    }

    /// The client that Play starts is the new one: it is installed and the channel allows it.
    /// The executable [`Self::play_client`] starts. Without a client it is the new client's name
    /// in the retail folder, so a check of it reports the client as missing.
    pub fn play_client_exe(&self, paths: &AppPaths) -> PathBuf {
        match self.play_client(paths) {
            Some(PlayClient::New(folder)) => folder.join(self.game.client_exe()),
            Some(PlayClient::Legacy) => {
                let clients = ClientsConfig::legacy();
                let test =
                    process::runs_test_client(self.has_test_client(), self.use_test_client());
                let exe = if test {
                    &clients.test.exe
                } else {
                    &clients.live.exe
                };
                self.game_dir.join(exe)
            }
            None => self.retail_dir().join(self.game.client_exe()),
        }
    }

    /// The release of the new client Play runs, from its install record. `None` for the legacy
    /// client, whose release is read from its own version marker.
    pub fn play_client_release(&self, paths: &AppPaths) -> Option<String> {
        let Some(PlayClient::New(_)) = self.play_client(paths) else {
            return None;
        };
        crate::versions::State::read(&crate::layout::install_state_file(paths, self.game))
            .get(self.delivery_channel())
            .map(|marker| marker.release.clone())
    }

    pub fn runs_new_client(&self, paths: &AppPaths) -> bool {
        self.new_client_folder(paths).is_some()
    }

    /// The new client may run for the game of the rail: always without delivery, with it only
    /// while the channel follows the new feed.
    pub fn new_client_allowed(&self) -> bool {
        !self.delivery || self.follows_new_client()
    }

    /// The folder of the client that Play runs, with its Easy Anti-Cheat files and plugins: the
    /// game folder of the new client, else the retail folder of the legacy client. The two never
    /// share one, so each client's Easy Anti-Cheat is looked at, installed and repaired in its
    /// own folder and under its own product.
    pub fn anticheat_folder(&self, paths: &AppPaths) -> PathBuf {
        self.new_client_folder(paths)
            .unwrap_or_else(|| self.retail_dir().to_path_buf())
    }

    /// The home offers to install the new client of the game of the rail: the channel follows the
    /// new feed, no client yet and a retail folder for its `-setCwd`.
    pub fn can_install_client(&self, paths: &AppPaths) -> bool {
        self.follows_new_client()
            && !self.retail_dir().as_os_str().is_empty()
            && installed_client(paths, self.game, self.retail_dir(), self.delivery_channel())
                .is_none()
    }

    /// The home may offer to update the installed new client: the channel follows the new feed
    /// and there is a client in the game folder.
    pub fn can_update_client(&self, paths: &AppPaths) -> bool {
        self.follows_new_client()
            && installed_client(paths, self.game, self.retail_dir(), self.delivery_channel())
                .is_some()
    }

    /// The channel selector is offered: delivery serves a test channel, or the legacy test
    /// executable of Zero Hour exists.
    pub fn offers_channel(&self) -> bool {
        self.delivery || (self.game == Game::ZeroHour && self.has_test_client())
    }

    /// The retail folder of the game of the rail.
    pub fn retail_dir(&self) -> &Path {
        match self.game {
            Game::ZeroHour => &self.game_dir,
            Game::Generals => &self.generals_dir,
        }
    }

    /// The channel selector is offered when the legacy test executable exists.
    pub fn has_test_client(&self) -> bool {
        process::has_test_client(&self.game_dir, ClientsConfig::legacy())
    }

    /// `channel` (or the legacy key) selects the test environment.
    pub fn use_test_client(&self) -> bool {
        self.launcher.channel() == Channel::Test
    }

    /// Persists the channel choice (`channel` and its legacy mirror). The file is read again
    /// first so edits made elsewhere survive, and unknown fields are kept.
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

    /// Persists "Automatically update the game". The file is read again first so edits made
    /// elsewhere survive.
    pub fn set_auto_update(&mut self, paths: &AppPaths, on: bool) -> Result<(), SettingsError> {
        let path = paths.launcher_json();
        let mut latest = LauncherSettingsFile::load_or_create(&path)?;
        latest.set_auto_update(on);
        latest.save(&path)?;
        self.launcher = latest;
        Ok(())
    }

    /// What installing the community patch as a data pack of the new client needs, owned so it can
    /// move to a background thread. `None` without a new client.
    pub fn community_patch_request(
        &self,
        paths: &AppPaths,
        updater: &UpdaterSettings,
    ) -> Option<patch_pack::Request> {
        let folder = self.new_client_folder(paths)?;
        let documents_file =
            fsutil::resolve_below(paths.documents_data(), &updater.community_patch.file).ok()?;
        Some(patch_pack::Request {
            game: self.game,
            enabled: community_patch_enabled_in(&paths.settings_json()),
            game_folder: folder.parent().unwrap_or(&folder).to_path_buf(),
            documents_file,
            known: version::known_patch_hashes(updater, &paths.community_patch_cache()),
        })
    }

    /// Before Play: writes `network.environment`, `send_crash_reports` and the ordered
    /// `data.include` and `data.exclude` of the client in the game folder into
    /// settings.client.json. The game is not running here.
    /// Problems are logged and the launch goes on with the file as it is. Returns what the active
    /// profile made of `custom\`, which the caller shows: a modded session is labelled so, and an
    /// entry that is gone is named.
    pub fn write_client_settings(&self, paths: &AppPaths) -> Option<profiles::Resolved> {
        let folder = self.new_client_folder(paths)?;
        let settings = paths.client_json();
        let environment = if self.use_test_client() {
            client::Environment::Test
        } else {
            client::Environment::Live
        };
        if let Err(error) = client::save_environment(&settings, environment, false) {
            log::warning(
                "Settings",
                &format!("Could not write network.environment: {error}"),
            );
        }
        save_client_crash_reports(paths, self.launcher.send_crash_reports());
        let info = exemeta::read(&folder.join(self.game.client_exe())).ok()?;
        let baseline = info.baseline_data_pack.as_deref().map(baseline_version)?;
        self.apply_profile(paths, &folder, baseline)
    }

    /// The profiles of the game of the rail, with the built-in one first.
    pub fn profiles(&self) -> profiles::GameProfiles {
        profiles::read(&self.launcher, self.game)
    }

    /// Makes `id` the active profile of the game of the rail and saves it. The file is read again
    /// first so edits made elsewhere survive.
    pub fn set_active_profile(&mut self, paths: &AppPaths, id: &str) -> Result<(), SettingsError> {
        let path = paths.launcher_json();
        let mut latest = LauncherSettingsFile::load_or_create(&path)?;
        let mut all = profiles::read(&latest, self.game);
        all.set_active(id)
            .map_err(|error| SettingsError::Io(io::Error::other(error.to_string())))?;
        profiles::write(&mut latest, self.game, &all);
        latest.save(&path)?;
        self.launcher = latest;
        Ok(())
    }

    /// Writes `data.include` and `data.exclude` for the active profile: its entries of `custom\`
    /// first, in order, then the default data packs (the baseline of the client folder `folder`
    /// and the community patch). `None` when the baseline is not there or the file cannot be
    /// written. Nothing in `custom\` is touched.
    pub fn apply_profile(
        &self,
        paths: &AppPaths,
        folder: &Path,
        baseline: &str,
    ) -> Option<profiles::Resolved> {
        // The client folder is the live or test folder of the game folder.
        let game_folder = folder.parent().unwrap_or(folder);
        let settings = paths.client_json();
        let profile = self.profiles().active_profile();
        let resolved = profiles::resolve(game_folder, &profile);
        let selection = datapacks::Selection {
            user: Vec::new(),
            baseline_version: baseline.to_owned(),
            community_patch: community_patch_enabled_in(&paths.settings_json())
                .then(|| datapacks::newest(game_folder, datapacks::COMMUNITY_PATCH))
                .flatten(),
        };
        let mut include = resolved.include.clone();
        include.extend(datapacks::include_list(
            self.game,
            folder,
            game_folder,
            &selection,
        ));
        let baseline_file =
            layout::data_dir(folder).join(datapacks::baseline(self.game, baseline).file_name());
        if !baseline_file.is_file() {
            return None;
        }
        if let Err(error) = datapacks::apply_include(
            &settings,
            folder,
            game_folder,
            &include,
            &profile.exclude,
            false,
        ) {
            log::warning(
                "Settings",
                &format!("Could not write data.include: {error}"),
            );
            return None;
        }
        Some(resolved)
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
                // An unreadable settings.json simply disables EAC.
                log::warning("Game", &format!("settings.json could not be read: {error}"));
                None
            }
        };
        let pending = restart::pending_now(&paths.pending_restart()).map(|p| p.component);
        process::plan_launch(&LaunchInputs {
            game_dir: &self.game_dir,
            clients: ClientsConfig::legacy(),
            incoming_args: game_args,
            options: self.options,
            use_test_client: self.use_test_client(),
            settings: settings.as_ref(),
            offline,
            pending_restart: pending,
        })
    }
}

impl LauncherState {
    /// Play: the client in the game folder when one is installed ([`Self::plan_play_game`]), else
    /// the legacy [`Self::plan_play`], unchanged.
    pub fn plan_route(
        &self,
        paths: &AppPaths,
        game_args: &[OsString],
        offline: bool,
        eac_installed: bool,
    ) -> Result<LaunchPlan, LaunchError> {
        if self.new_client_folder(paths).is_some() {
            self.plan_play_game(paths, game_args, offline, eac_installed)
        } else if self.game == Game::Generals {
            Err(LaunchError::ExecutableMissing(Game::Generals.client_exe()))
        } else {
            self.plan_play(paths, game_args, offline)
        }
    }

    /// The launch of the client in the game folder (CLIENT_LAYOUT): `-setCwd` is this game
    /// folder, the anti-cheat toggle is settings.client.json's, and the options, offline flag and
    /// pending restart are the legacy Play's.
    pub fn plan_play_game(
        &self,
        paths: &AppPaths,
        game_args: &[OsString],
        offline: bool,
        eac_installed: bool,
    ) -> Result<LaunchPlan, LaunchError> {
        let game = self.game;
        let channel = self.delivery_channel();
        // An update that was interrupted is finished from the kept versions before Play starts.
        repair_view(paths, game, self.retail_dir(), channel)
            .map_err(|error| LaunchError::Spawn(io::Error::other(error.to_string())))?;
        let folder = installed_client(paths, game, self.retail_dir(), channel)
            .ok_or_else(|| LaunchError::ExecutableMissing(game.client_exe()))?;
        let anticheat = read_client_anticheat(&paths.client_json());
        let pending = restart::pending_now(&paths.pending_restart()).map(|p| p.component);
        process::plan_game_launch(&process::GameLaunchInputs {
            game,
            game_folder: &folder,
            retail_dir: self.retail_dir(),
            anticheat: &anticheat,
            eac_installed,
            overlays: &[],
            incoming_args: game_args,
            options: self.options,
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

    /// One poll: idle, starting (no game window yet) or running.
    pub fn poll(&self) -> process::GameState {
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
    /// The release Play runs: the installed new client's, else the legacy client's.
    pub release: Option<String>,
    /// The release of the installed new client of the channel that was read, if any.
    pub client_release: Option<String>,
    /// The release of the legacy client in the retail folder, if any; Live shows it while it does
    /// not follow the new feed, whichever channel is selected.
    pub legacy_release: Option<String>,
    pub patch: PatchStatus,
    /// `data_packs.use_community_data_patch` (a disabled patch never recommends a repair).
    pub patch_enabled: bool,
    pub anticheat_provider: String,
    pub anticheat_available: bool,
    /// The known providers installed in the game folder (the Options picker offers these).
    pub anticheat_installed: Vec<&'static str>,
    /// The renamed client is in the game folder (only it has EOS P2P, so Options shows the switch).
    pub new_client: bool,
    /// EOS P2P in effect: client.json `plugins.transport`, always on with Easy Anti-Cheat.
    pub eos_p2p: bool,
    /// The EOS plugin EOS P2P needs (`plugins/genonline_eos`) is installed.
    pub eos_plugin_installed: bool,
    /// The Easy Anti-Cheat launcher the selected client starts online and whether it is in the
    /// game folder (`None`: Easy Anti-Cheat is not used for it). A missing file makes Play fail.
    pub eac_launcher: Option<process::EacLauncherFile>,
}

/// The version in the exe's `GenOnlineBaselineDataPack`: the value may also carry a `name@`
/// prefix and the `.gpk` suffix.
fn baseline_version(value: &str) -> &str {
    let version = value.rsplit('@').next().unwrap_or(value);
    version.strip_suffix(".gpk").unwrap_or(version)
}

/// `use_community_data_patch` of the `settings.json` at `path` (true when it cannot be read).
pub fn community_patch_enabled_in(path: &Path) -> bool {
    version::community_patch_enabled(GameSettingsFile::try_load(path).ok().flatten().as_ref())
}

/// The client folder of `channel` (`live` or `test`, with `genonline_<game>.exe` in it), else
/// `None`.
fn installed_client(
    paths: &AppPaths,
    game: Game,
    game_dir: &Path,
    channel: Channel,
) -> Option<PathBuf> {
    crate::layout::installed_client_folder(paths, game, game_dir, channel)
}

/// Finishes the update a channel folder of `game` was left in, from `versions\` and with no
/// network. Returns whether there was one. A game folder without a client has nothing to repair.
pub fn repair_view(
    paths: &AppPaths,
    game: Game,
    game_dir: &Path,
    channel: Channel,
) -> Result<bool, crate::versions::ViewError> {
    use crate::layout::{Location, game_folder};
    for location in [Location::AppData, Location::InsideRetail] {
        let root = game_folder(paths, game, location, game_dir);
        if crate::versions::view_state(&root, game, channel)
            == crate::versions::ViewState::Interrupted
        {
            return crate::versions::repair_view(&root, game, channel);
        }
    }
    Ok(false)
}

/// The folder the anti-cheat options and the Easy Anti-Cheat setup lookup use: the client folder
/// of the channel (it holds `genonline_<game>_protected.exe`, `EasyAntiCheat\` and
/// `plugins\genonline_eos\`), else the retail game folder.
pub fn anticheat_folder(
    paths: &AppPaths,
    game: Game,
    game_dir: &Path,
    channel: Channel,
) -> PathBuf {
    installed_client(paths, game, game_dir, channel).unwrap_or_else(|| game_dir.to_path_buf())
}

/// The Easy Anti-Cheat launcher Play starts online, as `process::plan_game_launch` picks it:
/// `genonline_<game>_protected.exe` beside the client when settings.client.json selects
/// `genonline_eos`.
fn client_eac_launcher(
    game: Game,
    folder: &Path,
    client_json: &Path,
) -> Option<process::EacLauncherFile> {
    let anticheat = read_client_anticheat(client_json);
    if !anticheat.eq_ignore_ascii_case(crate::settings::json::ANTICHEAT_EOS) {
        return None;
    }
    let name = game.protected_exe();
    Some(process::EacLauncherFile {
        present: folder.join(&name).is_file(),
        name,
    })
}

/// Reads the executable, the patch file and the anti-cheat files, so run it off the UI thread.
/// `clients` and `use_test_client` pick the client whose Easy Anti-Cheat launcher is checked.
/// On a channel that uses v2 the anti-cheat facts come from its installed client folder.
pub fn gather_home(
    paths: &AppPaths,
    updater: &UpdaterSettings,
    game: Game,
    game_dir: &Path,
    clients: &ClientsConfig,
    use_test_client: bool,
    new_client: bool,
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
    let channel = if use_test_client {
        Channel::Test
    } else {
        Channel::Live
    };
    if new_client && let Err(error) = repair_view(paths, game, game_dir, channel) {
        log::warning(
            "Delivery",
            &format!("The client could not be repaired: {error}"),
        );
    }
    let client = new_client
        .then(|| installed_client(paths, game, game_dir, channel))
        .flatten();
    let anticheat_dir = client.clone().unwrap_or_else(|| game_dir.to_path_buf());
    // The new client shows the provider of client.json because Play picks its exe from it.
    let provider = if client.is_some() {
        if crate::settings::json::is_easy_anticheat_value(&read_client_anticheat(
            &paths.client_json(),
        )) {
            crate::settings::json::ANTICHEAT_EASY
        } else {
            crate::settings::json::ANTICHEAT_GENERALS_ONLINE
        }
        .to_owned()
    } else {
        anticheat::resolve(&anticheat_dir, configured.as_deref())
    };
    let available = anticheat::is_available(&anticheat_dir, &provider);
    let eos_p2p = crate::settings::client::eos_p2p_effective(
        &provider,
        crate::settings::client::read_eos_p2p(&paths.client_json()),
    );
    // The release of the client in the game folder is in its exe resource (S19).
    let client_release = client
        .as_ref()
        .and_then(|folder| exemeta::read(&folder.join(game.client_exe())).ok())
        .filter(|info| info.numeric != [0; 4])
        .map(|info| info.release());
    Home {
        release: client_release.clone().or_else(|| facts.release.clone()),
        client_release,
        legacy_release: facts.release,
        patch: facts.patch,
        // The new client loads the patch from its own data packs (`data.include`), never the
        // legacy file in Documents, so that file's state asks for no repair there.
        patch_enabled: !new_client && version::community_patch_enabled(settings.as_ref()),
        anticheat_provider: provider,
        anticheat_available: available,
        anticheat_installed: anticheat::installed(&anticheat_dir),
        new_client: anticheat::new_client_installed(&anticheat_dir),
        eos_p2p,
        eos_plugin_installed: anticheat::eos_plugin_installed(&anticheat_dir),
        eac_launcher: match &client {
            Some(folder) => client_eac_launcher(game, folder, &paths.client_json()),
            None => {
                process::eac_launcher_file(game_dir, clients, use_test_client, settings.as_ref())
            }
        },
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

    /// Launcher 2026.11.3 opened the home with no Zero Hour folder while the saved install path
    /// held the Steam game, so the legacy update started the helper without `--target`.
    #[test]
    fn the_legacy_update_request_targets_the_saved_zero_hour_folder() {
        use crate::updater::{
            apply::{ApplyRequest, Mode},
            helper::{self, HelperCommand},
        };
        let zero_hour = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let updater = updater();
        let saved = zero_hour.path().to_string_lossy().into_owned();
        paths.install_store().set(&saved).unwrap();
        let mut session = Session::launcher(Language::English, String::new());

        assert!(session.fill_game_directory(
            paths.install_store().get(),
            &updater.installation_discovery.validation_file
        ));
        let launcher = LauncherState::load(&paths, PathBuf::from(&session.game_directory), &[]);
        assert_eq!(launcher.game_dir, zero_hour.path());

        let request = ApplyRequest {
            staging: scratch.path().join("Updates").join("staging"),
            target: launcher.game_dir.clone(),
            documents: paths.documents_data().to_path_buf(),
            version: "100126_QFE6".into(),
            install_eac: false,
            install_eos: false,
            mode: Mode::Interactive,
        };
        let args = helper::apply_arguments_with_runtime(
            &request,
            Path::new("genonline_launcher.exe"),
            7,
            None,
            true,
            None,
        );
        match helper::parse(&args).unwrap() {
            HelperCommand::Apply { request, .. } => {
                assert!(!request.target.as_os_str().is_empty());
                assert_eq!(request.target, zero_hour.path());
            }
            other => panic!("not an apply: {other:?}"),
        }

        // A folder already in use is kept, and a saved path without the game fills nothing.
        assert!(!session.fill_game_directory(Some("elsewhere".into()), "W3DZH.big"));
        let mut empty = Session::launcher(Language::English, String::new());
        let gone = tempfile::tempdir().unwrap();
        assert!(!empty.fill_game_directory(
            Some(gone.path().to_string_lossy().into_owned()),
            "W3DZH.big"
        ));
        assert!(empty.game_directory.is_empty());
    }

    #[test]
    fn invalid_game_stays_in_setup() {
        let mut s = fresh();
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

    /// A fresh setup that has accepted the License Agreement: the next Next leads to Games.
    fn fresh() -> Session {
        Session {
            stage: Stage::Agreement,
            agreement_accepted: true,
            ..Session::default()
        }
    }

    fn at_games() -> Session {
        let mut s = fresh();
        s.advance().unwrap();
        s
    }

    /// The anti-cheat step with Easy Anti-Cheat picked: on to Review.
    fn past_anticheat(s: &mut Session) {
        assert_eq!(s.stage, Stage::AntiCheat);
        s.set_anticheat(AntiCheat::Easy);
        s.advance().unwrap();
        assert_eq!(s.stage, Stage::Ready);
    }

    #[test]
    fn the_agreement_step_needs_the_checkbox_before_games_or_ready() {
        let mut s = Session::default();
        s.advance().unwrap();
        assert_eq!(s.stage, Stage::Agreement);
        assert_eq!(s.advance(), Err(Validation::AgreementRequired));
        s.agreement_accepted = true;
        s.advance().unwrap();
        assert_eq!(s.stage, Stage::Game);
        s.back();
        assert_eq!(s.stage, Stage::Agreement);
        s.back();
        assert_eq!(s.stage, Stage::Welcome);

        // An upgrade skips Games and Anti-cheat but still asks.
        let mut up = Session {
            upgrade: true,
            ..Session::default()
        };
        up.advance().unwrap();
        assert_eq!(up.advance(), Err(Validation::AgreementRequired));
        up.agreement_accepted = true;
        up.advance().unwrap();
        assert_eq!(up.stage, Stage::Ready);
        up.back();
        assert_eq!(up.stage, Stage::Agreement);
    }

    #[test]
    fn the_agreement_text_is_plain_and_complete() {
        let text = agreement_text();
        assert!(text.starts_with("GENERALS ONLINE LICENSE AGREEMENT"));
        assert!(text.contains("1. It is open source"));
        assert!(text.contains("Epic Online Services and Easy Anti-Cheat are provided \"as is\""));
        for bad in ["**", "DRAFT", "Notes for review", "```", "\n\n\n"] {
            assert!(!text.contains(bad), "{bad:?}");
        }
    }

    #[test]
    fn the_acceptance_is_recorded_next_to_the_other_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.launcher.json");
        fs::write(&path, r#"{"windowed": true, "ui": {"language": "x"}}"#).unwrap();
        record_agreement(&path).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["agreement"]["version"], AGREEMENT_VERSION);
        assert!(
            saved["agreement"]["accepted_at"]
                .as_str()
                .unwrap()
                .ends_with('Z')
        );
        assert_eq!(saved["windowed"], true);
        assert_eq!(saved["ui"]["language"], "x");
    }

    #[test]
    fn the_anticheat_step_sits_between_games_and_review() {
        let zh = game();
        let mut s = at_games();
        s.set_game_directory(&zh.path().to_string_lossy());
        s.advance().unwrap();
        assert_eq!(s.stage, Stage::AntiCheat);
        // The player picks: nothing is preselected on a fresh setup, and Next waits for the pick.
        assert_eq!(s.anticheat_index(), -1);
        assert_eq!(s.advance(), Err(Validation::AntiCheatRequired));
        assert_eq!(s.stage, Stage::AntiCheat);
        s.set_anticheat(AntiCheat::Easy);
        assert_eq!(s.anticheat_index(), 0);
        s.advance().unwrap();
        assert_eq!(s.stage, Stage::Ready);
        // Back from Review returns to the anti-cheat step with the choice kept, then to Games.
        s.back();
        assert_eq!(s.stage, Stage::AntiCheat);
        assert_eq!(s.anticheat(), AntiCheat::Easy);
        s.back();
        assert_eq!(s.stage, Stage::Game);
    }

    #[test]
    fn generals_online_anticheat_needs_no_terms() {
        let zh = game();
        let mut s = at_games();
        s.set_game_directory(&zh.path().to_string_lossy());
        s.advance().unwrap();
        s.set_anticheat(AntiCheat::GeneralsOnline);
        s.advance().unwrap();
        assert_eq!(s.stage, Stage::Ready);
        assert_eq!(s.anticheat().provider(), "goanticheat");
    }

    /// EOS P2P (S1, S3): on by default; Generals Online Anti-Cheat follows the switch, Easy
    /// Anti-Cheat keeps it on.
    #[test]
    fn eos_p2p_is_on_by_default_and_always_on_with_easy_anticheat() {
        let mut s = Session::default();
        assert!(s.eos_p2p);
        s.set_anticheat(AntiCheat::GeneralsOnline);
        assert!(s.eos_p2p());
        s.eos_p2p = false;
        assert!(!s.eos_p2p());
        s.set_anticheat(AntiCheat::Easy);
        assert!(s.eos_p2p());
    }

    #[test]
    fn a_configured_provider_preselects_its_card_once() {
        let mut s = Session::default();
        s.preselect_anticheat(Some("GoAntiCheat"));
        assert_eq!(s.anticheat(), AntiCheat::GeneralsOnline);
        // A pick of this session wins over settings.json.
        s.set_anticheat(AntiCheat::Easy);
        s.preselect_anticheat(Some("goanticheat"));
        assert_eq!(s.anticheat(), AntiCheat::Easy);
        // Unknown or missing providers leave the default.
        let mut t = Session::default();
        t.preselect_anticheat(Some("vendor"));
        t.preselect_anticheat(None);
        assert_eq!(t.anticheat(), AntiCheat::Easy);
        assert_eq!(t.anticheat().provider(), "easyanticheat");
    }

    #[test]
    fn anticheat_cards_follow_the_provider_order() {
        for (index, provider) in anticheat::PROVIDERS.iter().enumerate() {
            let choice = AntiCheat::from_index(index as i32);
            assert_eq!(choice.index(), index as i32);
            assert_eq!(choice.provider(), *provider);
        }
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
        past_anticheat(&mut s);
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
        past_anticheat(&mut s);
        // S13: Generals alone finishes (it is saved and the launcher opens on it).
        let choice = s.choice().unwrap();
        assert_eq!(choice.game_directory, None);
        assert_eq!(choice.generals_directory.as_deref(), Some(gn.path()));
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
    fn the_ready_step_finishes_with_the_crash_report_choice() {
        let dir = game();
        let mut s = fresh();
        s.set_game_directory(&dir.path().to_string_lossy());
        s.advance().unwrap();
        s.advance().unwrap();
        past_anticheat(&mut s);
        // On by default; no confirmation is needed to finish.
        assert!(s.choice().unwrap().send_crash_reports);
        s.ready.send_crash_reports = false;
        let choice = s.choice().unwrap();
        assert!(!choice.send_crash_reports);
        assert_eq!(choice.game_directory.as_deref(), Some(dir.path()));
    }

    #[test]
    fn the_session_carries_the_ready_switches_all_on_by_default() {
        let mut s = Session::default();
        assert_eq!(
            s.ready,
            ReadyChoices {
                desktop_shortcut: true,
                start_menu_shortcut: true,
                send_crash_reports: true,
            }
        );
        // A fresh install offers the shortcut switches; an upgrade keeps the old shortcuts.
        assert!(s.offers_shortcuts());
        s.upgrade = true;
        assert!(!s.offers_shortcuts());
        // The launcher session starts with the same defaults.
        let launcher = Session::launcher(Language::German, "x".into());
        assert_eq!(launcher.ready, ReadyChoices::default());
        assert!(launcher.offers_shortcuts());
    }

    fn step(item: ReadyItem, admin: bool, done: bool) -> ReadyStep {
        ReadyStep { item, admin, done }
    }

    /// A probe with fixed answers per folder (retail INI files unless `ini` says otherwise);
    /// records which games and folders got the retail INI check.
    struct Probe {
        access: Vec<(PathBuf, crate::acl::Preview)>,
        /// Other recorded folders of the same game the helper would open as well.
        also_opened: Vec<PathBuf>,
        ini: Vec<(PathBuf, RetailHealth)>,
        ini_checked: Mutex<Vec<(Game, PathBuf)>>,
    }

    impl Probe {
        fn new(access: &[(&Path, crate::acl::Preview)], ini: &[(&Path, RetailHealth)]) -> Self {
            Self {
                access: access
                    .iter()
                    .map(|(path, preview)| (path.to_path_buf(), *preview))
                    .collect(),
                also_opened: Vec::new(),
                ini: ini
                    .iter()
                    .map(|(path, health)| (path.to_path_buf(), health.clone()))
                    .collect(),
                ini_checked: Mutex::new(Vec::new()),
            }
        }
    }

    fn movable(names: &[&str]) -> RetailHealth {
        RetailHealth::Movable {
            files: names.iter().map(PathBuf::from).collect(),
        }
    }

    impl FixProbe for Probe {
        fn folder_access(&self, _game: Game, folder: &Path) -> (crate::acl::Preview, Vec<PathBuf>) {
            let preview = self
                .access
                .iter()
                .find(|(path, _)| path == folder)
                .map_or(crate::acl::Preview::Writable, |(_, preview)| *preview);
            let mut opened = Vec::new();
            if preview == crate::acl::Preview::WillGrant {
                opened.push(folder.to_path_buf());
                opened.extend(self.also_opened.iter().cloned());
            }
            (preview, opened)
        }
        fn retail_ini(&self, game: Game, folder: &Path) -> RetailHealth {
            self.ini_checked
                .lock()
                .unwrap()
                .push((game, folder.to_path_buf()));
            self.ini
                .iter()
                .find(|(path, _)| path == folder)
                .map_or(RetailHealth::Retail, |(_, health)| health.clone())
        }
    }

    /// A fresh install at Ready with Generals Online Anti-Cheat, the runtime installed and both
    /// games chosen, with the fixes `probe` finds.
    fn ready_with(zh: &Path, gn: &Path, probe: &Probe) -> Session {
        let mut s = at_games();
        s.set_detected(
            Game::ZeroHour,
            &[candidate(zh, Origin::Steam, Game::ZeroHour)],
        );
        s.set_detected(
            Game::Generals,
            &[candidate(gn, Origin::EaRegistry, Game::Generals)],
        );
        s.advance().unwrap();
        s.set_anticheat(AntiCheat::GeneralsOnline);
        s.advance().unwrap();
        s.runtime_installed = true;
        let choice = s.choice().unwrap();
        s.fixes = find_common_fixes(
            choice.generals_directory.as_deref(),
            choice.game_directory.as_deref(),
            probe,
        );
        s
    }

    fn fresh_lines(fixes: Option<ReadyStep>) -> Vec<ReadyStep> {
        let mut lines = vec![step(ReadyItem::Runtime, false, true)];
        lines.extend(fixes);
        lines.extend([
            step(ReadyItem::Launcher, false, false),
            step(ReadyItem::Game(Game::Generals), false, false),
            step(ReadyItem::Game(Game::ZeroHour), false, false),
        ]);
        lines
    }

    /// S14 / S17: "Fix common problems" is listed (after the runtime) only when setup found
    /// something: an Admin row for a folder the helper will open, with or without the INI fix;
    /// a plain row for the INI fix alone; none when nothing is wrong.
    #[test]
    fn the_fix_row_is_listed_only_when_something_is_found() {
        use crate::acl::Preview::{CannotFix, WillGrant};
        let (zh, gn) = (game(), generals());
        let fix_row = |admin| Some(step(ReadyItem::CommonFixes, admin, false));

        // Zero Hour protected but recorded by the machine, INI mismatch: both, Admin.
        let ini = [(zh.path(), movable(&["990_Decals.big"]))];
        let probe = Probe::new(&[(zh.path(), WillGrant)], &ini);
        let s = ready_with(zh.path(), gn.path(), &probe);
        assert_eq!(s.ready_steps(), fresh_lines(fix_row(true)));
        assert_eq!(s.fixes.write_access, [Game::ZeroHour]);
        assert_eq!(
            s.fixes.ini,
            [IniFix {
                game: Game::ZeroHour,
                files: vec![PathBuf::from("990_Decals.big")],
                blocked: false,
            }]
        );
        assert!(s.fixes.runs_ini_fix() && s.needs_admin());

        // Write access alone (retail INI files): Admin row, no INI fix.
        let probe = Probe::new(&[(zh.path(), WillGrant)], &[]);
        let s = ready_with(zh.path(), gn.path(), &probe);
        assert_eq!(s.ready_steps(), fresh_lines(fix_row(true)));
        assert!(!s.fixes.runs_ini_fix());

        // A writable folder with an INI mismatch: the row without Admin.
        let probe = Probe::new(&[], &ini);
        let s = ready_with(zh.path(), gn.path(), &probe);
        assert_eq!(s.ready_steps(), fresh_lines(fix_row(false)));
        assert!(s.fixes.runs_ini_fix() && !s.needs_admin());

        // A protected folder no administrator-only record names, INI mismatch: the row says it
        // cannot be fixed; no job, the INI fix is skipped.
        let probe = Probe::new(&[(zh.path(), CannotFix)], &ini);
        let s = ready_with(zh.path(), gn.path(), &probe);
        assert_eq!(s.ready_steps(), fresh_lines(fix_row(false)));
        assert!(s.fixes.ini[0].blocked && !s.fixes.runs_ini_fix() && !s.needs_admin());

        // Nothing wrong (writable, or protected with retail files; a changed archive or an
        // unknown verdict has nothing to fix): no row.
        let changed = RetailHealth::ArchiveChanged {
            archive: zh.path().join("INIZH.big"),
        };
        let unknown = RetailHealth::Unknown {
            reason: "no verdict".into(),
        };
        for probe in [
            Probe::new(&[], &[]),
            Probe::new(&[(zh.path(), CannotFix)], &[]),
            Probe::new(&[], &[(zh.path(), changed)]),
            Probe::new(&[], &[(gn.path(), unknown)]),
        ] {
            let s = ready_with(zh.path(), gn.path(), &probe);
            assert_eq!(s.ready_steps(), fresh_lines(None));
            assert!(s.fixes.is_empty());
        }
    }

    /// S14: setup runs the retail INI check on every chosen game folder (Generals first). A
    /// Movable result lists the fix for that game; an ArchiveChanged one gives the Ready notice
    /// (never a fix); both games alike.
    #[test]
    fn both_games_get_the_retail_ini_check() {
        use crate::acl::Preview::WillGrant;
        let (zh, gn) = (game(), generals());
        let probe = Probe::new(&[(gn.path(), WillGrant)], &[]);
        let s = ready_with(zh.path(), gn.path(), &probe);
        assert_eq!(
            *probe.ini_checked.lock().unwrap(),
            [
                (Game::Generals, gn.path().to_path_buf()),
                (Game::ZeroHour, zh.path().to_path_buf())
            ]
        );
        assert_eq!(s.fixes.write_access, [Game::Generals]);
        assert_eq!(s.fixes.access_folders, [gn.path().to_path_buf()]);
        assert!(s.fixes.ini.is_empty() && s.changed_archives().is_empty());
        assert_eq!(
            s.fixes.checked,
            (Some(gn.path().to_path_buf()), Some(zh.path().to_path_buf()))
        );

        // Movable on both games: one fix each, Generals first; no notice.
        let probe = Probe::new(
            &[],
            &[
                (zh.path(), movable(&["zh.big"])),
                (gn.path(), movable(&["gn.big"])),
            ],
        );
        let s = ready_with(zh.path(), gn.path(), &probe);
        let games: Vec<(Game, Vec<PathBuf>)> = s
            .fixes
            .ini
            .iter()
            .map(|fix| (fix.game, fix.files.clone()))
            .collect();
        assert_eq!(
            games,
            [
                (Game::Generals, vec![PathBuf::from("gn.big")]),
                (Game::ZeroHour, vec![PathBuf::from("zh.big")])
            ]
        );
        assert!(s.fixes.runs_ini_fix() && s.changed_archives().is_empty());
        assert_eq!(
            s.ready_steps(),
            fresh_lines(Some(step(ReadyItem::CommonFixes, false, false)))
        );

        // ArchiveChanged on both games: the notice names both archives; no fix row.
        let (zh_big, gn_big) = (zh.path().join("INIZH.big"), gn.path().join("INI.big"));
        let probe = Probe::new(
            &[],
            &[
                (
                    zh.path(),
                    RetailHealth::ArchiveChanged {
                        archive: zh_big.clone(),
                    },
                ),
                (
                    gn.path(),
                    RetailHealth::ArchiveChanged {
                        archive: gn_big.clone(),
                    },
                ),
            ],
        );
        let s = ready_with(zh.path(), gn.path(), &probe);
        assert_eq!(s.changed_archives(), [gn_big, zh_big]);
        assert!(s.fixes.is_empty() && !s.fixes.runs_ini_fix());
        assert_eq!(s.ready_steps(), fresh_lines(None));

        // A Generals-only setup checks the Generals folder alone.
        let probe = Probe::new(&[], &[(gn.path(), movable(&["x.big"]))]);
        let fixes = find_common_fixes(Some(gn.path()), None, &probe);
        assert_eq!(
            *probe.ini_checked.lock().unwrap(),
            [(Game::Generals, gn.path().to_path_buf())]
        );
        assert_eq!(fixes.ini.len(), 1);
        assert_eq!(fixes.ini[0].game, Game::Generals);
    }

    /// B2: the Ready note's folders are every folder the selected job opens (the chosen one and
    /// any other recorded folder of that game), never a folder of an unselected game.
    #[test]
    fn the_fixes_list_every_folder_the_job_opens() {
        use crate::acl::Preview::WillGrant;
        let (zh, gn) = (game(), generals());
        let mut probe = Probe::new(&[(zh.path(), WillGrant)], &[]);
        probe.also_opened = vec![PathBuf::from(r"C:\Games\Second Zero Hour")];
        let s = ready_with(zh.path(), gn.path(), &probe);
        assert_eq!(s.fixes.write_access, [Game::ZeroHour]);
        assert_eq!(
            s.fixes.access_folders,
            [
                zh.path().to_path_buf(),
                PathBuf::from(r"C:\Games\Second Zero Hour")
            ]
        );
        assert!(!s.fixes.access_folders.contains(&gn.path().to_path_buf()));
    }

    /// S3: an upgrade does nothing with the games, so no fix row and no changed-archive notice
    /// even when fixes were found.
    #[test]
    fn an_upgrade_lists_no_common_fixes() {
        let zh = game();
        let mut s = upgrade(zh.path(), false);
        s.advance().unwrap();
        s.fixes = CommonFixes {
            write_access: vec![Game::ZeroHour],
            ini: vec![IniFix {
                game: Game::ZeroHour,
                files: vec![PathBuf::from("990_Decals.big")],
                blocked: false,
            }],
            changed_archives: vec![PathBuf::from("INIZH.big")],
            ..CommonFixes::default()
        };
        assert_eq!(s.ready_steps(), [step(ReadyItem::Launcher, false, false)]);
        assert!(!s.needs_admin());
        assert!(s.changed_archives().is_empty());
    }

    #[test]
    fn the_ready_list_names_what_setup_will_do_in_install_order() {
        let (zh, gn) = (game(), generals());
        let mut s = at_games();
        s.set_detected(
            Game::ZeroHour,
            &[candidate(zh.path(), Origin::Steam, Game::ZeroHour)],
        );
        s.set_detected(
            Game::Generals,
            &[candidate(gn.path(), Origin::FirstDecade, Game::Generals)],
        );
        s.advance().unwrap();
        past_anticheat(&mut s);
        // Easy Anti-Cheat, both games, no runtime yet: the runtime and EAC need administrator.
        assert_eq!(
            s.ready_steps(),
            [
                step(ReadyItem::Runtime, true, false),
                step(ReadyItem::EasyAntiCheat, true, false),
                step(ReadyItem::Launcher, false, false),
                step(ReadyItem::Game(Game::Generals), false, false),
                step(ReadyItem::Game(Game::ZeroHour), false, false),
            ]
        );
        assert!(s.needs_admin());
        // Generals Online Anti-Cheat, Generals switched off, the runtime already installed:
        // nothing needs administrator.
        s.set_anticheat(AntiCheat::GeneralsOnline);
        s.set_game_on(Game::Generals, false);
        s.runtime_installed = true;
        assert_eq!(
            s.ready_steps(),
            [
                step(ReadyItem::Runtime, false, true),
                step(ReadyItem::Launcher, false, false),
                step(ReadyItem::Game(Game::ZeroHour), false, false),
            ]
        );
        assert!(!s.needs_admin());
        // Easy Anti-Cheat alone still asks.
        s.set_anticheat(AntiCheat::Easy);
        assert!(s.needs_admin());
    }

    #[test]
    fn pasted_paths_lose_quotes_and_spaces() {
        let dir = game();
        let mut s = fresh();
        s.set_game_directory(&format!("  \"{}\"  ", dir.path().display()));
        assert_eq!(s.game_directory, dir.path().to_string_lossy());
        s.advance().unwrap();
        s.advance().unwrap();
        past_anticheat(&mut s);
        assert_eq!(s.game_directory, dir.path().to_string_lossy());
    }

    #[test]
    fn back_from_ready_keeps_the_switches() {
        let mut s = Session {
            stage: Stage::Ready,
            ..Default::default()
        };
        s.ready.desktop_shortcut = false;
        s.back();
        assert_eq!(s.stage, Stage::AntiCheat);
        assert!(!s.ready.desktop_shortcut);
    }

    #[test]
    fn changing_language_preserves_state() {
        let mut s = Session {
            stage: Stage::Ready,
            game_directory: "example".into(),
            ..Default::default()
        };
        s.ready.send_crash_reports = false;
        s.language = Language::German;
        assert_eq!(s.stage, Stage::Ready);
        assert!(!s.ready.send_crash_reports);
        assert_eq!(s.game_directory, "example");
    }

    #[test]
    fn files_rechecked_at_confirmation() {
        let dir = game();
        let mut s = Session {
            stage: Stage::Ready,
            game_directory: dir.path().to_string_lossy().into(),
            ..Default::default()
        };
        fs::remove_file(dir.path().join("Generals.exe")).unwrap();
        assert_eq!(s.choice(), Err(Validation::MissingGameFiles));
        s.back();
        assert_eq!(s.stage, Stage::AntiCheat);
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
            stage: Stage::Ready,
            game_directory: game.path().to_string_lossy().into(),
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
        s.agreement_accepted = true;
        s.advance().unwrap();
        s.advance().unwrap();
        past_anticheat(&mut s);
        finish_setup(&paths, &updater, &s.choice().unwrap()).unwrap();
        let reopened = initial_session_for(&paths, &updater, Language::English);
        assert_eq!(reopened.stage, Stage::Launcher);
        assert_eq!(reopened.language, Language::German);
    }

    /// one-launcher S2: `launcher-ui.json` without an installed launcher gives setup, with the
    /// saved language and game folders filled in.
    #[test]
    fn saved_settings_without_an_installed_launcher_give_a_prefilled_setup() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let updater = updater();
        let choice = SetupChoice {
            language: Language::German,
            game_directory: Some(game.path().to_path_buf()),
            generals_directory: None,
            send_crash_reports: true,
            links: FolderLinks::default(),
        };
        finish_setup(&paths, &updater, &choice).unwrap();
        let saved = initial_session_for(&paths, &updater, Language::English);
        assert_eq!(saved.stage, Stage::Launcher);

        let session = without_install(saved);
        assert_eq!(session.stage, Stage::Welcome);
        assert_eq!(session.language, Language::German);
        assert_eq!(session.game_directory, game.path().to_string_lossy());
        // Setup goes on from there like a first run with a folder filled in.
        let mut s = session;
        s.advance().unwrap();
        s.agreement_accepted = true;
        s.advance().unwrap();
        s.advance().unwrap();
        past_anticheat(&mut s);
        assert_eq!(
            s.choice().unwrap().game_directory.as_deref(),
            Some(game.path())
        );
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
            game_directory: Some(game.path().to_path_buf()),
            generals_directory: None,
            send_crash_reports: true,
            links: FolderLinks::default(),
        };
        finish_setup(&paths, &updater, &choice).unwrap();
        fs::remove_file(game.path().join("W3DZH.big")).unwrap();
        let session = initial_session_for(&paths, &updater, Language::English);
        assert_eq!(session.stage, Stage::Welcome);
        assert_eq!(session.language, Language::German);
    }

    fn launcher_json(paths: &AppPaths) -> serde_json::Value {
        serde_json::from_str(&fs::read_to_string(paths.launcher_json()).unwrap()).unwrap()
    }

    #[test]
    fn finish_setup_saves_send_crash_reports_in_launcher_json() {
        let game = game();
        let (_dir, paths) = sandbox();
        let mut choice = SetupChoice {
            language: Language::English,
            game_directory: Some(game.path().to_path_buf()),
            generals_directory: None,
            send_crash_reports: true,
            links: FolderLinks::default(),
        };
        // No launcher.json yet: created with the key on.
        finish_setup(&paths, &updater(), &choice).unwrap();
        assert_eq!(launcher_json(&paths)["send_crash_reports"], true);
        // Switched off: written as false, at the top level.
        choice.send_crash_reports = false;
        finish_setup(&paths, &updater(), &choice).unwrap();
        assert_eq!(launcher_json(&paths)["send_crash_reports"], false);
        assert!(
            !LauncherSettingsFile::load_or_create(&paths.launcher_json())
                .unwrap()
                .send_crash_reports()
        );
        assert_eq!(client_json(&paths)["send_crash_reports"], false);
        choice.send_crash_reports = true;
        finish_setup(&paths, &updater(), &choice).unwrap();
        assert_eq!(client_json(&paths)["send_crash_reports"], true);
    }

    fn client_json(paths: &AppPaths) -> serde_json::Value {
        serde_json::from_str(&fs::read_to_string(paths.client_json()).unwrap()).unwrap()
    }

    #[test]
    fn finish_setup_keeps_every_key_of_a_moved_launcher_json() {
        let game = game();
        let (_dir, paths) = sandbox();
        // The old launcher's file, moved from Documents at startup.
        put(
            &paths.old_launcher_json(),
            r#"{"channel":"test","windowed":true,"future_top":{"a":[1,2]}}"#,
        );
        assert!(move_launcher_json(&paths).unwrap());
        let choice = SetupChoice {
            language: Language::English,
            game_directory: Some(game.path().to_path_buf()),
            generals_directory: None,
            send_crash_reports: false,
            links: FolderLinks::default(),
        };
        finish_setup(&paths, &updater(), &choice).unwrap();
        let saved = launcher_json(&paths);
        assert_eq!(saved["send_crash_reports"], false);
        assert_eq!(saved["channel"], "test");
        assert_eq!(saved["windowed"], true);
        assert_eq!(saved["future_top"], serde_json::json!({"a": [1, 2]}));
    }

    #[test]
    fn a_malformed_launcher_json_stops_setup_and_is_kept() {
        let game = game();
        let (_dir, paths) = sandbox();
        put(&paths.launcher_json(), "{ broken");
        let choice = SetupChoice {
            language: Language::English,
            game_directory: Some(game.path().to_path_buf()),
            generals_directory: None,
            send_crash_reports: false,
            links: FolderLinks::default(),
        };
        // The crash choice cannot be saved: setup does not finish, and nothing else is saved.
        assert!(finish_setup(&paths, &updater(), &choice).is_err());
        assert_eq!(
            fs::read_to_string(paths.launcher_json()).unwrap(),
            "{ broken"
        );
        assert_eq!(paths.install_store().get(), None);
    }

    #[test]
    fn finish_setup_fails_when_files_vanished() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        fs::remove_file(game.path().join("W3DZH.big")).unwrap();
        let choice = SetupChoice {
            language: Language::English,
            game_directory: Some(game.path().to_path_buf()),
            generals_directory: None,
            send_crash_reports: true,
            links: FolderLinks::default(),
        };
        let error = finish_setup(&paths, &updater(), &choice).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(paths.install_store().get(), None);
    }

    #[test]
    fn unsupported_ui_state_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher-ui.json");
        fs::write(&path, r#"{"ui":{"schema":2,"language":"English"}}"#).unwrap();
        assert!(load_ui_state(&path).is_err());
        fs::write(
            &path,
            r#"{"ui":{"schema":1,"language":"English","extra":1}}"#,
        )
        .unwrap();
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
        assert!(!monitor.poll().running());
        monitor.launch(&plan, &spawner).unwrap();
        assert_eq!(spawner.1.borrow().len(), 1);
        assert!(monitor.poll().running());
        exited.store(true, Ordering::SeqCst);
        assert!(monitor.poll().running());
        assert!(monitor.poll().running());
        assert!(
            !monitor.poll().running(),
            "three quiet polls end the session"
        );
    }

    fn resolution_args(plan: &LaunchPlan) -> (String, String) {
        let value = |flag: &str| {
            let index = plan.args.iter().position(|a| a == flag).unwrap();
            plan.args[index + 1].to_string_lossy().into_owned()
        };
        (value("-xres"), value("-yres"))
    }

    #[test]
    fn a_launch_after_options_ini_changed_passes_the_new_resolution() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let client = paths.local_root().join("zerohour").join("live");
        fs::create_dir_all(&client).unwrap();
        fs::write(client.join("genonline_zerohour.exe"), "inert").unwrap();
        fs::create_dir_all(paths.documents_data()).unwrap();
        fs::write(paths.options_ini(), "Resolution = 1600 900\r\n").unwrap();
        let mut state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
        fs::write(paths.options_ini(), "Resolution = 1920 1080\r\n").unwrap();
        state.reread_options(&paths, &[]);
        let plan = state.plan_route(&paths, &[], false, true).unwrap();
        assert_eq!(resolution_args(&plan), ("1920".into(), "1080".into()));
        assert_eq!((state.options.width, state.options.height), (1920, 1080));
    }

    #[test]
    fn the_generals_selection_launches_with_the_generals_options_ini() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let generals = paths.for_game(Game::Generals);
        fs::create_dir_all(paths.documents_data()).unwrap();
        fs::create_dir_all(generals.documents_data()).unwrap();
        fs::write(paths.options_ini(), "Resolution = 1600 900\r\n").unwrap();
        fs::write(generals.options_ini(), "Resolution = 1280 720\r\n").unwrap();
        let mut state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
        state.game = Game::Generals;
        state.reread_options(&paths, &[]);
        assert_eq!((state.options.width, state.options.height), (1280, 720));
    }

    #[test]
    fn play_starts_the_client_of_the_game_folder_when_one_is_installed() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let client = paths.local_root().join("zerohour").join("live");
        fs::create_dir_all(&client).unwrap();
        fs::write(client.join("genonline_zerohour.exe"), "inert").unwrap();
        let state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
        let plan = state.plan_route(&paths, &[], false, true).unwrap();
        assert_eq!(plan.exe_name, "genonline_zerohour.exe");
        assert_eq!(plan.exe_path, client.join("genonline_zerohour.exe"));
        assert_eq!(plan.working_dir, game.path());
        assert!(plan.args.iter().any(|a| a == game.path().as_os_str()));
        assert!(!plan.args.iter().any(|a| a == "-packs"));
    }

    /// S22: the Troubleshooting repairs act on the client Play runs, and a game with no client
    /// for its channel has nothing to repair.
    #[test]
    fn the_troubleshooting_target_is_the_client_play_runs_for_each_game_and_channel() {
        let zero_hour = game();
        let generals = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let mut state = LauncherState::load(&paths, zero_hour.path().to_path_buf(), &[]);
        state.generals_dir = generals.path().to_path_buf();
        state.delivery = true;
        let install = |game: &str, channel: &str| {
            let folder = paths.local_root().join(game).join(channel);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join(format!("genonline_{game}.exe")), "inert").unwrap();
            folder
        };

        // Live legacy: Zero Hour plays the legacy client, Generals has none.
        assert_eq!(state.play_client(&paths), Some(PlayClient::Legacy));
        assert_eq!(
            state.play_client_exe(&paths),
            zero_hour.path().join("GeneralsOnlineZH_60.exe")
        );
        assert_eq!(state.play_client_release(&paths), None);
        state.game = Game::Generals;
        assert_eq!(state.play_client(&paths), None);
        assert_eq!(
            state.play_client_exe(&paths),
            generals.path().join("genonline_generals.exe")
        );

        // Test without a new client: nothing to repair for either game.
        state.set_use_test_client(&paths, true).unwrap();
        assert_eq!(state.play_client(&paths), None);
        state.game = Game::ZeroHour;
        assert_eq!(state.play_client(&paths), None);

        // Test with new clients: each game repairs its own client folder.
        let zh_test = install("zerohour", "test");
        let generals_test = install("generals", "test");
        assert_eq!(
            state.play_client(&paths),
            Some(PlayClient::New(zh_test.clone()))
        );
        assert_eq!(
            state.play_client_exe(&paths),
            zh_test.join("genonline_zerohour.exe")
        );
        state.game = Game::Generals;
        assert_eq!(
            state.play_client(&paths),
            Some(PlayClient::New(generals_test))
        );
        // The release comes from the install record of the channel.
        let mut record = crate::versions::State::default();
        record.set(
            Channel::Test,
            crate::delivery::Marker {
                release: "2026.11.3".into(),
                sequence: 4,
            },
        );
        record
            .write(&crate::layout::install_state_file(&paths, Game::Generals))
            .unwrap();
        assert_eq!(
            state.play_client_release(&paths).as_deref(),
            Some("2026.11.3")
        );

        // Live on the new feed: the live client folder, and none before it is installed.
        state.set_use_test_client(&paths, false).unwrap();
        state.new_on_live = vec![Game::ZeroHour, Game::Generals];
        assert_eq!(state.play_client(&paths), None);
        let generals_live = install("generals", "live");
        assert_eq!(
            state.play_client(&paths),
            Some(PlayClient::New(generals_live))
        );
        state.game = Game::ZeroHour;
        assert_eq!(state.play_client(&paths), None);

        // Without delivery Zero Hour plays the legacy client until a new one is in its folder.
        state.delivery = false;
        state.new_on_live.clear();
        let zh_live = install("zerohour", "live");
        assert_eq!(
            state.play_client(&paths),
            Some(PlayClient::New(zh_live.clone()))
        );
        fs::remove_file(zh_live.join("genonline_zerohour.exe")).unwrap();
        assert_eq!(state.play_client(&paths), Some(PlayClient::Legacy));
        // The legacy test channel runs the legacy test client once it is in the retail folder.
        state.set_use_test_client(&paths, true).unwrap();
        fs::remove_file(zh_test.join("genonline_zerohour.exe")).unwrap();
        fs::write(
            zero_hour
                .path()
                .join("GeneralsOnlineZH_TestEnvironment.exe"),
            "inert",
        )
        .unwrap();
        assert_eq!(state.play_client(&paths), Some(PlayClient::Legacy));
        assert_eq!(
            state.play_client_exe(&paths),
            zero_hour
                .path()
                .join("GeneralsOnlineZH_TestEnvironment.exe")
        );
    }

    #[test]
    fn with_delivery_the_live_channel_is_the_legacy_client_and_the_test_channel_the_new_one() {
        let zero_hour = game();
        let generals = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let mut state = LauncherState::load(&paths, zero_hour.path().to_path_buf(), &[]);
        state.generals_dir = generals.path().to_path_buf();
        state.delivery = true;
        assert!(state.offers_channel());

        // Live: Zero Hour plays its legacy client and nothing is offered to install.
        assert!(state.client_installed(&paths));
        assert!(!state.can_install_client(&paths));
        // A new client left in the game folder from the test channel does not run on live.
        let client = paths.local_root().join("zerohour").join("test");
        fs::create_dir_all(&client).unwrap();
        fs::write(client.join("genonline_zerohour.exe"), "inert").unwrap();
        // The fixture has no legacy exe, so the legacy route is the one that reports it missing.
        assert!(matches!(
            state.plan_route(&paths, &[], false, true),
            Err(LaunchError::ExecutableMissing(_))
        ));
        // On live the legacy client's folder is the one whose Easy Anti-Cheat counts, whatever
        // new client the test channel left in a game folder.
        assert_eq!(state.anticheat_folder(&paths), zero_hour.path());
        assert!(!state.new_client_allowed());
        // Generals has no legacy client and no live pointer: nothing offers it on live, and the
        // test channel does.
        state.game = Game::Generals;
        assert!(!state.client_installed(&paths));
        assert!(!state.can_install_client(&paths));
        assert!(state.nothing_offered(&paths));
        assert!(!state.live_offered() && state.test_channel_offered());
        // A published live pointer makes it offered, and Zero Hour is always offered on live.
        state.new_on_live = vec![Game::Generals];
        assert!(state.live_offered() && !state.nothing_offered(&paths));
        state.new_on_live.clear();

        // Test: the new client runs, and a game without one offers the install.
        state.set_use_test_client(&paths, true).unwrap();
        assert!(!state.client_installed(&paths));
        assert!(state.can_install_client(&paths));
        assert!(!state.nothing_offered(&paths));
        state.game = Game::ZeroHour;
        assert!(state.live_offered());
        assert!(state.client_installed(&paths));
        assert!(!state.can_install_client(&paths));
        assert_eq!(
            state.plan_route(&paths, &[], false, true).unwrap().exe_name,
            "genonline_zerohour.exe"
        );
        // On test the new client's game folder is the one whose Easy Anti-Cheat counts.
        assert_eq!(state.anticheat_folder(&paths), client);
        // An installed new client on the test channel can be updated, on live it cannot.
        assert!(state.can_update_client(&paths));
        state.set_use_test_client(&paths, false).unwrap();
        assert!(!state.can_update_client(&paths));
        // Once a live pointer is published for the game, live follows the new feed like test.
        state.new_on_live = vec![Game::ZeroHour];
        // The live folder has no client yet: the home offers the install, not the update.
        assert!(state.follows_new_client() && !state.can_update_client(&paths));
        assert!(state.can_install_client(&paths));
        let live = paths.local_root().join("zerohour").join("live");
        fs::create_dir_all(&live).unwrap();
        fs::write(live.join("genonline_zerohour.exe"), "inert").unwrap();
        assert!(state.can_update_client(&paths) && !state.can_install_client(&paths));
        assert_eq!(
            state.plan_route(&paths, &[], false, true).unwrap().exe_name,
            "genonline_zerohour.exe"
        );
        state.game = Game::Generals;
        assert!(!state.follows_new_client(), "Generals has no live pointer");
        state.game = Game::ZeroHour;
        state.new_on_live.clear();
        state.set_use_test_client(&paths, true).unwrap();
        fs::remove_file(client.join("genonline_zerohour.exe")).unwrap();
        assert!(!state.can_update_client(&paths));
        assert!(!state.client_installed(&paths));
        assert!(state.can_install_client(&paths));
        // Without a retail folder the new client has no -setCwd, so no install is offered.
        state.game = Game::Generals;
        state.generals_dir = PathBuf::new();
        assert!(!state.can_install_client(&paths));
    }

    #[test]
    fn play_writes_the_environment_of_the_selected_client() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let client = paths.local_root().join("zerohour").join("live");
        fs::create_dir_all(&client).unwrap();
        fs::write(client.join("genonline_zerohour.exe"), "inert").unwrap();
        let state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
        state.write_client_settings(&paths);
        let text = fs::read_to_string(paths.client_json()).unwrap();
        assert!(text.contains("\"environment\": \"live\""), "{text}");
        assert_eq!(client_json(&paths)["send_crash_reports"], true);
        let mut state = state;
        state.launcher.set_send_crash_reports(false);
        state.write_client_settings(&paths);
        assert_eq!(client_json(&paths)["send_crash_reports"], false);

        // Without an installed client nothing is written.
        let other = tempfile::tempdir().unwrap();
        let none = AppPaths::with_data_dir(other.path());
        state.write_client_settings(&none);
        assert!(!none.client_json().exists());
    }

    #[test]
    fn generals_plays_its_own_client_and_never_the_zero_hour_pipeline() {
        let zero_hour = game();
        let generals = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let mut state = LauncherState::load(&paths, zero_hour.path().to_path_buf(), &[]);
        state.game = Game::Generals;
        state.generals_dir = generals.path().to_path_buf();
        assert_eq!(state.retail_dir(), generals.path());
        assert_eq!(state.game_dir, zero_hour.path());
        assert!(matches!(
            state.plan_route(&paths, &[], false, true),
            Err(LaunchError::ExecutableMissing(name)) if name == "genonline_generals.exe"
        ));

        let client = paths.local_root().join("generals").join("live");
        fs::create_dir_all(&client).unwrap();
        fs::write(client.join("genonline_generals.exe"), "inert").unwrap();
        let plan = state.plan_route(&paths, &[], false, true).unwrap();
        assert_eq!(plan.exe_name, "genonline_generals.exe");
        assert_eq!(plan.working_dir, generals.path());
    }

    #[test]
    fn a_game_without_its_client_cannot_be_played() {
        let zero_hour = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let mut state = LauncherState::load(&paths, zero_hour.path().to_path_buf(), &[]);
        // Zero Hour runs its legacy client from its retail folder.
        assert!(state.client_installed(&paths));
        state.game = Game::Generals;
        assert!(!state.client_installed(&paths));
        let client = paths.local_root().join("generals").join("live");
        fs::create_dir_all(&client).unwrap();
        fs::write(client.join("genonline_generals.exe"), "inert").unwrap();
        state.generals_dir = scratch.path().join("retail");
        assert!(state.client_installed(&paths));
    }

    #[test]
    fn the_baseline_version_may_carry_a_name_and_an_extension() {
        for value in [
            "2026.11.0",
            "genonline_zerohour@2026.11.0",
            "x@2026.11.0.gpk",
        ] {
            assert_eq!(baseline_version(value), "2026.11.0", "{value}");
        }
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
        let home = gather_home(
            &paths,
            &updater(),
            Game::ZeroHour,
            game.path(),
            &clients,
            false,
            true,
        );
        assert_eq!(home.release, None);
        assert_eq!(home.patch, PatchStatus::Missing);
        // The new client does not read the legacy patch file: its absence asks for no repair.
        assert!(!home.patch_enabled);
        assert!(!version::community_patch_repair_recommended(
            &home.patch,
            home.patch_enabled
        ));
        assert_eq!(home.anticheat_provider, "goanticheat");
        assert!(!home.anticheat_available);
        // No settings.json: Easy Anti-Cheat is off, so no launcher file is expected.
        assert_eq!(home.eac_launcher, None);
        // With Easy Anti-Cheat on, the launcher file the launch needs is reported as missing.
        let mut settings = GameSettingsFile::default();
        settings.plugins.anticheat = "easyanticheat".into();
        fs::create_dir_all(paths.settings_json().parent().unwrap()).unwrap();
        fs::write(paths.settings_json(), settings.to_pretty_json()).unwrap();
        let home = gather_home(
            &paths,
            &updater(),
            Game::ZeroHour,
            game.path(),
            &clients,
            false,
            true,
        );
        assert_eq!(
            home.eac_launcher,
            Some(process::EacLauncherFile {
                name: process::EAC_EXE.to_owned(),
                present: false
            })
        );
        fs::write(game.path().join(process::EAC_EXE), "inert test fixture").unwrap();
        let home = gather_home(
            &paths,
            &updater(),
            Game::ZeroHour,
            game.path(),
            &clients,
            false,
            true,
        );
        assert!(home.eac_launcher.is_some_and(|file| file.present));
    }

    /// Options' EOS P2P switch (S1, S3): shown for the renamed client, the client.json value,
    /// always on with Easy Anti-Cheat, and whether the plugin it needs is there.
    #[test]
    fn home_facts_report_eos_p2p() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let clients = ClientsConfig::default();
        let home = gather_home(
            &paths,
            &updater(),
            Game::ZeroHour,
            game.path(),
            &clients,
            false,
            true,
        );
        assert!(!home.new_client);
        assert!(home.eos_p2p, "no client.json: on");
        assert!(!home.eos_plugin_installed);

        fs::write(
            game.path().join(Game::ZeroHour.client_exe()),
            "inert test fixture",
        )
        .unwrap();
        crate::settings::client::save_eos_p2p(&paths.client_json(), false).unwrap();
        let plugin = game.path().join("plugins").join("genonline_eos");
        fs::create_dir_all(&plugin).unwrap();
        fs::write(plugin.join("genonline_eos.dll"), "inert test fixture").unwrap();
        fs::write(plugin.join("plugin.manifest"), "inert test fixture").unwrap();
        let mut settings = GameSettingsFile::default();
        settings.plugins.anticheat = "goanticheat".into();
        fs::create_dir_all(paths.settings_json().parent().unwrap()).unwrap();
        fs::write(paths.settings_json(), settings.to_pretty_json()).unwrap();
        let home = gather_home(
            &paths,
            &updater(),
            Game::ZeroHour,
            game.path(),
            &clients,
            false,
            true,
        );
        assert!(home.new_client);
        assert_eq!(home.anticheat_provider, "goanticheat");
        assert!(!home.eos_p2p);
        assert!(home.eos_plugin_installed);

        // Easy Anti-Cheat keeps it on whatever client.json says.
        settings.plugins.anticheat = "easyanticheat".into();
        fs::write(paths.settings_json(), settings.to_pretty_json()).unwrap();
        let home = gather_home(
            &paths,
            &updater(),
            Game::ZeroHour,
            game.path(),
            &clients,
            false,
            true,
        );
        assert_eq!(home.anticheat_provider, "easyanticheat");
        assert!(home.eos_p2p);
    }

    /// Report 2: an upgrade with no recorded choice leaves client.json without a provider, so Play
    /// starts the plain exe while the EOS plugin folder made the home show Easy Anti-Cheat.
    #[test]
    fn an_upgraded_install_with_no_recorded_choice_shows_what_play_starts() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let client = paths.local_root().join("zerohour").join("live");
        let plugin = client.join("plugins").join("genonline_eos");
        fs::create_dir_all(&plugin).unwrap();
        fs::write(client.join(Game::ZeroHour.client_exe()), "inert").unwrap();
        fs::write(plugin.join("genonline_eos.dll"), "inert").unwrap();
        fs::write(plugin.join("plugin.manifest"), "inert").unwrap();
        let home = || {
            gather_home(
                &paths,
                &updater(),
                Game::ZeroHour,
                game.path(),
                &ClientsConfig::default(),
                false,
                true,
            )
        };

        let shown = home();
        assert_eq!(shown.anticheat_provider, "goanticheat");
        assert_eq!(shown.eac_launcher, None);

        // settings.json names Easy Anti-Cheat but client.json, which Play reads, does not.
        let mut settings = GameSettingsFile::default();
        settings.plugins.anticheat = "easyanticheat".into();
        fs::create_dir_all(paths.settings_json().parent().unwrap()).unwrap();
        fs::write(paths.settings_json(), settings.to_pretty_json()).unwrap();
        assert_eq!(home().anticheat_provider, "goanticheat");

        crate::settings::client::save_client_anticheat(&paths.client_json(), "easyanticheat")
            .unwrap();
        let shown = home();
        assert_eq!(shown.anticheat_provider, "easyanticheat");
        assert!(shown.eac_launcher.is_some());
    }

    /// A game folder with a client in `live` whose baseline pack is in place, and a custom folder
    /// with two packs and a loose folder.
    fn profile_fixture() -> (tempfile::TempDir, AppPaths, LauncherState, PathBuf, PathBuf) {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let root = paths.local_root().join("zerohour");
        let client = root.join("live");
        fs::create_dir_all(client.join("data")).unwrap();
        fs::write(client.join("genonline_zerohour.exe"), "inert").unwrap();
        fs::write(
            client.join("data").join("genonline_zerohour@2026.11.0.gpk"),
            "baseline",
        )
        .unwrap();
        let custom = root.join("custom");
        fs::create_dir_all(custom.join("loose~maps")).unwrap();
        fs::write(custom.join("look.gpk"), "look").unwrap();
        fs::write(custom.join("units.gpk"), "units").unwrap();
        fs::write(custom.join("loose~maps").join("a.map"), "map").unwrap();
        let state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
        (scratch, paths, state, client, custom)
    }

    fn json_list(paths: &AppPaths, path: &[&str]) -> Vec<String> {
        let text = fs::read_to_string(paths.client_json()).unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
        for key in path {
            value = value[key].take();
        }
        value
            .as_array()
            .map(|list| {
                list.iter()
                    .map(|item| item.as_str().unwrap().to_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The names, sizes and contents of everything below `folder`.
    fn snapshot(folder: &Path) -> Vec<(String, Vec<u8>)> {
        let mut found = Vec::new();
        let mut stack = vec![folder.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    found.push((path.display().to_string(), fs::read(&path).unwrap()));
                }
            }
        }
        found.sort();
        found
    }

    #[test]
    fn play_with_the_unmodded_profile_lists_only_the_default_packs() {
        let (_scratch, paths, state, client, custom) = profile_fixture();
        let before = snapshot(&custom);
        let resolved = state.apply_profile(&paths, &client, "2026.11.0").unwrap();
        assert!(!resolved.profile.is_modded());
        assert_eq!(resolved.profile.id, profiles::UNMODDED_ID);
        assert_eq!(
            json_list(&paths, &["data", "include"]),
            [client
                .join("data")
                .join("genonline_zerohour@2026.11.0.gpk")
                .display()
                .to_string()]
        );
        assert!(json_list(&paths, &["data", "exclude"]).is_empty());
        assert_eq!(snapshot(&custom), before, "nothing in custom changed");
    }

    #[test]
    fn play_with_a_two_entry_profile_lists_its_entries_first_in_order() {
        let (_scratch, paths, mut state, client, custom) = profile_fixture();
        let mut all = state.profiles();
        all.upsert(profiles::Profile {
            id: "mine".into(),
            name: "Mine".into(),
            entries: vec!["units.gpk".into(), "look.gpk".into()],
            exclude: vec!["Data\\INI\\Object\\*.ini".into()],
        })
        .unwrap();
        profiles::write(&mut state.launcher, Game::ZeroHour, &all);
        state.launcher.save(&paths.launcher_json()).unwrap();
        state.set_active_profile(&paths, "mine").unwrap();
        let before = snapshot(&custom);
        let resolved = state.apply_profile(&paths, &client, "2026.11.0").unwrap();
        assert!(
            resolved.profile.is_modded(),
            "a session with entries is modded"
        );
        assert!(resolved.missing.is_empty());
        assert_eq!(
            json_list(&paths, &["data", "include"]),
            [
                custom.join("units.gpk").display().to_string(),
                custom.join("look.gpk").display().to_string(),
                client
                    .join("data")
                    .join("genonline_zerohour@2026.11.0.gpk")
                    .display()
                    .to_string(),
            ]
        );
        assert_eq!(
            json_list(&paths, &["data", "exclude"]),
            ["Data\\INI\\Object\\*.ini"]
        );
        assert_eq!(snapshot(&custom), before, "nothing in custom changed");
        // The choice is saved in the launcher settings and read again at the next start.
        let reread = LauncherState::load(&paths, state.game_dir.clone(), &[]);
        assert_eq!(reread.profiles().active, "mine");
        // Back to the unmodded game: the lists are the defaults again.
        state
            .set_active_profile(&paths, profiles::UNMODDED_ID)
            .unwrap();
        state.apply_profile(&paths, &client, "2026.11.0").unwrap();
        assert_eq!(json_list(&paths, &["data", "include"]).len(), 1);
        assert!(json_list(&paths, &["data", "exclude"]).is_empty());
        assert!(state.set_active_profile(&paths, "nope").is_err());
        assert_eq!(snapshot(&custom), before);
    }

    #[test]
    fn an_entry_that_is_gone_is_skipped_and_named() {
        let (_scratch, paths, mut state, client, custom) = profile_fixture();
        let mut all = state.profiles();
        all.upsert(profiles::Profile {
            id: "mine".into(),
            name: "Mine".into(),
            entries: vec!["look.gpk".into(), "removed.gpk".into(), "loose~maps".into()],
            exclude: Vec::new(),
        })
        .unwrap();
        all.set_active("mine").unwrap();
        profiles::write(&mut state.launcher, Game::ZeroHour, &all);
        let resolved = state.apply_profile(&paths, &client, "2026.11.0").unwrap();
        assert_eq!(resolved.missing, ["removed.gpk"]);
        let include = json_list(&paths, &["data", "include"]);
        assert_eq!(include.len(), 3, "the two that exist and the baseline");
        assert_eq!(include[0], custom.join("look.gpk").display().to_string());
        assert_eq!(include[1], custom.join("loose~maps").display().to_string());
        assert!(
            !custom.join("removed.gpk").exists(),
            "nothing is made for it"
        );
    }

    #[test]
    fn play_without_the_baseline_writes_nothing() {
        let (_scratch, paths, state, client, _custom) = profile_fixture();
        assert!(state.apply_profile(&paths, &client, "2026.12.0").is_none());
        assert!(!paths.client_json().exists());
    }

    /// A v2-only install of the test channel: the retail folder has no anti-cheat files, the v2
    /// client folder has the protected launcher, the EOS plugin and the Easy Anti-Cheat setup.
    /// Options offers Easy Anti-Cheat from that folder, and the setup lookup finds it there.
    #[test]
    fn the_anticheat_option_reads_the_game_folder_of_the_installed_client() {
        use crate::settings::json::ANTICHEAT_EASY;
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let clients = ClientsConfig::default();
        let client = paths.local_root().join("zerohour").join("test");
        let plugin = client.join("plugins").join("genonline_eos");
        fs::create_dir_all(&plugin).unwrap();
        fs::create_dir_all(client.join("EasyAntiCheat")).unwrap();
        for file in [
            client.join("genonline_zerohour.exe"),
            client.join("genonline_zerohour_protected.exe"),
            client
                .join("EasyAntiCheat")
                .join("EasyAntiCheat_EOS_Setup.exe"),
            plugin.join("genonline_eos.dll"),
            plugin.join("plugin.manifest"),
        ] {
            fs::write(file, "inert test fixture").unwrap();
        }
        crate::settings::client::save_client_anticheat(&paths.client_json(), ANTICHEAT_EASY)
            .unwrap();
        assert_eq!(
            anticheat_folder(&paths, Game::ZeroHour, game.path(), Channel::Test),
            client
        );
        // The live folder has no client: its anti-cheat files are the retail ones.
        assert_eq!(
            anticheat_folder(&paths, Game::ZeroHour, game.path(), Channel::Live),
            game.path()
        );
        let home = gather_home(
            &paths,
            &updater(),
            Game::ZeroHour,
            game.path(),
            &clients,
            true,
            true,
        );
        assert!(home.anticheat_installed.contains(&ANTICHEAT_EASY));
        assert!(home.eos_plugin_installed);
        assert!(home.new_client);
        assert_eq!(
            home.eac_launcher,
            Some(process::EacLauncherFile {
                name: "genonline_zerohour_protected.exe".into(),
                present: true
            })
        );
        let locations = crate::eac::EacLocations {
            program_files_x86: None,
            cached_installer: scratch.path().join("no-cached-setup.exe"),
        };
        assert_eq!(
            locations.find_setup(&anticheat_folder(
                &paths,
                Game::ZeroHour,
                game.path(),
                Channel::Test
            )),
            Some(
                client
                    .join("EasyAntiCheat")
                    .join("EasyAntiCheat_EOS_Setup.exe")
            )
        );
        // No v2 client installed yet: the retail folder, as the legacy Play uses.
        fs::remove_file(client.join("genonline_zerohour.exe")).unwrap();
        assert_eq!(
            anticheat_folder(&paths, Game::ZeroHour, game.path(), Channel::Test),
            game.path()
        );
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
            fs::write(
                &path,
                format!(r#"{{"ui":{{"schema":1,"language":"{name}"}}}}"#),
            )
            .unwrap();
            assert_eq!(load_ui_state(&path).unwrap().unwrap().language, language);
        }
        fs::write(&path, r#"{"ui":{"schema":1,"language":"Klingon"}}"#).unwrap();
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
        fs::write(&path, r#"{"ui":{"schema":1,"language":"Russian"}}"#).unwrap();
        let state = load_ui_state(&path).unwrap().unwrap();
        assert_eq!(
            (state.language, state.game),
            (Language::Russian, Game::ZeroHour)
        );
        // An unknown game fails closed like an unknown language.
        fs::write(
            &path,
            r#"{"ui":{"schema":1,"language":"English","game":"Kane"}}"#,
        )
        .unwrap();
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
        // Without Generals a saved Generals tab opens on Zero Hour.
        let expected = if GENERALS_ENABLED {
            Game::Generals
        } else {
            Game::ZeroHour
        };
        assert_eq!(
            initial_session_for(&paths, &updater(), Language::English).game,
            expected
        );
        let game = tempfile::tempdir().unwrap();
        fs::write(game.path().join("W3DZH.big"), "x").unwrap();
        fs::write(game.path().join("Generals.exe"), "x").unwrap();
        let choice = SetupChoice {
            language: Language::German,
            game_directory: Some(game.path().to_path_buf()),
            generals_directory: None,
            send_crash_reports: true,
            links: FolderLinks::default(),
        };
        finish_setup(&paths, &updater(), &choice).unwrap();
        let state = load_ui_state(&paths.ui_state()).unwrap().unwrap();
        assert_eq!(
            (state.language, state.game),
            (Language::German, Game::Generals)
        );
    }

    /// S3: a game folder reached through a junction is saved as its real folder, and each launch
    /// follows the junction again. A new target is used and saved, a target without the game is
    /// refused.
    #[cfg(windows)]
    #[test]
    fn a_linked_game_folder_follows_its_link_at_launch() {
        let real = |path: &Path| {
            let full = fs::canonicalize(path).unwrap();
            PathBuf::from(full.to_string_lossy().strip_prefix(r"\\?\").unwrap())
        };
        for game_of_rail in [Game::ZeroHour, Game::Generals] {
            let scratch = tempfile::tempdir().unwrap();
            let paths = AppPaths::with_data_dir(&scratch.path().join("data"));
            let (first, second) = (game(), game());
            for dir in [&first, &second] {
                fs::write(dir.path().join("generals.exe"), "x").unwrap();
                fs::write(dir.path().join(detect::GENERALS_VALIDATION_FILE), "x").unwrap();
            }
            let link = scratch.path().join("link");
            if crate::junction::create(&link, first.path()).is_err() {
                return;
            }
            let mut s = at_games();
            s.pick_folder(game_of_rail, &link.to_string_lossy())
                .unwrap();
            s.advance().unwrap();
            past_anticheat(&mut s);
            let choice = s.choice().unwrap();
            let (folder, saved_link) = match game_of_rail {
                Game::ZeroHour => (&choice.game_directory, &choice.links.zero_hour),
                Game::Generals => (&choice.generals_directory, &choice.links.generals),
            };
            assert_eq!(folder.as_deref(), Some(real(first.path()).as_path()));
            assert_eq!(saved_link.as_deref(), Some(link.as_path()));
            finish_setup(&paths, &updater(), &choice).unwrap();
            let current = real(first.path());
            assert_eq!(relink_folder(&paths, game_of_rail, &current), Ok(None));

            fs::remove_dir(&link).unwrap();
            crate::junction::create(&link, second.path()).unwrap();
            let moved = real(second.path());
            assert_eq!(
                relink_folder(&paths, game_of_rail, &current),
                Ok(Some(moved.clone()))
            );
            let stored = match game_of_rail {
                Game::ZeroHour => paths.install_store().get().map(PathBuf::from),
                Game::Generals => {
                    load_ui_state(&paths.ui_state())
                        .unwrap()
                        .unwrap()
                        .generals_folder
                }
            };
            assert_eq!(stored, Some(moved.clone()));
            assert_eq!(relink_folder(&paths, game_of_rail, &moved), Ok(None));

            fs::remove_file(second.path().join("W3DZH.big")).unwrap();
            fs::remove_file(second.path().join(detect::GENERALS_VALIDATION_FILE)).unwrap();
            assert!(relink_folder(&paths, game_of_rail, &moved).is_err());
        }
    }

    /// S4: Settings saves a retail folder where setup does, keeps the other game's folder and
    /// follows a link it was entered through at the next launch.
    #[cfg(windows)]
    #[test]
    fn a_retail_folder_changed_in_settings_is_saved_like_setup() {
        for game_of_rail in [Game::ZeroHour, Game::Generals] {
            let scratch = tempfile::tempdir().unwrap();
            let paths = AppPaths::with_data_dir(&scratch.path().join("data"));
            save_setup_ui_state(
                &paths.ui_state(),
                Language::German,
                Game::Generals,
                Some(Path::new(r"C:\Games\Generals")),
                &FolderLinks::default(),
            )
            .unwrap();
            let (first, second) = (game(), game());
            for dir in [&first, &second] {
                fs::write(dir.path().join("generals.exe"), "x").unwrap();
                fs::write(dir.path().join(detect::GENERALS_VALIDATION_FILE), "x").unwrap();
            }
            let link = scratch.path().join("link");
            if crate::junction::create(&link, first.path()).is_err() {
                return;
            }
            let raw = link.to_string_lossy().into_owned();
            let real = validate_setup_game(game_of_rail, &raw).unwrap();
            save_retail_folder(&paths, game_of_rail, &raw, &real).unwrap();

            let state = load_ui_state(&paths.ui_state()).unwrap().unwrap();
            assert_eq!(
                (state.language, state.game),
                (Language::German, Game::Generals)
            );
            assert_eq!(state.links.get(game_of_rail), Some(link.as_path()));
            match game_of_rail {
                Game::ZeroHour => {
                    assert_eq!(
                        paths.install_store().get().map(PathBuf::from),
                        Some(real.clone())
                    );
                    assert_eq!(
                        state.generals_folder.as_deref(),
                        Some(Path::new(r"C:\Games\Generals"))
                    );
                }
                Game::Generals => assert_eq!(state.generals_folder, Some(real.clone())),
            }
            assert_eq!(relink_folder(&paths, game_of_rail, &real), Ok(None));
            fs::remove_dir(&link).unwrap();
            crate::junction::create(&link, second.path()).unwrap();
            assert!(matches!(
                relink_folder(&paths, game_of_rail, &real),
                Ok(Some(_))
            ));
        }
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

    /// S13: a setup with only Generals switched on finishes: it saves Generals and the next start
    /// opens the launcher on the Generals tab.
    #[test]
    fn a_generals_only_setup_finishes_and_opens_on_generals() {
        let gn = generals();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let mut s = at_games();
        s.set_detected(
            Game::Generals,
            &[candidate(gn.path(), Origin::FirstDecade, Game::Generals)],
        );
        s.advance().unwrap();
        past_anticheat(&mut s);
        let choice = s.choice().unwrap();
        assert_eq!(choice.game_directory, None);
        assert_eq!(choice.generals_directory.as_deref(), Some(gn.path()));
        assert_eq!(choice.start_game(), Some(Game::Generals));
        finish_setup(&paths, &updater(), &choice).unwrap();
        let state = load_ui_state(&paths.ui_state()).unwrap().unwrap();
        assert_eq!(state.game, Game::Generals);
        assert_eq!(state.generals_folder.as_deref(), Some(gn.path()));
        // No Zero Hour folder was saved.
        assert_eq!(paths.install_store().get(), None);
        let reopened = initial_session_for(&paths, &updater(), Language::English);
        if GENERALS_ENABLED {
            assert_eq!(reopened.stage, Stage::Launcher);
            assert_eq!(reopened.game, Game::Generals);
            assert_eq!(reopened.folder(Game::Generals).as_deref(), Some(gn.path()));
        } else {
            // Without Generals the saved Generals-only setup is not restored: setup again, on
            // Zero Hour.
            assert_ne!(reopened.stage, Stage::Launcher);
            assert_eq!(reopened.game, Game::ZeroHour);
            assert_eq!(reopened.folder(Game::Generals), None);
        }
        assert!(reopened.game_directory.is_empty());
    }

    #[test]
    fn a_generals_folder_that_lost_its_files_returns_to_setup() {
        let gn = generals();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        save_setup_ui_state(
            &paths.ui_state(),
            Language::German,
            Game::Generals,
            Some(gn.path()),
            &FolderLinks::default(),
        )
        .unwrap();
        fs::remove_file(gn.path().join("INI.big")).unwrap();
        let reopened = initial_session_for(&paths, &updater(), Language::English);
        assert_eq!(reopened.stage, Stage::Welcome);
        assert_eq!(reopened.language, Language::German);
    }

    #[test]
    fn both_games_save_both_folders_and_keep_the_chosen_tab() {
        let (zh, gn) = (game(), generals());
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let mut s = at_games();
        s.set_detected(
            Game::ZeroHour,
            &[candidate(zh.path(), Origin::Steam, Game::ZeroHour)],
        );
        s.set_detected(
            Game::Generals,
            &[candidate(gn.path(), Origin::Steam, Game::Generals)],
        );
        s.advance().unwrap();
        past_anticheat(&mut s);
        let choice = s.choice().unwrap();
        assert_eq!(choice.start_game(), None);
        finish_setup(&paths, &updater(), &choice).unwrap();
        let state = load_ui_state(&paths.ui_state()).unwrap().unwrap();
        assert_eq!(state.game, Game::ZeroHour);
        assert_eq!(state.generals_folder.as_deref(), Some(gn.path()));
        let reopened = initial_session_for(&paths, &updater(), Language::English);
        assert_eq!(reopened.stage, Stage::Launcher);
        assert_eq!(reopened.game, Game::ZeroHour);
        assert_eq!(reopened.game_directory, zh.path().to_string_lossy());
    }

    #[test]
    fn launcher_ui_json_of_older_versions_still_reads_and_new_fields_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher-ui.json");
        // An older file: no Generals folder.
        fs::write(
            &path,
            r#"{"ui":{"schema":1,"language":"German","game":"Generals"}}"#,
        )
        .unwrap();
        let state = load_ui_state(&path).unwrap().unwrap();
        assert_eq!(state.generals_folder, None);
        assert_eq!(state.game, Game::Generals);
        // Without a Generals folder the file keeps the older shape (an older launcher reads it).
        save_ui_state(&path, Language::German, Game::ZeroHour).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("generals_folder"), "{text}");
        // The new field round-trips.
        let folder = dir.path().join("Command and Conquer Generals");
        save_setup_ui_state(
            &path,
            Language::Russian,
            Game::Generals,
            Some(&folder),
            &FolderLinks::default(),
        )
        .unwrap();
        let state = load_ui_state(&path).unwrap().unwrap();
        assert_eq!(
            (state.language, state.game, state.generals_folder.as_deref()),
            (Language::Russian, Game::Generals, Some(folder.as_path()))
        );
        // Saving the language or the rail's game (launcher home) keeps the Generals folder.
        save_ui_state(&path, Language::English, Game::ZeroHour).unwrap();
        let state = load_ui_state(&path).unwrap().unwrap();
        assert_eq!(state.generals_folder.as_deref(), Some(folder.as_path()));
        assert_eq!(state.game, Game::ZeroHour);
        // A field from a future version still fails closed, as before (deny_unknown_fields); the
        // launcher then ignores the file (see `unsupported_ui_state_fails_closed`).
        fs::write(
            &path,
            r#"{"ui":{"schema":1,"language":"English","generals_folder":"C:\\G","future":true}}"#,
        )
        .unwrap();
        assert!(load_ui_state(&path).is_err());
    }

    // --- The upgrade from an old launcher (T6: S3, S10) ---------------------------------------

    /// A registry holding only the given uninstall keys.
    struct Keys(Vec<(crate::registry::Hive, String)>);

    impl legacy::Registry for Keys {
        fn exists(&self, hive: crate::registry::Hive, _: crate::registry::View, key: &str) -> bool {
            self.0
                .iter()
                .any(|(h, k)| *h == hive && k.eq_ignore_ascii_case(key))
        }
        fn read_string(
            &self,
            _: crate::registry::Hive,
            _: crate::registry::View,
            _: &str,
            _: &str,
        ) -> Option<String> {
            None
        }
        fn delete_tree(
            &self,
            _: crate::registry::Hive,
            _: crate::registry::View,
            _: &str,
        ) -> io::Result<()> {
            Ok(())
        }
    }

    const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";

    fn no_keys() -> Keys {
        Keys(Vec::new())
    }

    fn inno_keys() -> Keys {
        Keys(vec![(
            crate::registry::Hive::LocalMachine,
            format!(r"{UNINSTALL}\{}", legacy::INNO_KEY),
        )])
    }

    /// Empty shell folders below a temporary root.
    fn legacy_folders() -> (tempfile::TempDir, legacy::Folders) {
        let dir = tempfile::tempdir().unwrap();
        let folders = legacy::Folders::sandbox(dir.path());
        (dir, folders)
    }

    /// A first-run Welcome with the folder the old launcher saved (if any) filled in.
    fn welcome_with(folder: Option<&Path>) -> Session {
        Session {
            game_directory: folder
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default(),
            ..Session::default()
        }
    }

    #[test]
    fn each_old_install_turns_setup_into_the_upgrade() {
        let zh = game();
        // The Velopack launcher's folder; the old launcher's saved folder carries over.
        let (_root, folders) = legacy_folders();
        put(
            &folders
                .local_app_data
                .as_ref()
                .unwrap()
                .join(legacy::VELOPACK_ID)
                .join("Update.exe"),
            "velopack",
        );
        let mut s = welcome_with(Some(zh.path()));
        s.check_old_install(&folders, &no_keys(), &[]);
        assert!(s.upgrade);
        assert!(!s.retire_machine);
        assert_eq!(s.game_directory, zh.path().to_string_lossy());

        // The Inno entry: the upgrade also removes its all-users pieces (one prompt).
        let (_root, folders) = legacy_folders();
        let mut s = welcome_with(Some(zh.path()));
        s.check_old_install(&folders, &inno_keys(), &[]);
        assert!(s.upgrade);
        assert!(s.retire_machine);

        // GeneralsOnlineZH.exe in a detected game folder: that folder carries over, even when
        // another one is detected first.
        let (_root, folders) = legacy_folders();
        let (plain, old) = (game(), game());
        put(&old.path().join("GeneralsOnlineZH.exe"), "old launcher");
        let mut s = welcome_with(None);
        s.check_old_install(
            &folders,
            &no_keys(),
            &[
                candidate(plain.path(), Origin::Steam, Game::ZeroHour),
                candidate(old.path(), Origin::EaRegistry, Game::ZeroHour),
            ],
        );
        assert!(s.upgrade);
        assert!(!s.retire_machine);
        assert_eq!(s.game_directory, old.path().to_string_lossy());
        assert_eq!(s.zero_hour.folder(), Some(old.path()));
    }

    #[test]
    fn nothing_old_found_is_a_fresh_install() {
        let zh = game();
        let (_root, folders) = legacy_folders();
        let mut s = welcome_with(Some(zh.path()));
        s.check_old_install(
            &folders,
            &no_keys(),
            &[candidate(zh.path(), Origin::Steam, Game::ZeroHour)],
        );
        assert!(!s.upgrade);
        assert!(!s.retire_machine);
        assert!(s.offers_shortcuts());
    }

    #[test]
    fn an_old_install_without_a_zero_hour_folder_stays_a_fresh_install() {
        let gn = generals();
        let (_root, folders) = legacy_folders();
        let mut s = welcome_with(None);
        // Only a Generals folder: nothing an upgrade could carry over.
        s.check_old_install(
            &folders,
            &inno_keys(),
            &[candidate(gn.path(), Origin::Steam, Game::Generals)],
        );
        assert!(!s.upgrade);
        assert_eq!(s.game_directory, "");
    }

    /// An upgrade from the Inno install, with the old launcher's folder.
    fn upgrade(zh: &Path, machine: bool) -> Session {
        Session {
            game_directory: zh.to_string_lossy().into_owned(),
            upgrade: true,
            retire_machine: machine,
            anticheat: Some(AntiCheat::GeneralsOnline),
            ..Session::default()
        }
    }

    #[test]
    fn the_upgrade_runs_welcome_then_upgrade_and_only_replaces_the_launcher() {
        let zh = game();
        let mut s = upgrade(zh.path(), true);
        s.advance().unwrap();
        s.agreement_accepted = true;
        s.advance().unwrap();
        // No Games and no Anti-cheat step.
        assert_eq!(s.stage, Stage::Ready);
        assert_eq!(
            s.ready_steps(),
            [
                step(ReadyItem::OldLauncher, true, false),
                step(ReadyItem::Launcher, false, false),
            ]
        );
        assert!(s.needs_admin());
        assert!(!s.offers_shortcuts());
        // The old launcher's folder carries over; no Generals, no runtime, no Easy Anti-Cheat.
        let choice = s.choice().unwrap();
        assert_eq!(choice.game_directory.as_deref(), Some(zh.path()));
        assert_eq!(choice.generals_directory, None);
        s.back();
        assert_eq!(s.stage, Stage::Agreement);

        // Without the Inno install's machine pieces, nothing needs administrator rights.
        let mut s = upgrade(zh.path(), false);
        s.advance().unwrap();
        s.agreement_accepted = true;
        s.advance().unwrap();
        assert_eq!(s.ready_steps(), [step(ReadyItem::Launcher, false, false)]);
        assert!(!s.needs_admin());
    }

    /// The previous behaviour of a fresh install: Welcome › Games › Anti-cheat › Install, with the
    /// runtime, Easy Anti-Cheat, the launcher and the games, and the shortcut switches.
    #[test]
    fn a_fresh_install_keeps_its_four_steps_and_lines() {
        let zh = game();
        let mut s = welcome_with(None);
        s.advance().unwrap();
        assert_eq!(s.stage, Stage::Agreement);
        s.agreement_accepted = true;
        s.advance().unwrap();
        assert_eq!(s.stage, Stage::Game);
        s.set_detected(
            Game::ZeroHour,
            &[candidate(zh.path(), Origin::Steam, Game::ZeroHour)],
        );
        s.advance().unwrap();
        assert_eq!(s.stage, Stage::AntiCheat);
        past_anticheat(&mut s);
        assert_eq!(
            s.ready_steps(),
            [
                step(ReadyItem::Runtime, true, false),
                step(ReadyItem::EasyAntiCheat, true, false),
                step(ReadyItem::Launcher, false, false),
                step(ReadyItem::Game(Game::ZeroHour), false, false),
            ]
        );
        assert!(s.offers_shortcuts());
        s.back();
        assert_eq!(s.stage, Stage::AntiCheat);
    }

    #[test]
    fn startup_retirement_waits_for_install_on_a_first_run() {
        let (_dir, paths) = sandbox();
        put(&paths.old_launcher_json(), r#"{"channel":"test"}"#);
        let retired = std::cell::Cell::new(false);
        assert!(!startup_retirement(&paths, || retired.set(true)));
        assert!(!retired.get());
        assert!(paths.old_launcher_json().exists());
        assert!(!paths.launcher_json().exists());
    }

    /// The previous behaviour once setup was completed: every start retires and moves.
    #[test]
    fn startup_retirement_still_runs_after_setup() {
        let (_dir, paths) = sandbox();
        save_ui_state(&paths.ui_state(), Language::English, Game::ZeroHour).unwrap();
        put(&paths.old_launcher_json(), r#"{"channel":"test"}"#);
        let retired = std::cell::Cell::new(false);
        assert!(startup_retirement(&paths, || retired.set(true)));
        assert!(retired.get());
        assert!(!paths.old_launcher_json().exists());
        // The merged file already holds the UI state, so the old one is only dropped.
        assert!(
            fs::read_to_string(paths.launcher_json())
                .unwrap()
                .contains("\"ui\"")
        );
    }
}
