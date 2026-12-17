use crate::launcher::app_state::{
    self, AntiCheat, Game, ReadyItem, ReadyStep, Session, SetupChoice, Validation,
};
use crate::updater::helper::Job;
use std::path::PathBuf;

/// The state of one line of the Installing screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineState {
    Waiting,
    Working,
    /// Installed now, or already installed before setup.
    Done,
    Failed,
    /// Continues in the launcher (the game downloads).
    Later,
    /// Nothing setup can do: the INI fix of a folder setup cannot make writable.
    Skipped,
}

/// What the Install click does, taken from the session when it is clicked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// The Ready list in install order, with one line each on the Installing screen.
    pub steps: Vec<ReadyStep>,
    /// The administrator jobs in their fixed order, which is empty when no prompt is needed.
    pub jobs: Vec<Job>,
    pub desktop_shortcut: bool,
    pub start_menu_shortcut: bool,
    pub choice: SetupChoice,
    /// The anti-cheat after setup, which on an upgrade is what the old launcher recorded, or `None` when it recorded none.
    pub anticheat: Option<AntiCheat>,
    /// EOS P2P from the anti-cheat step, which is `None` on an upgrade so the transport stays as it is.
    pub eos_p2p: Option<bool>,
    /// An upgrade from an old launcher, which replaces only the launcher and leaves the games alone.
    pub upgrade: bool,
    /// The game folders for the retail INI fix, Generals first, which is empty on an upgrade and for folders setup cannot make writable.
    pub ini_fix: Vec<(Game, PathBuf)>,
    /// The games whose folders the helper opens for `Users`, Generals first, and empty on an upgrade.
    pub access: Vec<Game>,
}

impl Plan {
    /// Fails like `Session::choice`, since the folders are checked again.
    pub fn from_session(session: &Session) -> Result<Self, Validation> {
        let choice = session.choice()?;
        let steps = session.ready_steps();
        let access: Vec<Game> = if session.upgrade {
            Vec::new()
        } else {
            app_state::SETUP_GAMES
                .into_iter()
                .filter(|game| session.fixes.write_access.contains(game))
                .collect()
        };
        let jobs = steps
            .iter()
            .filter(|step| step.admin && !step.done)
            .flat_map(|step| jobs_of(step.item, &access))
            .collect();
        let shortcuts = session.offers_shortcuts();
        Ok(Self {
            steps,
            jobs,
            desktop_shortcut: shortcuts && session.ready.desktop_shortcut,
            start_menu_shortcut: shortcuts && session.ready.start_menu_shortcut,
            choice: choice.clone(),
            anticheat: if session.upgrade {
                session.anticheat
            } else {
                Some(session.anticheat())
            },
            eos_p2p: (!session.upgrade).then(|| session.eos_p2p()),
            upgrade: session.upgrade,
            ini_fix: if session.upgrade {
                Vec::new()
            } else {
                session
                    .fixes
                    .ini
                    .iter()
                    .filter(|fix| !fix.blocked)
                    .filter_map(|fix| {
                        let folder = match fix.game {
                            Game::ZeroHour => choice.game_directory.clone(),
                            Game::Generals => choice.generals_directory.clone(),
                        };
                        folder.map(|folder| (fix.game, folder))
                    })
                    .collect()
            },
            access,
        })
    }

    /// Windows asks for administrator permission (once).
    pub fn needs_admin(&self) -> bool {
        !self.jobs.is_empty()
    }

    pub fn initial_states(&self) -> Vec<LineState> {
        self.steps
            .iter()
            .map(|step| {
                if step.done {
                    LineState::Done
                } else {
                    LineState::Waiting
                }
            })
            .collect()
    }
}

/// Returns the administrator jobs of a Ready line, with one folder access job per game in `access` for "Fix common problems".
pub(super) fn jobs_of(item: ReadyItem, access: &[Game]) -> Vec<Job> {
    match item {
        ReadyItem::Runtime => vec![Job::InstallRuntime],
        ReadyItem::EasyAntiCheat => vec![Job::InstallEac],
        ReadyItem::OldLauncher => vec![Job::RetireOldLauncherMachine],
        ReadyItem::Firewall => vec![Job::AllowFirewall],
        ReadyItem::CommonFixes => access
            .iter()
            .map(|&game| Job::folder_access(game))
            .collect(),
        ReadyItem::Launcher | ReadyItem::Game(_) => Vec::new(),
    }
}
