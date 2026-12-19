use super::{
    choices::{AntiCheat, GameSetup, ReadyChoices, ReadyItem, ReadyStep, SETUP_GAMES, SetupChoice},
    fixes::CommonFixes,
    ui_state::FolderLinks,
    validation::{Validation, validate_game, validate_setup_game},
};
use crate::{
    game::detect::{self, Game},
    game::{legacy, steam_download},
    platform::{log, shortcut},
    text::i18n::Language,
};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stage {
    #[default]
    Welcome,
    /// The License Agreement in full, accepted with a checkbox before anything else is chosen.
    Agreement,
    Game,
    /// The anti-cheat step: Easy Anti-Cheat (its terms accepted) or Generals Online Anti-Cheat.
    AntiCheat,
    Ready,
    Launcher,
    /// After the Install click: the progress and a state per line (`install::run`).
    Installing,
    Finished,
    /// The administrator prompt was declined with nothing changed, or an item failed, so Try again or Exit is offered.
    Declined,
}

#[derive(Debug)]
pub struct Session {
    pub stage: Stage,
    pub language: Language,
    pub game: Game,
    /// The Zero Hour folder the launcher plays, kept in step with `zero_hour` and empty after a Generals-only setup.
    pub game_directory: String,
    /// What the Games step found and chose for each game, which `finish_setup` persists.
    pub generals: GameSetup,
    pub zero_hour: GameSetup,
    /// The provider picked, `None` until picked or read from settings.json, and kept for this session only.
    pub anticheat: Option<AntiCheat>,
    /// The License Agreement checkbox of the Agreement step, which Install records.
    pub agreement_accepted: bool,
    /// The EOS P2P switch, on by default, which Easy Anti-Cheat overrides through [`Session::eos_p2p`].
    pub eos_p2p: bool,
    /// The `send_crash_reports` switch is saved by `finish_setup` and the shortcuts are created by the install.
    pub ready: ReadyChoices,
    /// An upgrade replaces only the launcher, so the shortcuts are kept and the game folder and anti-cheat choice carry over.
    pub upgrade: bool,
    /// This machine has a place for the launcher's shortcuts
    /// ([`crate::platform::shortcut::ShortcutWriter::has_places`]), so a fresh install offers them.
    pub shortcut_places: bool,
    /// Easy Anti-Cheat runs through a system service here
    /// ([`crate::platform::anticheat_runtime::AntiCheatRuntime::needs_service`]), so picking it adds the service install.
    pub eac_service: bool,
    /// The upgrade also removes the old Inno install's all-users pieces, which needs
    /// administrator rights (one prompt).
    pub retire_machine: bool,
    /// The Visual C++ runtime is installed, read when the Ready step opens and counted as missing until then.
    /// `None`: the client needs no runtime on this system, so the list has no runtime line.
    pub runtime_installed: Option<bool>,
    /// The fixes found off the UI thread after the Games step ([`find_common_fixes`]), empty until then and on an upgrade.
    pub fixes: CommonFixes,
    /// The client's Windows Firewall rules exist, read when the Ready step opens. Counted as there
    /// until then, so only a check that found them missing lists the line.
    pub firewall_ready: bool,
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
            shortcut_places: true,
            eac_service: true,
            retire_machine: false,
            runtime_installed: Some(false),
            fixes: CommonFixes::default(),
            firewall_ready: true,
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

    pub fn offers_shortcuts(&self) -> bool {
        !self.upgrade && self.shortcut_places
    }

    /// The changed retail archives the Ready step reports, none of them on an upgrade, which does nothing with the games.
    pub fn changed_archives(&self) -> &[PathBuf] {
        if self.upgrade {
            &[]
        } else {
            &self.fixes.changed_archives
        }
    }

