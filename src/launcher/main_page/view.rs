use super::{LauncherAction, LauncherStage, LauncherUpdate, MainPage, RuntimeStage, RuntimeState};

/// Network availability as the home page shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Network {
    /// "CHECKING NETWORK": before the first stats result, and again after the game exits.
    Checking,
    Online,
    /// "SERVER UNAVAILABLE / RETRYING AUTOMATICALLY": the last stats request failed.
    Unavailable,
}

/// What the home page body shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Checking,
    Online,
    Unavailable,
    GameRunning,
}

/// What a pending "Update and play" does now (see [`MainPage::auto_launch`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoLaunch {
    /// The first checks of the relaunched launcher are still running.
    Wait,
    /// Start the game through the Play button's path.
    Launch,
    /// The page offers something else (a failure, a runtime install) or the game already
    /// runs: forget the intent.
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primary {
    Play,
    PlayOffline,
    /// "Install game runtime": the Visual C++ runtime is missing or outdated.
    InstallRuntime,
    /// Disabled while something runs (game, download, install).
    Busy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Secondary {
    None,
    Cancel,
    PlayAnyway,
}

impl MainPage {
    pub fn view(&self) -> View {
        if self.game_running {
            return View::GameRunning;
        }
        match self.network {
            Network::Checking => View::Checking,
            Network::Online => View::Online,
            Network::Unavailable => View::Unavailable,
        }
    }

    /// Not online: Play then launches offline (no Easy Anti-Cheat).
    pub fn offline(&self) -> bool {
        self.network != Network::Online
    }

    pub fn busy(&self) -> bool {
        self.runtime.installing() || matches!(self.launcher, LauncherUpdate::Updating { .. })
    }

    /// The launcher is not known to be the latest release, so nothing that touches the game may start.
    pub fn launcher_blocks(&self) -> bool {
        !matches!(
            self.launcher,
            LauncherUpdate::Idle | LauncherUpdate::UpToDate | LauncherUpdate::Unavailable
        )
    }

    /// The launcher's own update failed, and the game update check still runs.
    pub(super) fn launcher_failed(&self) -> bool {
        matches!(self.launcher, LauncherUpdate::Failed { .. })
    }

    /// The seconds left before the launcher closes for its replacing copy.
    pub fn restart_countdown(&self) -> Option<u8> {
        match self.launcher {
            LauncherUpdate::Updating {
                stage: LauncherStage::Restarting { seconds },
                ..
            } => Some(seconds),
            _ => None,
        }
    }

    /// The button of the launcher update banner and whether a click does something now.
    pub fn launcher_action(&self) -> Option<(LauncherAction, bool)> {
        let free = !self.game_running && !self.busy();
        match self.launcher {
            LauncherUpdate::Required(_) => Some((LauncherAction::Update, free)),
            LauncherUpdate::Failed { .. } => Some((
                LauncherAction::Retry,
                free && !self.launcher_check_in_flight,
            )),
            LauncherUpdate::Updating {
                stage: LauncherStage::Restarting { seconds },
                ..
            } => Some((LauncherAction::RestartNow, seconds > 0)),
            _ => None,
        }
    }

    /// The Visual C++ runtime is missing or outdated.
    pub fn runtime_needed(&self) -> bool {
        self.runtime.needed()
    }

    /// Launching waits for the game, the network check (so a launch never races the first result), the launcher check and the runtime, and while the launcher is not current only the offline start remains.
    pub fn can_play(&self) -> bool {
        !self.game_running
            && self.network != Network::Checking
            && !self.busy()
            && self.launcher != LauncherUpdate::Checking
            && (!self.launcher_blocks()
                || self.network == Network::Unavailable
                || self.launcher_failed())
    }

    /// The primary button and whether it is enabled.
    pub fn primary(&self) -> (Primary, bool) {
        if self.game_running {
            return (Primary::Busy, false);
        }
        // The launcher update has its own banner: Play stays the game's button and only says
        // whether the game may start.
        if self.launcher_blocks() {
            return if self.network == Network::Unavailable {
                (Primary::PlayOffline, self.can_play())
            } else {
                (Primary::Play, self.can_play())
            };
        }
        match &self.runtime {
            _ if self.runtime.installing() => (Primary::Busy, false),
            // The game does not start without the runtime: it is offered before Play. The
            // secondary link is the way around it.
            _ if self.runtime.needed() => (Primary::InstallRuntime, true),
            _ if self.network == Network::Unavailable => (Primary::PlayOffline, true),
            _ => (Primary::Play, self.can_play()),
        }
    }

    pub fn secondary(&self) -> (Secondary, bool) {
        if self.game_running || self.launcher_blocks() {
            return (Secondary::None, false);
        }
        match self.runtime {
            RuntimeState::Installing {
                stage: RuntimeStage::Downloading { .. } | RuntimeStage::Verifying,
                ..
            } => (Secondary::Cancel, true),
            RuntimeState::Needed { .. } => (Secondary::PlayAnyway, self.can_play()),
            _ => (Secondary::None, false),
        }
    }

    /// The Options button is off while the game runs or the runtime is being installed.
    pub fn options_enabled(&self) -> bool {
        !self.game_running && !self.busy()
    }

    /// The relaunched launcher after a successful "Update and play" waits for the checks, then starts the game when Play would be enabled, and any other problem drops the intent so the game never starts over it.
    pub fn auto_launch(&self) -> AutoLaunch {
        if self.game_running {
            return AutoLaunch::Cancel;
        }
        let checking = self.launcher_check_in_flight
            || self.launcher == LauncherUpdate::Checking
            || self.network == Network::Checking;
        if checking {
            return AutoLaunch::Wait;
        }
        // Play stays enabled over a failed launcher update, which is still a problem to show.
        if self.launcher_blocks() {
            return AutoLaunch::Cancel;
        }
        match self.primary() {
            (Primary::Play | Primary::PlayOffline, true) => AutoLaunch::Launch,
            _ => AutoLaunch::Cancel,
        }
    }
}
