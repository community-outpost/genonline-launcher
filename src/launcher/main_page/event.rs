use crate::{
    game::launch::RetailGame,
    online::api::BasicStats,
    platform::vcruntime::{RuntimeAction, RuntimeStatus},
    updater::{
        Progress,
        selfupdate::{FailureKind, Version},
    },
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The home page was entered, and `game_running` is the first process check.
    Entered {
        game_running: bool,
    },
    /// The 10 s refresh timer fired.
    RefreshTick,
    StatsSucceeded {
        stats: BasicStats,
        protocol_label: String,
        latency_ms: u32,
    },
    StatsFailed,
    /// A 1 s process poll result for the Generals Online clients.
    GameRunning(bool),
    /// A 1 s process poll result for retail Generals and Zero Hour.
    RetailRunning(Option<RetailGame>),
    /// Options > Troubleshooting > Repair installation.
    RepairRequested,
    /// The EOS plugin is missing while Easy Anti-Cheat or EOS P2P is on, so a Repair is queued until one may start.
    PluginRepairNeeded,
    CancelRequested,
    /// The registry check for the Visual C++ runtime finished (at start and after the game exits).
    RuntimeChecked(RuntimeStatus),
    /// "Install game runtime" on the home, or Install / Repair in Troubleshooting.
    RuntimeInstallRequested(RuntimeAction),
    RuntimeProgress(Progress),
    /// The runtime helper was started, so the launcher exits to let it run the installer.
    RuntimeHelperStarted,
    /// Preparing the runtime failed or was cancelled (`cancelled`: no error to show).
    RuntimeInstallFailed {
        message: String,
        cancelled: bool,
    },
    /// The helper's report from the previous run: the runtime setup failed.
    LastRuntimeFailed {
        message: String,
    },
    /// The launcher release check finished: `Some` when a newer launcher exists.
    LauncherChecked(Option<Version>),
    LauncherCheckFailed,
    /// Update or Retry in the launcher update banner.
    LauncherUpdateRequested,
    LauncherProgress(Progress),
    /// The verified launcher was staged and its replacing copy started: this launcher closes.
    LauncherRestarting,
    /// One second of the restart countdown passed.
    LauncherRestartTick,
    LauncherRestartNow,
    LauncherUpdateFailed {
        reason: FailureKind,
    },
    /// The replacing copy of the previous run failed for `version` and restored the launcher.
    LastLauncherUpdateFailed {
        version: Version,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Run `StatsClient::get_stats` in the background.
    FetchStats,
    /// Re-read the executable, Community Patch and anti-cheat facts (after the game exits).
    RefreshHome,
    /// Install the release of the new client again: every file is hashed and a wrong one replaced.
    RepairClient,
    CancelUpdate,
    /// The helper is running: close the launcher.
    ExitForHelper,
    /// Download and verify the runtime installer, then start the elevated helper for it.
    StartRuntimeInstall(RuntimeAction),
    /// Read the launcher release manifest (`selfupdate`).
    CheckLauncher,
    /// Download, verify and stage this launcher release, then start its replacing copy.
    StartLauncherUpdate(Version),
    /// Send `Event::LauncherRestartTick` in a second.
    ScheduleRestartTick,
}
