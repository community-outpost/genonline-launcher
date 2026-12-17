use super::ui_state::FolderLinks;
use crate::{
    anticheat,
    game::detect::{self, Game, Origin},
    text::i18n::Language,
};
use std::path::{Path, PathBuf};

/// Whether the launcher offers Generals: setup detects, restores and shows it, and the home plays
/// it (`App.generals-offered` follows it).
pub const GENERALS_ENABLED: bool = true;

pub const SETUP_GAMES: [Game; 2] = [Game::Generals, Game::ZeroHour];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderSource {
    Detected(Origin),
    /// Picked in the folder dialog.
    Picked,
}

/// A folder picked by hand wins over the detected one, and a game without a folder is not set up.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GameSetup {
    pub found: Option<detect::Candidate>,
    pub picked: Option<PathBuf>,
    pub skipped: bool,
}

impl GameSetup {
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

    pub fn can_use_found(&self) -> bool {
        self.picked.is_some() && self.found.is_some()
    }
}

/// The anti-cheat chosen in setup, in [`anticheat::PROVIDERS`] order, which is the card order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AntiCheat {
    /// Easy Anti-Cheat, the recommended provider, which requires accepting its terms.
    #[default]
    Easy,
    /// Generals Online Anti-Cheat, built into the client.
    GeneralsOnline,
}

impl AntiCheat {
    pub fn index(self) -> i32 {
        match self {
            AntiCheat::Easy => 0,
            AntiCheat::GeneralsOnline => 1,
        }
    }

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

    pub fn from_provider(provider: &str) -> Option<Self> {
        [AntiCheat::Easy, AntiCheat::GeneralsOnline]
            .into_iter()
            .find(|choice| choice.provider().eq_ignore_ascii_case(provider.trim()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupChoice {
    pub language: Language,
    /// The Zero Hour folder, which is `None` when only Generals is set up.
    pub game_directory: Option<PathBuf>,
    pub generals_directory: Option<PathBuf>,
    /// "Send crash reports" (`send_crash_reports` of launcher.json).
    pub send_crash_reports: bool,
    /// The folders as entered when a junction or link leads to them.
    pub links: FolderLinks,
}

impl SetupChoice {
    /// Returns Generals when only Generals is set up, else `None` to keep the game chosen earlier.
    pub fn start_game(&self) -> Option<Game> {
        (self.game_directory.is_none() && self.generals_directory.is_some())
            .then_some(Game::Generals)
    }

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

/// The Ready step switches, all on by default, with the shortcuts for a fresh install only.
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadyItem {
    Runtime,
    EasyAntiCheat,
    Launcher,
    /// An upgrade removes the old Inno install's all-users pieces through the `retire_old_launcher_machine` job, which needs administrator rights.
    OldLauncher,
    /// The common fixes, as [`Session::fixes`] found them: folder write access (administrator) and the retail INI fix (unelevated).
    CommonFixes,
    Game(Game),
    /// The Windows Firewall rules of the client (`platform::firewall`), listed only while missing.
    Firewall,
}

/// A step that is `done` has nothing to install.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadyStep {
    pub item: ReadyItem,
    pub admin: bool,
    pub done: bool,
}

#[cfg(test)]
mod tests {
    use crate::anticheat;
    use crate::launcher::app_state::AntiCheat;

    #[test]
    fn anticheat_cards_follow_the_provider_order() {
        for (index, provider) in anticheat::PROVIDERS.iter().enumerate() {
            let choice = AntiCheat::from_index(index as i32);
            assert_eq!(choice.index(), index as i32);
            assert_eq!(choice.provider(), *provider);
        }
    }
}