    /// An old Generals Online install found on Welcome turns setup into an upgrade, carrying over the Zero Hour folder the old launcher saved, else a detected folder with the old launcher in it, else the first detected one.
    pub fn check_old_install(
        &mut self,
        folders: &shortcut::Folders,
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

    /// Lists what setup will do in install order, with an upgrade only replacing the launcher.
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
        let mut steps = Vec::new();
        if !self.fixes.is_empty() {
            steps.push(ReadyStep {
                item: ReadyItem::CommonFixes,
                admin: self.fixes.needs_admin(),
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
        // The firewall rules, the runtime and Easy Anti-Cheat come last, so a failure of any never blocks the steps above. Nothing in setup needs the runtime.
        if !self.firewall_ready {
            steps.push(ReadyStep {
                item: ReadyItem::Firewall,
                admin: true,
                done: false,
            });
        }
        if let Some(runtime) = self.runtime_installed {
            steps.push(ReadyStep {
                item: ReadyItem::Runtime,
                admin: !runtime,
                done: runtime,
            });
        }
        if self.anticheat() == AntiCheat::Easy && self.eac_service {
            steps.push(ReadyStep {
                item: ReadyItem::EasyAntiCheat,
                admin: true,
                done: false,
            });
        }
        steps
    }

    /// Some line of the list still needs administrator rights (Windows asks once).
    pub fn needs_admin(&self) -> bool {
        self.ready_steps()
            .iter()
            .any(|step| step.admin && !step.done)
    }

    pub fn anticheat(&self) -> AntiCheat {
        self.anticheat.unwrap_or_default()
    }

    /// A provider configured by an earlier install preselects its card unless the player picked one, and unknown providers are ignored.
    pub fn preselect_anticheat(&mut self, configured: Option<&str>) {
        if self.anticheat.is_none() {
            self.anticheat = configured.and_then(AntiCheat::from_provider);
        }
    }

    pub fn eos_p2p(&self) -> bool {
        self.anticheat() == AntiCheat::Easy || self.eos_p2p
    }

    /// The card index of the anti-cheat step: -1 while nothing is picked (the player chooses).
    pub fn anticheat_index(&self) -> i32 {
        self.anticheat.map_or(-1, |choice| choice.index())
    }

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

    /// Fills an empty Zero Hour folder from the saved install path while it still holds the game, so the legacy client keeps the folder it updates.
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

    pub fn is_on(&self, game: Game) -> bool {
        self.folder(game).is_some() && !self.setup(game).skipped
    }

    /// A Zero Hour folder filled in by an older launcher counts as picked when detection did not find it.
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

    /// Picks a folder by hand for `game`, validated for that game, and switches the game on.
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

    pub fn use_found_folder(&mut self, game: Game) {
        self.setup_mut(game).picked = None;
        self.sync_zero_hour();
    }

    /// Takes the games of a finished Steam download, as detection finds a Steam install: Zero
    /// Hour in `folder` and Generals in its `ZH_Generals`, both switched on.
    pub fn use_steam_download(&mut self, folder: &Path) -> Result<(), Validation> {
        let zero_hour = validate_setup_game(Game::ZeroHour, &folder.to_string_lossy())?;
        self.take_steam_folder(Game::ZeroHour, zero_hour);
        let generals = steam_download::generals_folder(folder);
        if let Ok(generals) = validate_setup_game(Game::Generals, &generals.to_string_lossy()) {
            self.take_steam_folder(Game::Generals, generals);
        }
        self.sync_zero_hour();
        Ok(())
    }

    fn take_steam_folder(&mut self, game: Game, path: PathBuf) {
        let setup = self.setup_mut(game);
        setup.found = Some(detect::Candidate {
            path,
            origin: detect::Origin::Steam,
            game,
        });
        setup.picked = None;
        setup.skipped = false;
    }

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

    /// Validates the folders again, so files removed since the earlier check are caught, and a Generals-only setup finishes too.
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

    /// Opens the launcher on `game` with the saved Zero Hour folder, which is none when Zero Hour was not set up.
    pub fn open_launcher(&mut self, game: Game, zero_hour: Option<&Path>) {
        self.game = game;
        self.game_directory = zero_hour
            .map(|folder| folder.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.complete();
    }
}

#[cfg(test)]
mod tests;
