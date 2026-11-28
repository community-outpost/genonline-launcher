//! Launcher home state machine (spec section 13): the running game, the network, the stats
//! refresh, the initial loading state and the update states. `reduce` is pure; the caller
//! performs the returned `Effect`s (stats request, update check, download, helper start, fact
//! refresh) and feeds results back as `Event`s.
//!
//! Not part of this reducer: locate-game (setup handles a missing game). The Community Patch
//! "repair recommended" state is a status-list row, a home notice and a Content tab notice, not a
//! page state (see `version::community_patch_repair_recommended`).

use crate::{
    api::BasicStats,
    process::RetailGame,
    selfupdate::{FailureKind, Version},
    updater::Progress,
    vcruntime::{RuntimeAction, RuntimeStatus},
};

/// Network availability as the home page shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Network {
    /// "CHECKING NETWORK": before the first stats result, and again after the game exits.
    Checking,
    /// A stats request succeeded.
    Online,
    /// "SERVER UNAVAILABLE / RETRYING AUTOMATICALLY": the last stats request failed.
    Unavailable,
}

/// What the home page body shows (spec 13.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Checking,
    Online,
    Unavailable,
    GameRunning,
}

/// A release the launcher can install: from the update check, or a repair of the current one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub version: String,
    pub size: u64,
    /// Repair (spec 4.6): the same flow, started from Options.
    pub repair: bool,
}

impl Offer {
    pub fn repair() -> Self {
        Self {
            version: String::new(),
            size: 0,
            repair: true,
        }
    }
}

/// Where an update attempt failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureStage {
    /// Download, verification, extraction or the UAC prompt: nothing was changed.
    Prepare,
    /// The helper failed while applying (or an interrupted update was undone).
    Install,
}

/// The update part of the home (spec 13.4 "Update available", "Updating" and the ready
/// variants).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
    /// Not checked (before the first check, or skipped while the game runs).
    Idle,
    /// "Checking for updates".
    Checking,
    UpToDate,
    /// The manifest could not be loaded: Play stays available.
    ServiceUnavailable,
    Available(Offer),
    Downloading {
        offer: Offer,
        received: u64,
        total: u64,
    },
    Verifying(Offer),
    /// The UAC prompt for the helper is open.
    WaitingForPermission(Offer),
    /// The elevated helper is applying (started by this launcher): the launcher closes for it.
    Applying(Option<Offer>),
    /// The launcher applies the update itself, unelevated (a writable game folder, nothing that
    /// needs an administrator): it stays open and checks again afterwards.
    Installing(Option<Offer>),
    /// Another process holds the update lock (an update helper is applying): checked again every
    /// few seconds until it is free.
    OtherUpdateRunning,
    /// The last attempt failed. `restored`: the installation is exactly as before.
    Failed {
        offer: Option<Offer>,
        message: String,
        stage: FailureStage,
        restored: bool,
    },
    /// An interrupted update left a journal that needs administrator rights to undo.
    RecoveryNeeded,
    /// An interrupted update left a journal that cannot be used (corrupt, for other folders, or
    /// refused): "Repair the game" sets it aside and reinstalls the release.
    JournalUnusable,
}

impl Update {
    /// Download through apply.
    pub fn in_progress(&self) -> bool {
        matches!(
            self,
            Self::Downloading { .. }
                | Self::Verifying(_)
                | Self::WaitingForPermission(_)
                | Self::Applying(_)
                | Self::Installing(_)
                | Self::OtherUpdateRunning
        )
    }

    pub fn offer(&self) -> Option<&Offer> {
        match self {
            Self::Available(offer)
            | Self::Downloading { offer, .. }
            | Self::Verifying(offer)
            | Self::WaitingForPermission(offer) => Some(offer),
            Self::Applying(offer) | Self::Installing(offer) | Self::Failed { offer, .. } => {
                offer.as_ref()
            }
            _ => None,
        }
    }
}

/// What a running launcher self-update is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LauncherStage {
    Downloading {
        received: u64,
        total: u64,
    },
    /// Checking the signature and the version of the downloaded launcher.
    Verifying,
    /// The replacing copy was started. This launcher closes when `seconds` reaches 0.
    Restarting {
        seconds: u8,
    },
}

/// The seconds the launcher waits after starting its replacing copy, so the banner can say so.
/// The replacing copy waits up to 60 s for this process to exit.
pub const RESTART_COUNTDOWN: u8 = 5;

/// The button of the launcher update banner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LauncherAction {
    Update,
    Retry,
    RestartNow,
}

/// The launcher's own update (LAUNCHER_LIFECYCLE §6). It is required: a newer launcher is
/// installed before the game update check, any game update, Repair, the runtime install or Play.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LauncherUpdate {
    /// Not checked (before the first check, or skipped while the game runs).
    Idle,
    /// The release manifest is being read: everything else waits.
    Checking,
    UpToDate,
    /// The release manifest could not be loaded or is invalid: nothing to install, nothing is
    /// blocked (the game's own offline rules apply).
    Unavailable,
    /// A newer launcher that could not start yet (the game runs); it starts with the next check
    /// or a click.
    Required(Version),
    Updating {
        version: Version,
        stage: LauncherStage,
    },
    /// The last attempt failed (this run or the replacing copy of the previous one). It is not
    /// retried automatically; Retry starts it again.
    Failed {
        version: Version,
        reason: FailureKind,
    },
}

/// What a pending "Update and play" does now (see [`MainPage::auto_launch`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoLaunch {
    /// The first checks of the relaunched launcher are still running.
    Wait,
    /// Start the game through the Play button's path.
    Launch,
    /// The page offers something else (an update, a failure, a recovery) or the game already
    /// runs: forget the intent.
    Cancel,
}

/// What a running runtime-only installation is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeStage {
    Downloading {
        received: u64,
        total: u64,
    },
    /// Hashing the downloaded installer.
    Verifying,
    /// The UAC prompt for the helper is open.
    WaitingForPermission,
    /// The helper runs the Microsoft installer; the launcher is about to close.
    Applying,
}

/// The Visual C++ runtime part of the home (see `docs/PORT_STATUS.md`): the game needs it, the
/// launcher installs it through the elevated helper, and only after a click.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeState {
    /// Not looked at yet: nothing is offered.
    Unknown,
    /// Installed and recent enough.
    Ready,
    /// Missing, or older than the pinned minimum. `failure` is the last attempt's error text.
    Needed {
        outdated: bool,
        failure: Option<String>,
    },
    /// A runtime-only installation runs (started from the home or from Troubleshooting).
    Installing {
        stage: RuntimeStage,
        action: RuntimeAction,
        /// What the state was before, to go back to it when the attempt fails.
        outdated: bool,
    },
}

impl RuntimeState {
    pub fn needed(&self) -> bool {
        matches!(self, Self::Needed { .. })
    }

    pub fn installing(&self) -> bool {
        matches!(self, Self::Installing { .. })
    }
}

/// What the primary button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primary {
    Play,
    PlayOffline,
    /// "Install game runtime": the Visual C++ runtime is missing or outdated.
    InstallRuntime,
    /// "Update and play".
    Update,
    /// "Retry update".
    Retry,
    /// "Restore installation".
    Restore,
    /// "Repair the game": the interrupted update's journal cannot be used.
    RepairGame,
    /// Disabled while something runs (game, check, download, install).
    Busy,
}

/// The quiet link under the primary button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Secondary {
    None,
    /// Updates are mandatory: an offered or failed update can only be skipped while the server is
    /// unreachable, and the game then starts offline.
    PlayOffline,
    Cancel,
    PlayAnyway,
}

/// The one switch of the patch notes feature. While it is `false` the launcher neither probes the
/// patch notes URLs (no network request) nor shows the "Patch notes" header tab and the "What's
/// new" card of the home; the code, the reducer event and the catalog strings stay. Flip it to
/// bring everything back (`App.patch-notes-enabled` follows it).
pub const PATCH_NOTES_ENABLED: bool = false;

/// The patch notes page found for a release (spec 4.4): the offered release when an update is
/// required, else the installed one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchNotes {
    pub url: String,
    /// Release identity the notes describe ("What's new in 240214").
    pub release: String,
}

/// What a start-up recovery check found (`updater::helper::recover_in_process`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryCheck {
    /// No journal, or only the clean-up of a finished update was left.
    Clean,
    /// An interrupted update was undone.
    RolledBack,
    /// A helper holds the update lock right now.
    Busy,
    /// The journal could not be undone without administrator rights.
    NeedsElevation,
    /// The journal cannot be used at all (corrupt, written for other folders, or refused).
    Unusable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MainPage {
    pub network: Network,
    /// A client or a retail game runs: every setting, install, update and Play waits.
    pub game_running: bool,
    /// The last client poll found a Generals Online client (legacy or new).
    pub client_running: bool,
    /// The last poll found a retail game, which Stop never ends.
    pub retail: Option<RetailGame>,
    pub stats_in_flight: bool,
    /// The last successful stats, cleared on failure so the counters are hidden.
    pub stats: Option<BasicStats>,
    /// Protocol label of the last success, for diagnostics.
    pub protocol_label: Option<String>,
    pub latency_ms: Option<u32>,
    pub update: Update,
    /// The game update check is running.
    pub check_in_flight: bool,
    /// The "What's new" link (spec 4.4).
    pub patch_notes: Option<PatchNotes>,
    pub runtime: RuntimeState,
    pub launcher: LauncherUpdate,
    pub launcher_check_in_flight: bool,
    /// Retry in the launcher update banner was clicked on a failure: the check it starts installs the release
    /// even when it is the version that failed (a check of its own never retries that one).
    pub launcher_retry_requested: bool,
    /// The channel changed while a game check ran: another check follows when it ends.
    pub recheck_after_check: bool,
    /// The launcher started with Easy Anti-Cheat or EOS P2P on and the EOS plugin missing: a
    /// Repair starts as soon as one may (the launcher and game checks done, nothing running).
    pub plugin_repair_wanted: bool,
    /// Play runs the new client, so a Repair installs its release again instead of the legacy
    /// update. The caller sets it before each event.
    pub new_client: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The home page was entered; `game_running` is the first process check.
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
    /// The update check finished: `Some` when an update is required.
    UpdateChecked(Option<Offer>),
    /// The manifest could not be loaded.
    UpdateCheckFailed,
    /// PATCH_FORMAT 6.6: the v2 check found an answer that could not be verified (invalid). Play
    /// is blocked with Retry, which checks and installs again; the explicit "Play offline" stays
    /// while the server is unreachable.
    UpdateCheckInvalid {
        message: String,
    },
    /// "Update and play" or "Retry update".
    UpdateRequested,
    /// Options > Troubleshooting > Repair installation (spec 4.6).
    RepairRequested,
    /// The launcher started with the EOS plugin missing while Easy Anti-Cheat or EOS P2P is on:
    /// a Repair is queued until one may start.
    PluginRepairNeeded,
    UpdateProgress(Progress),
    /// The helper was started; the launcher exits so it can apply.
    HelperStarted,
    /// No elevation is needed: the launcher applies the prepared update itself now.
    InstallingHere,
    /// The launcher applied the update itself and it succeeded.
    UpdateInstalled,
    /// The timer after a held update lock (`Effect::ScheduleBusyRecheck`).
    BusyRecheck,
    /// Preparing failed or was cancelled (`cancelled`: back to the offer, no error).
    UpdateFailed {
        message: String,
        cancelled: bool,
    },
    CancelRequested,
    /// The helper's report from the previous run: it failed.
    LastUpdateFailed {
        message: String,
        restored: bool,
    },
    Recovery(RecoveryCheck),
    /// "Restore installation".
    RecoveryRequested,
    PatchNotes(Option<PatchNotes>),
    /// The registry check for the Visual C++ runtime finished (at start and after the game exits).
    RuntimeChecked(RuntimeStatus),
    /// "Install game runtime" on the home, or Install / Repair in Troubleshooting.
    RuntimeInstallRequested(RuntimeAction),
    RuntimeProgress(Progress),
    /// The runtime helper was started; the launcher exits so it can run the installer.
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
    /// The launcher release manifest could not be loaded or is invalid.
    LauncherCheckFailed,
    /// Update or Retry in the launcher update banner.
    LauncherUpdateRequested,
    LauncherProgress(Progress),
    /// The verified launcher was staged and its replacing copy started: this launcher closes.
    LauncherRestarting,
    /// One second of the restart countdown passed.
    LauncherRestartTick,
    /// Restart now in the launcher update banner.
    LauncherRestartNow,
    LauncherUpdateFailed {
        reason: FailureKind,
    },
    /// The replacing copy of the previous run failed for `version` and restored the launcher.
    LastLauncherUpdateFailed {
        version: Version,
    },
    /// The Live/Test choice changed and one of the channels uses v2: the home's path may change,
    /// so the game check runs again.
    ChannelChanged,
    /// The retail folder Play uses changed (Settings or a followed link): the legacy check and
    /// its recovery run again for the new folder.
    GameFolderChanged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Run `StatsClient::get_stats` in the background.
    FetchStats,
    /// Re-read the executable, Community Patch and anti-cheat facts (after the game exits).
    RefreshHome,
    /// Look for a leftover update journal, then fetch the manifest and the server gate and
    /// decide whether an update is required.
    CheckUpdates,
    /// Download, verify, stage and start the elevated helper. `repair` fetches a fresh manifest
    /// and reinstalls the current release.
    StartUpdate {
        repair: bool,
    },
    /// Install the release of the new client again: every file is hashed and a wrong one replaced.
    RepairClient,
    CancelUpdate,
    /// The helper is running: close the launcher.
    ExitForHelper,
    /// Start the elevated helper in recovery mode.
    StartRecovery,
    /// Another update holds the lock: send `Event::BusyRecheck` in a few seconds.
    ScheduleBusyRecheck,
    /// Download and verify the runtime installer, then start the elevated helper for it.
    StartRuntimeInstall(RuntimeAction),
    /// Read the launcher release manifest (`selfupdate`).
    CheckLauncher,
    /// Download, verify and stage this launcher release, then start its replacing copy.
    StartLauncherUpdate(Version),
    /// Send `Event::LauncherRestartTick` in a second.
    ScheduleRestartTick,
}

/// The answer of the new-client update check, kept for the game and channel it was asked for.
/// Each check and each clear starts a new generation, so an answer that arrives after a newer
/// check or a channel switch is dropped.
#[derive(Clone, Debug)]
pub struct ClientUpdateCheck<T> {
    generation: u64,
    answer: Option<(crate::detect::Game, crate::settings::json::Channel, T)>,
    in_flight: bool,
    failed: bool,
    /// The game and channel whose pointer only a newer launcher reads: online Play is blocked.
    newer_launcher: Option<(crate::detect::Game, crate::settings::json::Channel)>,
    /// A Play click came while the check ran and waits for its answer.
    play_waiting: bool,
}

/// Why a new-client update check gave no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckFailure {
    /// The channel could not be read. Play stays allowed.
    Failed,
    /// The channel pointer has a format only a newer launcher reads.
    NewerLauncher,
}

/// What follows a new-client update check (see [`ClientUpdateCheck::next`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientNext {
    Nothing,
    /// Start the game for the click that waited.
    Launch,
    /// Install the update found, and start the game after it for a click that waited.
    Install {
        then_play: bool,
    },
}

impl<T> Default for ClientUpdateCheck<T> {
    fn default() -> Self {
        Self {
            generation: 0,
            answer: None,
            in_flight: false,
            failed: false,
            newer_launcher: None,
            play_waiting: false,
        }
    }
}

impl<T> ClientUpdateCheck<T> {
    /// A check starts: returns the generation its answer must carry.
    pub fn start(&mut self) -> u64 {
        self.generation += 1;
        self.in_flight = true;
        self.generation
    }

    /// `Err` is a failed check: the update found before stays offered.
    pub fn finish(
        &mut self,
        generation: u64,
        game: crate::detect::Game,
        channel: crate::settings::json::Channel,
        answer: Result<Option<T>, CheckFailure>,
    ) {
        if generation != self.generation {
            return;
        }
        self.in_flight = false;
        match answer {
            Ok(answer) => {
                self.failed = false;
                self.newer_launcher = None;
                self.answer = answer.map(|answer| (game, channel, answer));
            }
            Err(CheckFailure::Failed) => self.failed = true,
            Err(CheckFailure::NewerLauncher) => {
                self.failed = false;
                self.newer_launcher = Some((game, channel));
                self.answer = None;
            }
        }
    }

    /// The click that waits keeps waiting, its time budget still runs.
    pub fn clear(&mut self) {
        self.generation += 1;
        self.answer = None;
        self.in_flight = false;
        self.failed = false;
        self.newer_launcher = None;
    }

    pub fn checking(&self) -> bool {
        self.in_flight
    }

    pub fn failed(&self) -> bool {
        self.failed
    }

    pub fn newer_launcher(
        &self,
        game: crate::detect::Game,
        channel: crate::settings::json::Channel,
    ) -> bool {
        self.newer_launcher == Some((game, channel))
    }

    pub fn waiting(&self) -> bool {
        self.play_waiting
    }

    /// A Play click: `true` when it must wait for the running check.
    pub fn press_play(&mut self) -> bool {
        self.play_waiting |= self.in_flight;
        self.play_waiting
    }

    /// The time budget of a waiting click ran out: `true` when one waited.
    pub fn give_up_waiting(&mut self) -> bool {
        std::mem::take(&mut self.play_waiting)
    }

    /// After a check answered: a found update installs by itself when `auto_update` is on and
    /// `can_install` allows it, and a waiting click starts the game, after that install. A
    /// channel that needs a newer launcher has no update to install, and the game it starts runs
    /// offline (S29).
    pub fn next(
        &mut self,
        game: crate::detect::Game,
        channel: crate::settings::json::Channel,
        auto_update: bool,
        can_install: bool,
    ) -> ClientNext {
        if self.in_flight {
            return ClientNext::Nothing;
        }
        let then_play = std::mem::take(&mut self.play_waiting);
        if auto_update && can_install && self.get(game, channel).is_some() {
            ClientNext::Install { then_play }
        } else if then_play {
            ClientNext::Launch
        } else {
            ClientNext::Nothing
        }
    }

    pub fn get(
        &self,
        game: crate::detect::Game,
        channel: crate::settings::json::Channel,
    ) -> Option<&T> {
        self.answer
            .as_ref()
            .filter(|(g, c, _)| *g == game && *c == channel)
            .map(|(_, _, answer)| answer)
    }
}

impl Default for MainPage {
    fn default() -> Self {
        Self {
            network: Network::Checking,
            game_running: false,
            client_running: false,
            retail: None,
            stats_in_flight: false,
            stats: None,
            protocol_label: None,
            latency_ms: None,
            update: Update::Idle,
            check_in_flight: false,
            patch_notes: None,
            runtime: RuntimeState::Unknown,
            launcher: LauncherUpdate::Idle,
            launcher_check_in_flight: false,
            launcher_retry_requested: false,
            recheck_after_check: false,
            plugin_repair_wanted: false,
            new_client: false,
        }
    }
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

    /// An update (the game's or the launcher's) or a runtime installation is running.
    pub fn busy(&self) -> bool {
        self.update.in_progress()
            || self.runtime.installing()
            || matches!(self.launcher, LauncherUpdate::Updating { .. })
    }

    /// The launcher is not known to be the latest release (LAUNCHER_LIFECYCLE §6): it is being
    /// checked or updated, or a newer one is waiting or failed. Nothing that touches the game
    /// may start then.
    pub fn launcher_blocks(&self) -> bool {
        !matches!(
            self.launcher,
            LauncherUpdate::Idle | LauncherUpdate::UpToDate | LauncherUpdate::Unavailable
        )
    }

    /// The launcher's own update failed. The game update check still runs then.
    fn launcher_failed(&self) -> bool {
        matches!(self.launcher, LauncherUpdate::Failed { .. })
    }

    /// [`Self::launcher_failed`], and the game check found no game update pending (up to date, or
    /// the update service is unreachable): the installed game may still start (Play, audit
    /// M9). A pending game update keeps online play blocked, as before.
    fn launcher_failed_softly(&self) -> bool {
        self.launcher_failed()
            && matches!(self.update, Update::UpToDate | Update::ServiceUnavailable)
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

    /// The Visual C++ runtime is missing or outdated: an update started now stages it too.
    pub fn runtime_needed(&self) -> bool {
        self.runtime.needed()
    }

    /// Launching is disabled while the game runs, during the network check (spec 13.2: the
    /// primary button starts disabled, so a launch never races the first result) and while an
    /// update or the runtime is being installed.
    ///
    /// While the launcher is not current (`launcher_blocks`) only the offline start remains, as for
    /// a mandatory game update: every launch path (Play, the Retry of a launch error, the
    /// secondary "Play offline") checks this.
    pub fn can_play(&self) -> bool {
        !self.game_running
            && self.network != Network::Checking
            && !self.busy()
            && self.launcher != LauncherUpdate::Checking
            && (!self.launcher_blocks()
                || self.network == Network::Unavailable
                || self.launcher_failed_softly())
    }

    /// The page as a game other than Zero Hour shows it: the legacy game update, its failure and
    /// its recovery belong to Zero Hour, so they neither show nor block there, and Play does not
    /// wait for its check. A running update still counts, it holds the whole launcher.
    pub fn for_other_game(&self) -> Self {
        let mut page = self.clone();
        if matches!(
            page.update,
            Update::Idle
                | Update::Checking
                | Update::Available(_)
                | Update::Failed { .. }
                | Update::RecoveryNeeded
                | Update::JournalUnusable
        ) {
            page.update = Update::UpToDate;
        }
        page
    }

    /// The primary button and whether it is enabled (spec 13.5 "Primary button").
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
        match &self.update {
            Update::Available(_) => (Primary::Update, true),
            Update::Failed { .. } => (Primary::Retry, true),
            Update::RecoveryNeeded => (Primary::Restore, true),
            Update::JournalUnusable => (Primary::RepairGame, true),
            // Play waits for the update check.
            Update::Checking => (Primary::Play, false),
            update if update.in_progress() => (Primary::Busy, false),
            _ if self.runtime.installing() => (Primary::Busy, false),
            // The game does not start without the runtime: it is offered before Play, like an
            // update. The secondary link is the way around it.
            _ if self.runtime.needed() => (Primary::InstallRuntime, true),
            _ if self.network == Network::Unavailable => (Primary::PlayOffline, true),
            _ => (Primary::Play, self.can_play()),
        }
    }

    /// The link under the primary button and whether it can be clicked.
    pub fn secondary(&self) -> (Secondary, bool) {
        if self.game_running {
            return (Secondary::None, false);
        }
        if self.launcher_blocks() {
            return (Secondary::None, false);
        }
        match &self.update {
            Update::Available(_) | Update::Failed { .. }
                if self.network == Network::Unavailable =>
            {
                (Secondary::PlayOffline, self.can_play())
            }
            Update::Available(_) | Update::Failed { .. } => (Secondary::None, false),
            Update::Downloading { .. } | Update::Verifying(_) => (Secondary::Cancel, true),
            Update::RecoveryNeeded | Update::JournalUnusable => {
                (Secondary::PlayAnyway, self.can_play())
            }
            _ => match self.runtime {
                RuntimeState::Installing {
                    stage: RuntimeStage::Downloading { .. } | RuntimeStage::Verifying,
                    ..
                } => (Secondary::Cancel, true),
                RuntimeState::Needed { .. } => (Secondary::PlayAnyway, self.can_play()),
                _ => (Secondary::None, false),
            },
        }
    }

    /// The Options button is off while the game runs or an update or the runtime is being
    /// installed.
    pub fn options_enabled(&self) -> bool {
        !self.game_running && !self.busy()
    }

    /// The relaunched launcher after a successful "Update and play": wait for the update check
    /// and the network check (Play is disabled until both are done), then start the game exactly
    /// when the Play button would be enabled and offer Play (or Play offline). Anything else the
    /// page shows (another update, a failed or interrupted update, a running game) drops the
    /// intent, so the launcher never starts the game over a problem.
    pub fn auto_launch(&self) -> AutoLaunch {
        if self.game_running {
            return AutoLaunch::Cancel;
        }
        let checking = self.check_in_flight
            || self.launcher_check_in_flight
            || self.launcher == LauncherUpdate::Checking
            || (!self.launcher_blocks() && matches!(self.update, Update::Idle | Update::Checking))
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

    fn start_check(&mut self, effects: &mut Vec<Effect>) {
        // A failed launcher update does not stop the game check: whether a game update is pending
        // decides whether Play is offered.
        if self.check_in_flight
            || self.game_running
            || self.busy()
            || (self.launcher_blocks() && !self.launcher_failed())
        {
            return;
        }
        self.check_in_flight = true;
        if matches!(
            self.update,
            Update::Idle | Update::UpToDate | Update::ServiceUnavailable | Update::Available(_)
        ) {
            self.update = Update::Checking;
        }
        effects.push(Effect::CheckUpdates);
    }

    /// The launcher release check, which every game check waits for.
    fn start_launcher_check(&mut self, effects: &mut Vec<Effect>) {
        if self.launcher_check_in_flight
            || self.game_running
            || matches!(self.launcher, LauncherUpdate::Updating { .. })
        {
            return;
        }
        self.launcher_check_in_flight = true;
        if matches!(
            self.launcher,
            LauncherUpdate::Idle | LauncherUpdate::UpToDate | LauncherUpdate::Unavailable
        ) {
            self.launcher = LauncherUpdate::Checking;
        }
        effects.push(Effect::CheckLauncher);
    }

    /// Starts a required launcher update, unless the game runs or something else is installing
    /// (then it waits as `Required`).
    fn start_launcher_update(&mut self, version: Version, effects: &mut Vec<Effect>) {
        if self.game_running || self.busy() {
            self.launcher = LauncherUpdate::Required(version);
            return;
        }
        self.launcher = LauncherUpdate::Updating {
            version,
            stage: LauncherStage::Downloading {
                received: 0,
                total: 0,
            },
        };
        effects.push(Effect::StartLauncherUpdate(version));
    }

    fn start_update(&mut self, offer: Offer, effects: &mut Vec<Effect>) {
        let repair = offer.repair;
        self.update = Update::Downloading {
            offer,
            received: 0,
            total: 0,
        };
        effects.push(Effect::StartUpdate { repair });
    }

    fn start_repair(&mut self, effects: &mut Vec<Effect>) {
        if self.new_client {
            effects.push(Effect::RepairClient);
        } else {
            self.start_update(Offer::repair(), effects);
        }
    }

    fn start_fetch(&mut self, effects: &mut Vec<Effect>) {
        if self.stats_in_flight || self.game_running {
            return;
        }
        self.stats_in_flight = true;
        effects.push(Effect::FetchStats);
    }

    /// Applies one event and returns what the caller must do.
    pub fn reduce(&mut self, event: Event) -> Vec<Effect> {
        let mut effects = Vec::new();
        match event {
            Event::Entered { game_running } => {
                let (plugin_repair_wanted, new_client) =
                    (self.plugin_repair_wanted, self.new_client);
                *self = Self::default();
                self.game_running = game_running;
                self.client_running = game_running;
                self.plugin_repair_wanted = plugin_repair_wanted;
                self.new_client = new_client;
                // Game running: neither the stats load nor the update checks start (spec 13.3).
                // The game update check follows once the launcher is known to be current.
                self.start_fetch(&mut effects);
                self.start_launcher_check(&mut effects);
            }
            Event::RefreshTick => {
                // Only re-runs the load; the visible state does not flip back to "checking".
                self.start_fetch(&mut effects);
            }
            Event::StatsSucceeded {
                stats,
                protocol_label,
                latency_ms,
            } => {
                self.stats_in_flight = false;
                let back_online = self.network != Network::Online;
                self.network = Network::Online;
                // A failed check is not retried by itself, so the network coming back runs it again.
                if back_online && self.launcher == LauncherUpdate::Unavailable {
                    self.start_launcher_check(&mut effects);
                } else if back_online && self.update == Update::ServiceUnavailable {
                    self.start_check(&mut effects);
                }
                self.stats = Some(stats);
                self.protocol_label = Some(protocol_label);
                self.latency_ms = Some(latency_ms);
            }
            Event::StatsFailed => {
                self.stats_in_flight = false;
                self.network = Network::Unavailable;
                self.stats = None;
                self.protocol_label = None;
                self.latency_ms = None;
            }
            Event::GameRunning(_) | Event::RetailRunning(_) => {
                match event {
                    Event::GameRunning(running) => self.client_running = running,
                    Event::RetailRunning(retail) => self.retail = retail,
                    _ => {}
                }
                let running = self.client_running || self.retail.is_some();
                if running == self.game_running {
                    return effects;
                }
                self.game_running = running;
                if !running {
                    // Game exit: back to "checking network", refresh the facts, the stats and
                    // the update check.
                    self.network = Network::Checking;
                    effects.push(Effect::RefreshHome);
                    self.start_fetch(&mut effects);
                    self.start_launcher_check(&mut effects);
                }
            }
            Event::UpdateChecked(offer) => {
                self.check_in_flight = false;
                match (&mut self.update, offer) {
                    // Keep showing a failure (with its retry) or a pending recovery.
                    (Update::Failed { offer: slot, .. }, offer) => *slot = offer,
                    (Update::RecoveryNeeded | Update::JournalUnusable, _) => {}
                    (update, _) if update.in_progress() => {}
                    (update, Some(offer)) => *update = Update::Available(offer),
                    (update, None) => *update = Update::UpToDate,
                }
            }
            Event::UpdateCheckFailed => {
                self.check_in_flight = false;
                if matches!(self.update, Update::Checking | Update::Idle) {
                    self.update = Update::ServiceUnavailable;
                }
            }
            Event::UpdateCheckInvalid { message } => {
                self.check_in_flight = false;
                // A failure, a pending recovery or a running update keeps its own state.
                if !matches!(
                    self.update,
                    Update::Failed { .. } | Update::RecoveryNeeded | Update::JournalUnusable
                ) && !self.update.in_progress()
                {
                    self.update = Update::Failed {
                        offer: None,
                        message,
                        stage: FailureStage::Prepare,
                        restored: true,
                    };
                }
            }
            Event::UpdateRequested => {
                if self.game_running || self.busy() || self.launcher_blocks() {
                    return effects;
                }
                match (&self.update, self.update.offer().cloned()) {
                    (Update::Available(_) | Update::Failed { .. }, Some(offer)) => {
                        self.start_update(offer, &mut effects);
                    }
                    // A failure reported by the previous run has no offer: reinstall.
                    (Update::Failed { .. }, None) => {
                        self.start_update(Offer::repair(), &mut effects)
                    }
                    _ => {}
                }
            }
            Event::RepairRequested => {
                if !self.game_running && !self.busy() && !self.launcher_blocks() {
                    self.start_repair(&mut effects);
                }
            }
            Event::PluginRepairNeeded => self.plugin_repair_wanted = true,
            Event::UpdateProgress(progress) => {
                // The launcher's own apply goes on to the prompt only when a file needed
                // administrator rights after all; nothing else steps back from it.
                let to_prompt = matches!(
                    (&self.update, &progress),
                    (Update::Installing(_), Progress::WaitingForPermission)
                );
                if !self.update.in_progress()
                    || matches!(
                        self.update,
                        Update::Applying(_) | Update::OtherUpdateRunning
                    )
                    || (matches!(self.update, Update::Installing(_)) && !to_prompt)
                {
                    return effects;
                }
                let Some(offer) = self.update.offer().cloned() else {
                    return effects;
                };
                self.update = match progress {
                    Progress::Downloading { received, total } => Update::Downloading {
                        offer,
                        received,
                        total,
                    },
                    Progress::Verifying => Update::Verifying(offer),
                    Progress::WaitingForPermission => Update::WaitingForPermission(offer),
                };
            }
            Event::HelperStarted => {
                if self.update.in_progress() {
                    self.update = Update::Applying(self.update.offer().cloned());
                    effects.push(Effect::ExitForHelper);
                }
            }
            Event::InstallingHere => {
                // Only from the preparing steps of this launcher's own attempt.
                if matches!(
                    self.update,
                    Update::Downloading { .. }
                        | Update::Verifying(_)
                        | Update::WaitingForPermission(_)
                        | Update::Installing(_)
                ) {
                    self.update = Update::Installing(self.update.offer().cloned());
                }
            }
            Event::UpdateInstalled => {
                if matches!(self.update, Update::Installing(_)) {
                    // The files changed: read the facts again, then the check confirms the
                    // release (and "Update and play" waits for it).
                    self.update = Update::Idle;
                    effects.push(Effect::RefreshHome);
                    self.start_check(&mut effects);
                }
            }
            Event::BusyRecheck => {
                if self.update == Update::OtherUpdateRunning {
                    if self.game_running || self.check_in_flight {
                        effects.push(Effect::ScheduleBusyRecheck);
                    } else {
                        self.check_in_flight = true;
                        self.update = Update::Checking;
                        effects.push(Effect::CheckUpdates);
                    }
                }
            }
            Event::UpdateFailed { message, cancelled } => {
                if !self.update.in_progress() {
                    return effects;
                }
                let offer = self.update.offer().cloned();
                self.update = match (cancelled, offer) {
                    (true, Some(offer)) if !offer.repair => Update::Available(offer),
                    (true, _) => Update::UpToDate,
                    (false, offer) => Update::Failed {
                        offer,
                        message,
                        stage: FailureStage::Prepare,
                        restored: true,
                    },
                };
            }
            Event::CancelRequested => {
                let runtime_download = matches!(
                    self.runtime,
                    RuntimeState::Installing {
                        stage: RuntimeStage::Downloading { .. } | RuntimeStage::Verifying,
                        ..
                    }
                );
                if runtime_download
                    || matches!(
                        self.update,
                        Update::Downloading { .. } | Update::Verifying(_)
                    )
                {
                    effects.push(Effect::CancelUpdate);
                }
            }
            Event::LastUpdateFailed { message, restored } => {
                self.update = Update::Failed {
                    offer: self.update.offer().cloned(),
                    message,
                    stage: FailureStage::Install,
                    restored,
                };
            }
            Event::Recovery(check) => match check {
                RecoveryCheck::Clean => {}
                RecoveryCheck::RolledBack => {
                    if !matches!(self.update, Update::Failed { .. }) {
                        self.update = Update::Failed {
                            offer: self.update.offer().cloned(),
                            message: String::new(),
                            stage: FailureStage::Install,
                            restored: true,
                        };
                    }
                }
                RecoveryCheck::Busy => {
                    self.update = Update::OtherUpdateRunning;
                    effects.push(Effect::ScheduleBusyRecheck);
                }
                RecoveryCheck::NeedsElevation => self.update = Update::RecoveryNeeded,
                RecoveryCheck::Unusable => self.update = Update::JournalUnusable,
            },
            Event::RecoveryRequested => {
                if self.update == Update::RecoveryNeeded && !self.game_running {
                    self.update = Update::Applying(None);
                    effects.push(Effect::StartRecovery);
                }
            }
            Event::PatchNotes(notes) => self.patch_notes = notes,
            Event::RuntimeChecked(status) => {
                // The install in progress owns the state; it ends in a relaunch or an event.
                if self.runtime.installing() {
                    return effects;
                }
                self.runtime = match status {
                    RuntimeStatus::Present { .. } => RuntimeState::Ready,
                    RuntimeStatus::Outdated { .. } | RuntimeStatus::Missing => {
                        let failure = match &self.runtime {
                            RuntimeState::Needed { failure, .. } => failure.clone(),
                            _ => None,
                        };
                        RuntimeState::Needed {
                            outdated: matches!(status, RuntimeStatus::Outdated { .. }),
                            failure,
                        }
                    }
                };
            }
            Event::RuntimeInstallRequested(action) => {
                if self.game_running || self.busy() || self.launcher_blocks() {
                    return effects;
                }
                let outdated = matches!(self.runtime, RuntimeState::Needed { outdated: true, .. });
                self.runtime = RuntimeState::Installing {
                    stage: RuntimeStage::Downloading {
                        received: 0,
                        total: 0,
                    },
                    action,
                    outdated,
                };
                effects.push(Effect::StartRuntimeInstall(action));
            }
            Event::RuntimeProgress(progress) => {
                if let RuntimeState::Installing { stage, .. } = &mut self.runtime
                    && *stage != RuntimeStage::Applying
                {
                    *stage = match progress {
                        Progress::Downloading { received, total } => {
                            RuntimeStage::Downloading { received, total }
                        }
                        Progress::Verifying => RuntimeStage::Verifying,
                        Progress::WaitingForPermission => RuntimeStage::WaitingForPermission,
                    };
                }
            }
            Event::RuntimeHelperStarted => {
                if let RuntimeState::Installing { stage, .. } = &mut self.runtime {
                    *stage = RuntimeStage::Applying;
                    effects.push(Effect::ExitForHelper);
                }
            }
            Event::RuntimeInstallFailed { message, cancelled } => {
                if let RuntimeState::Installing {
                    action, outdated, ..
                } = self.runtime
                {
                    // A repair started while the runtime is present goes back to "ready"; a
                    // missing runtime is offered again, with the reason unless the user declined.
                    self.runtime = match action {
                        RuntimeAction::Repair => RuntimeState::Ready,
                        RuntimeAction::Install => RuntimeState::Needed {
                            outdated,
                            failure: (!cancelled).then_some(message),
                        },
                    };
                }
            }
            Event::LastRuntimeFailed { message } => {
                if let RuntimeState::Needed { failure, .. } = &mut self.runtime {
                    *failure = Some(message);
                }
            }
            Event::LauncherChecked(found) => {
                self.launcher_check_in_flight = false;
                let retry = std::mem::take(&mut self.launcher_retry_requested);
                match (found, &self.launcher) {
                    (_, LauncherUpdate::Updating { .. }) => {}
                    // A version that failed is not retried by itself (no restart loop), only
                    // after a click.
                    (
                        Some(version),
                        LauncherUpdate::Failed {
                            version: failed, ..
                        },
                    ) if *failed == version && !retry => self.start_check(&mut effects),
                    (Some(version), _) => self.start_launcher_update(version, &mut effects),
                    (None, _) => {
                        self.launcher = LauncherUpdate::UpToDate;
                        self.start_check(&mut effects);
                    }
                }
            }
            Event::LauncherCheckFailed => {
                self.launcher_check_in_flight = false;
                self.launcher_retry_requested = false;
                // Unreachable or invalid: nothing to install, the game's offline rules apply.
                if matches!(
                    self.launcher,
                    LauncherUpdate::Checking | LauncherUpdate::Idle
                ) {
                    self.launcher = LauncherUpdate::Unavailable;
                }
                self.start_check(&mut effects);
            }
            Event::LauncherUpdateRequested => {
                if self.game_running || self.busy() {
                    return effects;
                }
                match &self.launcher {
                    // Found by this run's check: its release is known.
                    LauncherUpdate::Required(version) => {
                        let version = *version;
                        self.start_launcher_update(version, &mut effects);
                    }
                    // The failure may come from the previous run, or this run's check may have
                    // failed since: read the release again, then install it.
                    LauncherUpdate::Failed { .. } if !self.launcher_check_in_flight => {
                        self.launcher_retry_requested = true;
                        self.start_launcher_check(&mut effects);
                    }
                    _ => {}
                }
            }
            Event::LauncherProgress(progress) => {
                if let LauncherUpdate::Updating { stage, .. } = &mut self.launcher
                    && !matches!(stage, LauncherStage::Restarting { .. })
                {
                    match progress {
                        Progress::Downloading { received, total } => {
                            *stage = LauncherStage::Downloading { received, total };
                        }
                        Progress::Verifying => *stage = LauncherStage::Verifying,
                        // The launcher update never asks for administrator rights.
                        Progress::WaitingForPermission => {}
                    }
                }
            }
            Event::LauncherRestarting => {
                if let LauncherUpdate::Updating { stage, .. } = &mut self.launcher {
                    *stage = LauncherStage::Restarting {
                        seconds: RESTART_COUNTDOWN,
                    };
                    effects.push(Effect::ScheduleRestartTick);
                }
            }
            Event::LauncherRestartTick | Event::LauncherRestartNow => {
                let now = matches!(event, Event::LauncherRestartNow);
                if let LauncherUpdate::Updating {
                    stage: LauncherStage::Restarting { seconds },
                    ..
                } = &mut self.launcher
                    && *seconds > 0
                {
                    *seconds = if now { 0 } else { *seconds - 1 };
                    effects.push(if *seconds == 0 {
                        Effect::ExitForHelper
                    } else {
                        Effect::ScheduleRestartTick
                    });
                }
            }
            Event::LauncherUpdateFailed { reason } => {
                if let LauncherUpdate::Updating { version, .. } = self.launcher {
                    self.launcher = LauncherUpdate::Failed { version, reason };
                    self.start_check(&mut effects);
                }
            }
            // The replacing copy reports only a text, so its failure has no finer kind.
            Event::LastLauncherUpdateFailed { version } => {
                if !matches!(self.launcher, LauncherUpdate::Updating { .. }) {
                    self.launcher = LauncherUpdate::Failed {
                        version,
                        reason: FailureKind::Other,
                    };
                }
            }
            Event::ChannelChanged | Event::GameFolderChanged => {
                if self.check_in_flight {
                    self.recheck_after_check = true;
                    return effects;
                }
                // The other channel's check failure is not this channel's.
                if matches!(
                    self.update,
                    Update::Failed {
                        stage: FailureStage::Prepare,
                        ..
                    }
                ) {
                    self.update = Update::Idle;
                }
                self.start_check(&mut effects);
            }
        }
        if self.recheck_after_check && !self.check_in_flight {
            self.recheck_after_check = false;
            effects.extend(self.reduce(Event::ChannelChanged));
        }
        // After the game check answered, so it never runs ahead of the launcher check.
        if self.plugin_repair_wanted
            && !matches!(self.update, Update::Idle | Update::Checking)
            && !self.check_in_flight
            && !self.game_running
            && !self.busy()
            && !self.launcher_blocks()
        {
            self.plugin_repair_wanted = false;
            self.start_repair(&mut effects);
        }
        effects
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats() -> Event {
        Event::StatsSucceeded {
            stats: BasicStats {
                players: 10,
                lobbies: 2,
            },
            protocol_label: "HTTP/2.0 · primary".into(),
            latency_ms: 40,
        }
    }

    fn entered() -> MainPage {
        let mut page = MainPage::default();
        assert_eq!(
            page.reduce(Event::Entered {
                game_running: false
            }),
            [Effect::FetchStats, Effect::CheckLauncher]
        );
        assert_eq!(
            page.reduce(Event::LauncherChecked(None)),
            [Effect::CheckUpdates]
        );
        page.reduce(Event::UpdateChecked(None));
        page
    }

    #[test]
    fn starts_checking_with_play_disabled() {
        let page = entered();
        assert_eq!(page.view(), View::Checking);
        assert!(!page.can_play());
        assert!(page.offline());
        assert!(page.stats_in_flight);
    }

    #[test]
    fn success_goes_online_and_shows_counters() {
        let mut page = entered();
        assert!(page.reduce(stats()).is_empty());
        assert_eq!(page.view(), View::Online);
        assert!(page.can_play());
        assert!(!page.offline());
        assert_eq!(page.stats.unwrap().lobbies, 2);
        assert!(!page.stats_in_flight);
    }

    #[test]
    fn failure_goes_unavailable_but_play_stays_available_offline() {
        let mut page = entered();
        page.reduce(stats());
        page.reduce(Event::RefreshTick);
        page.reduce(Event::StatsFailed);
        assert_eq!(page.view(), View::Unavailable);
        assert!(page.can_play());
        assert!(page.offline());
        assert!(page.stats.is_none());
    }

    #[test]
    fn unavailable_retries_automatically_without_flashing_checking() {
        let mut page = entered();
        page.reduce(Event::StatsFailed);
        assert_eq!(page.reduce(Event::RefreshTick), [Effect::FetchStats]);
        assert_eq!(page.view(), View::Unavailable);
        page.reduce(stats());
        assert_eq!(page.view(), View::Online);
    }

    #[test]
    fn a_tick_during_an_unfinished_request_is_ignored() {
        let mut page = entered();
        assert!(page.reduce(Event::RefreshTick).is_empty());
    }

    #[test]
    fn game_start_hides_the_network_states_and_stops_refreshing() {
        let mut page = entered();
        page.reduce(stats());
        assert!(page.reduce(Event::GameRunning(true)).is_empty());
        assert_eq!(page.view(), View::GameRunning);
        assert!(!page.can_play());
        assert!(page.reduce(Event::RefreshTick).is_empty());
    }

    #[test]
    fn game_exit_returns_to_checking_and_reloads() {
        let mut page = entered();
        page.reduce(stats());
        page.reduce(Event::GameRunning(true));
        let effects = page.reduce(Event::GameRunning(false));
        assert_eq!(
            effects,
            [
                Effect::RefreshHome,
                Effect::FetchStats,
                Effect::CheckLauncher
            ]
        );
        assert_eq!(page.view(), View::Checking);
        assert!(!page.can_play());
        // Repeating the same poll result does nothing.
        assert!(page.reduce(Event::GameRunning(false)).is_empty());
    }

    #[test]
    fn a_running_retail_game_locks_the_page_until_it_exits() {
        let mut page = entered();
        page.reduce(stats());
        assert!(
            page.reduce(Event::RetailRunning(Some(RetailGame::ZeroHour)))
                .is_empty()
        );
        assert!(page.game_running);
        assert!(!page.client_running);
        assert!(!page.can_play());
        assert!(!page.options_enabled());
        // The client poll finding none of the clients keeps the lock while retail runs.
        assert!(page.reduce(Event::GameRunning(false)).is_empty());
        assert!(page.game_running);
        assert_eq!(
            page.reduce(Event::RetailRunning(None)),
            [
                Effect::RefreshHome,
                Effect::FetchStats,
                Effect::CheckLauncher
            ]
        );
        assert!(!page.game_running);
        assert_eq!(page.retail, None);
    }

    #[test]
    fn entering_with_the_game_running_skips_the_stats_load() {
        let mut page = MainPage::default();
        let effects = page.reduce(Event::Entered { game_running: true });
        assert!(effects.is_empty());
        assert_eq!(page.view(), View::GameRunning);
        // Exit then loads.
        assert_eq!(
            page.reduce(Event::GameRunning(false)),
            [
                Effect::RefreshHome,
                Effect::FetchStats,
                Effect::CheckLauncher
            ]
        );
    }

    #[test]
    fn a_result_arriving_while_the_game_runs_is_kept_for_later() {
        let mut page = entered();
        page.reduce(Event::GameRunning(true));
        page.reduce(stats());
        assert_eq!(page.view(), View::GameRunning);
        assert_eq!(page.network, Network::Online);
    }

    #[test]
    fn game_exit_while_a_request_is_in_flight_does_not_start_a_second_one() {
        let mut page = entered();
        page.reduce(Event::GameRunning(true));
        // The request from before is still in flight.
        let effects = page.reduce(Event::GameRunning(false));
        assert_eq!(effects, [Effect::RefreshHome, Effect::CheckLauncher]);
    }

    fn offer() -> Offer {
        Offer {
            version: "240117".into(),
            size: 100,
            repair: false,
        }
    }

    /// Entered and online, with the update check still running.
    fn checking_updates() -> MainPage {
        let mut page = MainPage::default();
        page.reduce(Event::Entered {
            game_running: false,
        });
        page.reduce(Event::LauncherChecked(None));
        page.reduce(stats());
        page
    }

    #[test]
    fn play_waits_for_the_update_check() {
        let mut page = checking_updates();
        assert_eq!(page.update, Update::Checking);
        assert_eq!(page.primary(), (Primary::Play, false));
        page.reduce(Event::UpdateChecked(None));
        assert_eq!(page.update, Update::UpToDate);
        assert_eq!(page.primary(), (Primary::Play, true));
        assert_eq!(page.secondary(), (Secondary::None, false));
    }

    #[test]
    fn an_unreachable_update_service_still_allows_play() {
        let mut page = checking_updates();
        page.reduce(Event::UpdateCheckFailed);
        assert_eq!(page.update, Update::ServiceUnavailable);
        assert_eq!(page.primary(), (Primary::Play, true));
    }

    #[test]
    fn update_flow_from_offer_to_helper() {
        let mut page = checking_updates();
        page.reduce(Event::UpdateChecked(Some(offer())));
        assert_eq!(page.primary(), (Primary::Update, true));
        assert_eq!(page.secondary(), (Secondary::None, false));
        assert_eq!(
            page.reduce(Event::UpdateRequested),
            [Effect::StartUpdate { repair: false }]
        );
        assert!(page.update.in_progress());
        assert!(!page.can_play() && !page.options_enabled());
        page.reduce(Event::UpdateProgress(Progress::Downloading {
            received: 50,
            total: 100,
        }));
        assert_eq!(
            page.update,
            Update::Downloading {
                offer: offer(),
                received: 50,
                total: 100
            }
        );
        assert_eq!(page.primary(), (Primary::Busy, false));
        assert_eq!(page.secondary(), (Secondary::Cancel, true));
        page.reduce(Event::UpdateProgress(Progress::Verifying));
        assert_eq!(page.update, Update::Verifying(offer()));
        page.reduce(Event::UpdateProgress(Progress::WaitingForPermission));
        assert_eq!(page.secondary(), (Secondary::None, false));
        assert_eq!(page.reduce(Event::HelperStarted), [Effect::ExitForHelper]);
        assert_eq!(page.update, Update::Applying(Some(offer())));
        // A second request while installing does nothing.
        assert!(page.reduce(Event::UpdateRequested).is_empty());
    }

    #[test]
    fn cancelling_returns_to_the_offer_and_failures_offer_a_retry() {
        let mut page = checking_updates();
        page.reduce(Event::UpdateChecked(Some(offer())));
        page.reduce(Event::UpdateRequested);
        assert_eq!(page.reduce(Event::CancelRequested), [Effect::CancelUpdate]);
        page.reduce(Event::UpdateFailed {
            message: String::new(),
            cancelled: true,
        });
        assert_eq!(page.update, Update::Available(offer()));
        page.reduce(Event::UpdateRequested);
        page.reduce(Event::UpdateFailed {
            message: "Administrator permission was declined.".into(),
            cancelled: false,
        });
        assert!(matches!(
            &page.update,
            Update::Failed {
                stage: FailureStage::Prepare,
                restored: true,
                offer: Some(_),
                ..
            }
        ));
        assert_eq!(page.primary(), (Primary::Retry, true));
        assert_eq!(page.secondary(), (Secondary::None, false));
        assert_eq!(
            page.reduce(Event::UpdateRequested),
            [Effect::StartUpdate { repair: false }]
        );
    }

    #[test]
    fn updates_are_mandatory_unless_the_server_is_unreachable() {
        // Online: an offered or failed update cannot be skipped.
        let mut page = checking_updates();
        page.reduce(Event::UpdateChecked(Some(offer())));
        assert_eq!(page.secondary(), (Secondary::None, false));
        page.reduce(Event::UpdateRequested);
        page.reduce(Event::UpdateFailed {
            message: "The download failed.".into(),
            cancelled: false,
        });
        assert_eq!(page.secondary(), (Secondary::None, false));
        // Server unreachable: the installed version may start offline.
        page.reduce(Event::StatsFailed);
        assert!(page.offline());
        assert_eq!(page.secondary(), (Secondary::PlayOffline, true));
        let mut offered = checking_updates();
        offered.reduce(Event::UpdateChecked(Some(offer())));
        offered.reduce(Event::StatsFailed);
        assert_eq!(offered.primary(), (Primary::Update, true));
        assert_eq!(offered.secondary(), (Secondary::PlayOffline, true));
        // Back online: the skip is gone again.
        offered.reduce(stats());
        assert_eq!(offered.secondary(), (Secondary::None, false));
    }

    #[test]
    fn a_rolled_back_update_from_the_last_run_stays_visible() {
        let mut page = MainPage::default();
        page.reduce(Event::Entered {
            game_running: false,
        });
        page.reduce(Event::LauncherChecked(None));
        page.reduce(Event::LastUpdateFailed {
            message: "disk full".into(),
            restored: true,
        });
        // The check finishing does not hide the failure, it adds the offer for the retry.
        page.reduce(Event::UpdateChecked(Some(offer())));
        assert!(matches!(
            &page.update,
            Update::Failed { stage: FailureStage::Install, restored: true, offer: Some(o), .. } if o.version == "240117"
        ));
        assert_eq!(
            page.reduce(Event::UpdateRequested),
            [Effect::StartUpdate { repair: false }]
        );
    }

    #[test]
    fn a_repair_of_the_new_client_installs_it_again_and_the_legacy_client_keeps_the_update_flow() {
        let mut page = checking_updates();
        page.reduce(Event::UpdateChecked(None));
        page.new_client = true;
        assert_eq!(page.reduce(Event::RepairRequested), [Effect::RepairClient]);
        assert_eq!(page.update, Update::UpToDate);
        page.new_client = false;
        assert_eq!(
            page.reduce(Event::RepairRequested),
            [Effect::StartUpdate { repair: true }]
        );
    }

    #[test]
    fn a_missing_plugin_of_the_new_client_installs_it_again_once_the_checks_are_done() {
        let mut page = MainPage::default();
        page.reduce(Event::PluginRepairNeeded);
        page.reduce(Event::Entered {
            game_running: false,
        });
        page.new_client = true;
        page.reduce(Event::LauncherChecked(None));
        assert_eq!(
            page.reduce(Event::UpdateChecked(None)),
            [Effect::RepairClient]
        );
        assert!(!page.plugin_repair_wanted);
        assert_eq!(page.update, Update::UpToDate);
    }

    #[test]
    fn repair_starts_the_same_flow() {
        let mut page = checking_updates();
        page.reduce(Event::UpdateChecked(None));
        assert_eq!(
            page.reduce(Event::RepairRequested),
            [Effect::StartUpdate { repair: true }]
        );
        // Cancelling a repair goes back to "up to date".
        page.reduce(Event::UpdateFailed {
            message: String::new(),
            cancelled: true,
        });
        assert_eq!(page.update, Update::UpToDate);
    }

    #[test]
    fn recovery_states() {
        let mut page = checking_updates();
        page.reduce(Event::Recovery(RecoveryCheck::NeedsElevation));
        page.reduce(Event::UpdateChecked(Some(offer())));
        assert_eq!(page.update, Update::RecoveryNeeded);
        assert_eq!(page.primary(), (Primary::Restore, true));
        assert_eq!(page.secondary(), (Secondary::PlayAnyway, true));
        assert_eq!(
            page.reduce(Event::RecoveryRequested),
            [Effect::StartRecovery]
        );
        assert_eq!(page.update, Update::Applying(None));

        let mut page = checking_updates();
        page.reduce(Event::Recovery(RecoveryCheck::RolledBack));
        assert!(matches!(page.update, Update::Failed { restored: true, .. }));
        let mut page = checking_updates();
        page.reduce(Event::Recovery(RecoveryCheck::Busy));
        assert_eq!(page.primary(), (Primary::Busy, false));
    }

    #[test]
    fn an_unusable_journal_offers_a_repair_instead_of_restore() {
        let mut page = checking_updates();
        page.reduce(stats());
        assert!(
            page.reduce(Event::Recovery(RecoveryCheck::Unusable))
                .is_empty()
        );
        page.reduce(Event::UpdateChecked(Some(offer())));
        assert_eq!(page.update, Update::JournalUnusable);
        assert_eq!(page.primary(), (Primary::RepairGame, true));
        assert_eq!(page.secondary(), (Secondary::PlayAnyway, true));
        assert_eq!(page.auto_launch(), AutoLaunch::Cancel);
        // Restore (the elevated recovery) is not offered for it: it would fail again.
        assert!(page.reduce(Event::RecoveryRequested).is_empty());
        // "Repair the game" is the repair flow (which sets the journal aside).
        assert_eq!(
            page.reduce(Event::RepairRequested),
            [Effect::StartUpdate { repair: true }]
        );
        assert!(matches!(
            page.update,
            Update::Downloading {
                offer: Offer { repair: true, .. },
                ..
            }
        ));
        // A repair that fails to download keeps a retry that repairs again.
        page.reduce(Event::UpdateFailed {
            message: "offline".into(),
            cancelled: false,
        });
        assert_eq!(
            page.reduce(Event::UpdateRequested),
            [Effect::StartUpdate { repair: true }]
        );
        // A journal that needs administrator rights still offers Restore.
        let mut elevated = checking_updates();
        elevated.reduce(Event::Recovery(RecoveryCheck::NeedsElevation));
        assert_eq!(elevated.primary(), (Primary::Restore, true));
    }

    #[test]
    fn a_held_update_lock_is_checked_again_until_it_is_free() {
        let mut page = checking_updates();
        page.reduce(stats());
        assert_eq!(
            page.reduce(Event::Recovery(RecoveryCheck::Busy)),
            [Effect::ScheduleBusyRecheck]
        );
        page.reduce(Event::UpdateChecked(None));
        assert_eq!(page.update, Update::OtherUpdateRunning);
        assert_eq!(page.primary(), (Primary::Busy, false));
        assert!(!page.can_play());
        // The timer: the check runs again (the recovery first).
        assert_eq!(page.reduce(Event::BusyRecheck), [Effect::CheckUpdates]);
        assert_eq!(page.update, Update::Checking);
        // Still held: wait again.
        assert_eq!(
            page.reduce(Event::Recovery(RecoveryCheck::Busy)),
            [Effect::ScheduleBusyRecheck]
        );
        page.reduce(Event::UpdateChecked(None));
        // While the game runs the timer only waits again.
        page.reduce(Event::GameRunning(true));
        assert_eq!(
            page.reduce(Event::BusyRecheck),
            [Effect::ScheduleBusyRecheck]
        );
        page.reduce(Event::GameRunning(false));
        page.reduce(Event::LauncherChecked(None));
        page.reduce(stats());
        assert_eq!(page.reduce(Event::BusyRecheck), [Effect::CheckUpdates]);
        // Free: the normal result.
        assert!(
            page.reduce(Event::Recovery(RecoveryCheck::Clean))
                .is_empty()
        );
        page.reduce(Event::UpdateChecked(None));
        assert_eq!(page.update, Update::UpToDate);
        assert_eq!(page.primary(), (Primary::Play, true));
        // A stray tick after that does nothing.
        assert!(page.reduce(Event::BusyRecheck).is_empty());
    }

    #[test]
    fn an_update_applied_by_the_launcher_itself_checks_again_without_closing() {
        let mut page = checking_updates();
        page.reduce(stats());
        page.reduce(Event::UpdateChecked(Some(offer())));
        page.reduce(Event::UpdateRequested);
        page.reduce(Event::UpdateProgress(Progress::Verifying));
        // No UAC prompt: installing here, never "exit for the helper".
        assert!(page.reduce(Event::InstallingHere).is_empty());
        assert_eq!(page.update, Update::Installing(Some(offer())));
        assert_eq!(page.primary(), (Primary::Busy, false));
        assert_eq!(page.secondary(), (Secondary::None, false));
        assert!(page.busy() && !page.can_play());
        // Nothing cancels the apply itself.
        assert!(page.reduce(Event::CancelRequested).is_empty());
        assert_eq!(
            page.reduce(Event::UpdateInstalled),
            [Effect::RefreshHome, Effect::CheckUpdates]
        );
        page.reduce(Event::Recovery(RecoveryCheck::Clean));
        page.reduce(Event::UpdateChecked(None));
        assert_eq!(page.update, Update::UpToDate);
        assert_eq!(page.primary(), (Primary::Play, true));
        // A failed in-process apply is reported like the helper's.
        let mut failed = checking_updates();
        failed.reduce(Event::UpdateChecked(Some(offer())));
        failed.reduce(Event::UpdateRequested);
        failed.reduce(Event::InstallingHere);
        failed.reduce(Event::LastUpdateFailed {
            message: "disk full".into(),
            restored: true,
        });
        assert!(matches!(
            failed.update,
            Update::Failed {
                stage: FailureStage::Install,
                restored: true,
                ..
            }
        ));
        assert_eq!(failed.primary(), (Primary::Retry, true));
        assert_eq!(
            failed.reduce(Event::UpdateRequested),
            [Effect::StartUpdate { repair: false }]
        );
        // A file needed administrator rights after all: the prompt, then the helper as before.
        let mut fallback = checking_updates();
        fallback.reduce(Event::UpdateChecked(Some(offer())));
        fallback.reduce(Event::UpdateRequested);
        fallback.reduce(Event::InstallingHere);
        fallback.reduce(Event::UpdateProgress(Progress::Downloading {
            received: 1,
            total: 2,
        }));
        assert_eq!(fallback.update, Update::Installing(Some(offer())));
        fallback.reduce(Event::UpdateProgress(Progress::WaitingForPermission));
        assert_eq!(fallback.update, Update::WaitingForPermission(offer()));
        assert_eq!(
            fallback.reduce(Event::HelperStarted),
            [Effect::ExitForHelper]
        );
        // A late step of an earlier attempt never turns another update's lock into this one.
        let mut other = checking_updates();
        other.reduce(Event::Recovery(RecoveryCheck::Busy));
        other.reduce(Event::InstallingHere);
        assert_eq!(other.update, Update::OtherUpdateRunning);
        assert!(other.reduce(Event::UpdateInstalled).is_empty());
    }

    /// The relaunch after "Update and play": entered, checks running.
    fn relaunched() -> MainPage {
        let mut page = MainPage::default();
        page.reduce(Event::Entered {
            game_running: false,
        });
        page.reduce(Event::LauncherChecked(None));
        page
    }

    #[test]
    fn auto_launch_waits_for_both_checks_then_plays() {
        let mut page = relaunched();
        assert_eq!(page.auto_launch(), AutoLaunch::Wait);
        // Only the network answered: the update check is still running.
        page.reduce(stats());
        assert_eq!(page.auto_launch(), AutoLaunch::Wait);
        // Only the update check answered: the network is still being checked.
        let mut other = relaunched();
        other.reduce(Event::UpdateChecked(None));
        assert_eq!(other.auto_launch(), AutoLaunch::Wait);
        // Both done and up to date: Play.
        page.reduce(Event::UpdateChecked(None));
        assert_eq!(page.auto_launch(), AutoLaunch::Launch);
        assert_eq!(page.primary(), (Primary::Play, true));
    }

    #[test]
    fn auto_launch_plays_offline_when_the_server_is_down() {
        let mut page = relaunched();
        page.reduce(Event::StatsFailed);
        page.reduce(Event::UpdateChecked(None));
        assert_eq!(page.primary(), (Primary::PlayOffline, true));
        assert_eq!(page.auto_launch(), AutoLaunch::Launch);
        // An unreachable update service never blocks Play, so it does not block this either.
        let mut down = relaunched();
        down.reduce(stats());
        down.reduce(Event::UpdateCheckFailed);
        assert_eq!(down.auto_launch(), AutoLaunch::Launch);
    }

    #[test]
    fn auto_launch_never_starts_over_a_problem() {
        // Another update is offered.
        let mut page = relaunched();
        page.reduce(stats());
        page.reduce(Event::UpdateChecked(Some(offer())));
        assert_eq!(page.auto_launch(), AutoLaunch::Cancel);
        // The previous helper's report said it failed (or a rollback was found).
        let mut failed = relaunched();
        failed.reduce(stats());
        failed.reduce(Event::LastUpdateFailed {
            message: "disk full".into(),
            restored: true,
        });
        failed.reduce(Event::UpdateChecked(None));
        assert_eq!(failed.auto_launch(), AutoLaunch::Cancel);
        let mut rolled = relaunched();
        rolled.reduce(stats());
        rolled.reduce(Event::Recovery(RecoveryCheck::RolledBack));
        rolled.reduce(Event::UpdateChecked(None));
        assert_eq!(rolled.auto_launch(), AutoLaunch::Cancel);
        // An interrupted update that needs the elevated restore.
        let mut interrupted = relaunched();
        interrupted.reduce(stats());
        interrupted.reduce(Event::Recovery(RecoveryCheck::NeedsElevation));
        interrupted.reduce(Event::UpdateChecked(None));
        assert_eq!(interrupted.auto_launch(), AutoLaunch::Cancel);
        // A helper still applying.
        let mut busy = relaunched();
        busy.reduce(stats());
        busy.reduce(Event::Recovery(RecoveryCheck::Busy));
        busy.reduce(Event::UpdateChecked(None));
        assert_eq!(busy.auto_launch(), AutoLaunch::Cancel);
        // The game is already running (started by hand meanwhile).
        let mut running = relaunched();
        running.reduce(stats());
        running.reduce(Event::UpdateChecked(None));
        running.reduce(Event::GameRunning(true));
        assert_eq!(running.auto_launch(), AutoLaunch::Cancel);
    }

    /// Launcher start with the EOS plugin missing: the Repair waits for the launcher and game
    /// checks and a running game, then starts once by itself.
    #[test]
    fn a_missing_plugin_repairs_once_the_checks_are_done() {
        let mut page = MainPage::default();
        assert!(page.reduce(Event::PluginRepairNeeded).is_empty());
        page.reduce(Event::Entered { game_running: true });
        assert!(page.plugin_repair_wanted, "kept across Entered");
        assert!(
            page.reduce(Event::GameRunning(false))
                .iter()
                .all(|e| !matches!(e, Effect::StartUpdate { .. }))
        );
        page.reduce(Event::LauncherChecked(None));
        assert_eq!(page.update, Update::Checking);
        assert_eq!(
            page.reduce(Event::UpdateChecked(None)),
            [Effect::StartUpdate { repair: true }]
        );
        assert!(!page.plugin_repair_wanted);
        // Only once.
        page.reduce(Event::UpdateFailed {
            message: String::new(),
            cancelled: true,
        });
        assert!(
            page.reduce(Event::RefreshTick)
                .iter()
                .all(|e| !matches!(e, Effect::StartUpdate { .. }))
        );
    }

    #[test]
    fn no_update_check_or_update_while_the_game_runs() {
        let mut page = MainPage::default();
        assert!(
            page.reduce(Event::Entered { game_running: true })
                .iter()
                .all(|e| *e != Effect::CheckUpdates && *e != Effect::CheckLauncher)
        );
        assert_eq!(page.update, Update::Idle);
        assert!(page.reduce(Event::RepairRequested).is_empty());
        assert_eq!(page.primary(), (Primary::Busy, false));
    }

    // ---- The launcher's own required update (LAUNCHER_LIFECYCLE §6) ---------------------------

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    /// Entered, online, with the launcher check still running.
    fn checking_launcher() -> MainPage {
        let mut page = MainPage::default();
        assert_eq!(
            page.reduce(Event::Entered {
                game_running: false
            }),
            [Effect::FetchStats, Effect::CheckLauncher]
        );
        page.reduce(stats());
        page
    }

    #[test]
    fn the_launcher_check_comes_before_the_game_update_check_and_play() {
        let mut page = checking_launcher();
        assert_eq!(page.launcher, LauncherUpdate::Checking);
        assert_eq!(page.update, Update::Idle);
        assert_eq!(page.primary(), (Primary::Play, false));
        assert!(!page.can_play());
        assert_eq!(page.auto_launch(), AutoLaunch::Wait);
        // Nothing else may start before the launcher is known to be current.
        assert!(page.reduce(Event::RepairRequested).is_empty());
        assert!(
            page.reduce(Event::RuntimeInstallRequested(RuntimeAction::Install))
                .is_empty()
        );
        // Up to date: now the game update check runs.
        assert_eq!(
            page.reduce(Event::LauncherChecked(None)),
            [Effect::CheckUpdates]
        );
        assert_eq!(page.launcher, LauncherUpdate::UpToDate);
        page.reduce(Event::UpdateChecked(None));
        assert_eq!(page.primary(), (Primary::Play, true));
    }

    #[test]
    fn a_newer_launcher_installs_itself_at_once_and_blocks_everything_else() {
        let mut page = checking_launcher();
        assert_eq!(
            page.reduce(Event::LauncherChecked(Some(v("1.0.14")))),
            [Effect::StartLauncherUpdate(v("1.0.14"))]
        );
        assert!(matches!(
            page.launcher,
            LauncherUpdate::Updating { version, stage: LauncherStage::Downloading { .. } }
                if version == v("1.0.14")
        ));
        // No skip: no Play, no game update check, no Repair, no runtime, no Options, no cancel.
        assert_eq!(page.primary(), (Primary::Play, false));
        assert_eq!(page.secondary(), (Secondary::None, false));
        assert!(page.busy() && !page.options_enabled() && !page.can_play());
        assert!(page.reduce(Event::UpdateRequested).is_empty());
        assert!(page.reduce(Event::RepairRequested).is_empty());
        assert!(
            page.reduce(Event::RuntimeInstallRequested(RuntimeAction::Install))
                .is_empty()
        );
        assert!(page.reduce(Event::CancelRequested).is_empty());
        assert_eq!(page.auto_launch(), AutoLaunch::Cancel);
        page.reduce(Event::LauncherProgress(Progress::Downloading {
            received: 5,
            total: 10,
        }));
        page.reduce(Event::LauncherProgress(Progress::Verifying));
        assert!(matches!(
            page.launcher,
            LauncherUpdate::Updating {
                stage: LauncherStage::Verifying,
                ..
            }
        ));
        // The replacing copy started: the launcher closes for it after the countdown.
        assert_eq!(
            page.reduce(Event::LauncherRestarting),
            [Effect::ScheduleRestartTick]
        );
        assert!(matches!(
            page.launcher,
            LauncherUpdate::Updating {
                stage: LauncherStage::Restarting { .. },
                ..
            }
        ));
        // Late progress cannot move it back.
        page.reduce(Event::LauncherProgress(Progress::Verifying));
        assert!(matches!(
            page.launcher,
            LauncherUpdate::Updating {
                stage: LauncherStage::Restarting { .. },
                ..
            }
        ));
    }

    /// S24: the launcher update shows in its banner only. Play stays the game's button and the
    /// line under it never offers a launcher step.
    #[test]
    fn the_launcher_update_never_takes_play_or_the_line_under_it() {
        let mut updating = checking_launcher();
        updating.reduce(Event::LauncherChecked(Some(v("1.0.14"))));
        assert_eq!(updating.primary(), (Primary::Play, false));
        assert_eq!(updating.secondary(), (Secondary::None, false));

        let mut waiting = checking_launcher();
        waiting.reduce(Event::GameRunning(true));
        waiting.reduce(Event::LauncherChecked(Some(v("1.0.14"))));
        waiting.reduce(Event::GameRunning(false));
        waiting.reduce(stats());
        assert_eq!(waiting.primary(), (Primary::Play, false));
        assert_eq!(waiting.secondary(), (Secondary::None, false));

        let mut failed = checking_launcher();
        failed.reduce(Event::LauncherChecked(Some(v("1.0.14"))));
        failed.reduce(Event::LauncherUpdateFailed {
            reason: FailureKind::Signature,
        });
        failed.reduce(Event::UpdateChecked(None));
        failed.reduce(stats());
        assert_eq!(failed.primary(), (Primary::Play, true));
        assert_eq!(failed.secondary(), (Secondary::None, false));
        failed.reduce(Event::StatsFailed);
        assert_eq!(failed.primary(), (Primary::PlayOffline, true));
        assert_eq!(failed.secondary(), (Secondary::None, false));
    }

    /// S24: the started replacing copy is followed by a short countdown, and Restart now closes
    /// the launcher at once. The launcher closes only once.
    #[test]
    fn the_restart_counts_down_and_restart_now_closes_at_once() {
        let restarting = || {
            let mut page = checking_launcher();
            page.reduce(Event::LauncherChecked(Some(v("1.0.14"))));
            assert_eq!(
                page.reduce(Event::LauncherRestarting),
                [Effect::ScheduleRestartTick]
            );
            page
        };
        let mut page = restarting();
        for left in (1..RESTART_COUNTDOWN).rev() {
            assert_eq!(
                page.reduce(Event::LauncherRestartTick),
                [Effect::ScheduleRestartTick]
            );
            assert_eq!(page.restart_countdown(), Some(left));
        }
        assert_eq!(
            page.reduce(Event::LauncherRestartTick),
            [Effect::ExitForHelper]
        );
        assert!(page.reduce(Event::LauncherRestartTick).is_empty());
        assert!(page.reduce(Event::LauncherRestartNow).is_empty());

        let mut page = restarting();
        assert_eq!(
            page.reduce(Event::LauncherRestartNow),
            [Effect::ExitForHelper]
        );
        assert!(page.reduce(Event::LauncherRestartTick).is_empty());
        assert!(page.reduce(Event::LauncherRestartNow).is_empty());
    }

    #[test]
    fn an_unreachable_or_invalid_release_service_does_not_block() {
        let mut page = checking_launcher();
        assert_eq!(
            page.reduce(Event::LauncherCheckFailed),
            [Effect::CheckUpdates]
        );
        assert_eq!(page.launcher, LauncherUpdate::Unavailable);
        page.reduce(Event::UpdateChecked(None));
        assert_eq!(page.primary(), (Primary::Play, true));
        // Fully offline: the game starts offline, as before.
        page.reduce(Event::StatsFailed);
        assert_eq!(page.primary(), (Primary::PlayOffline, true));
    }

    /// A failed launcher update never skips a pending game update: with one found, online play
    /// stays blocked (only offline while the server is unreachable). A failure from the previous
    /// run still lets the game check run, so the launcher knows.
    #[test]
    fn a_failed_launcher_update_does_not_skip_a_pending_game_update() {
        let mut page = checking_launcher();
        page.reduce(Event::LauncherChecked(Some(v("1.0.14"))));
        page.reduce(Event::LauncherUpdateFailed {
            reason: FailureKind::Signature,
        });
        page.reduce(Event::UpdateChecked(Some(offer())));
        page.reduce(stats());
        assert_eq!(page.launcher_action(), Some((LauncherAction::Retry, true)));
        assert_eq!(page.secondary(), (Secondary::None, false));
        assert!(!page.can_play());
        page.reduce(Event::StatsFailed);
        assert_eq!(page.primary(), (Primary::PlayOffline, true));
        assert!(page.can_play() && page.offline());

        // The previous run's failure: this run's check finds the same release, which is not
        // retried by itself, and the game check runs.
        let mut page = checking_launcher();
        page.reduce(Event::LastLauncherUpdateFailed {
            version: v("1.0.14"),
        });
        assert_eq!(
            page.reduce(Event::LauncherChecked(Some(v("1.0.14")))),
            [Effect::CheckUpdates]
        );
        page.reduce(Event::UpdateChecked(Some(offer())));
        page.reduce(stats());
        assert_eq!(page.secondary(), (Secondary::None, false));
        assert!(!page.can_play());
    }

    #[test]
    fn a_failed_launcher_update_offers_play_anyway() {
        let mut page = checking_launcher();
        page.reduce(Event::LauncherChecked(Some(v("1.0.14"))));
        // The game check still runs: whether a game update is pending decides Play.
        assert_eq!(
            page.reduce(Event::LauncherUpdateFailed {
                reason: FailureKind::Signature,
            }),
            [Effect::CheckUpdates]
        );
        assert_eq!(
            page.launcher,
            LauncherUpdate::Failed {
                version: v("1.0.14"),
                reason: FailureKind::Signature,
            }
        );
        page.reduce(Event::UpdateChecked(None));
        assert_eq!(page.launcher_action(), Some((LauncherAction::Retry, true)));
        assert!(!page.busy() && page.options_enabled());
        // Game updates and repairs still wait for a current launcher.
        assert!(page.reduce(Event::UpdateRequested).is_empty());
        assert!(page.reduce(Event::RepairRequested).is_empty());
        assert_eq!(page.auto_launch(), AutoLaunch::Cancel);
        // Online: Play starts the installed game online (no dead end).
        page.reduce(stats());
        assert_eq!(page.primary(), (Primary::Play, true));
        assert!(page.can_play() && !page.offline());
        // Server unreachable: the installed game starts offline.
        page.reduce(Event::StatsFailed);
        assert_eq!(page.primary(), (Primary::PlayOffline, true));
        assert_eq!(page.secondary(), (Secondary::None, false));
        assert!(page.can_play() && page.offline());
        page.reduce(stats());
        assert_eq!(page.primary(), (Primary::Play, true));
        // Retry reads the release again (it may not be known in this run), then installs it,
        // even though that version failed before.
        assert_eq!(
            page.reduce(Event::LauncherUpdateRequested),
            [Effect::CheckLauncher]
        );
        assert_eq!(
            page.reduce(Event::LauncherChecked(Some(v("1.0.14")))),
            [Effect::StartLauncherUpdate(v("1.0.14"))]
        );
    }

    #[test]
    fn nothing_starts_the_game_online_over_a_blocked_launcher() {
        // Every launch path (Play, the Retry of a launch error, Update and play) goes through
        // `can_play`: online it stays false while the launcher is being checked, updated or is
        // waiting. A failed launcher update is the exception (above).
        let mut failed = checking_launcher();
        failed.reduce(Event::LauncherChecked(Some(v("1.0.14"))));
        failed.reduce(Event::LauncherUpdateFailed {
            reason: FailureKind::Other,
        });
        let mut waiting = checking_launcher();
        waiting.reduce(Event::GameRunning(true));
        waiting.reduce(Event::LauncherChecked(Some(v("1.0.14"))));
        waiting.reduce(Event::GameRunning(false));
        waiting.reduce(stats());
        assert!(!waiting.can_play());
        // Offline, the installed game may start (without Easy Anti-Cheat).
        failed.reduce(Event::StatsFailed);
        assert!(failed.can_play() && failed.offline());
    }

    #[test]
    fn retry_after_a_failed_check_reads_the_release_again() {
        // The previous run failed for 1.0.14 and this run's check failed too: the release is
        // unknown here, so Retry must check again instead of failing at once.
        let mut page = checking_launcher();
        page.reduce(Event::LastLauncherUpdateFailed {
            version: v("1.0.14"),
        });
        // The game check still runs after the failed launcher update.
        assert_eq!(
            page.reduce(Event::LauncherCheckFailed),
            [Effect::CheckUpdates]
        );
        assert_eq!(page.launcher_action(), Some((LauncherAction::Retry, true)));
        assert_eq!(
            page.reduce(Event::LauncherUpdateRequested),
            [Effect::CheckLauncher]
        );
        // A second click while it checks does nothing.
        assert!(page.reduce(Event::LauncherUpdateRequested).is_empty());
        assert_eq!(
            page.reduce(Event::LauncherChecked(Some(v("1.0.14")))),
            [Effect::StartLauncherUpdate(v("1.0.14"))]
        );
        // A retry whose check fails again stays a retry, and the next check is automatic-only.
        let mut down = checking_launcher();
        down.reduce(Event::LastLauncherUpdateFailed {
            version: v("1.0.14"),
        });
        down.reduce(Event::LauncherCheckFailed);
        down.reduce(Event::LauncherUpdateRequested);
        assert!(down.reduce(Event::LauncherCheckFailed).is_empty());
        assert_eq!(down.launcher_action(), Some((LauncherAction::Retry, true)));
        down.reduce(Event::GameRunning(true));
        down.reduce(Event::GameRunning(false));
        assert!(
            down.reduce(Event::LauncherChecked(Some(v("1.0.14"))))
                .is_empty()
        );
    }

    #[test]
    fn a_version_that_failed_in_the_last_run_is_not_retried_automatically() {
        let mut page = checking_launcher();
        // The replacing copy reported a failure and started the old launcher again.
        assert!(
            page.reduce(Event::LastLauncherUpdateFailed {
                version: v("1.0.14"),
            })
            .is_empty()
        );
        // The same release is still offered: no loop, a Retry instead; the game check runs.
        assert_eq!(
            page.reduce(Event::LauncherChecked(Some(v("1.0.14")))),
            [Effect::CheckUpdates]
        );
        assert_eq!(page.launcher_action(), Some((LauncherAction::Retry, true)));
        // A newer release than the failed one starts by itself.
        let mut newer = checking_launcher();
        newer.reduce(Event::LastLauncherUpdateFailed {
            version: v("1.0.14"),
        });
        assert_eq!(
            newer.reduce(Event::LauncherChecked(Some(v("1.0.15")))),
            [Effect::StartLauncherUpdate(v("1.0.15"))]
        );
        // The failed release was withdrawn: nothing blocks any more.
        let mut withdrawn = checking_launcher();
        withdrawn.reduce(Event::LastLauncherUpdateFailed {
            version: v("1.0.14"),
        });
        assert_eq!(
            withdrawn.reduce(Event::LauncherChecked(None)),
            [Effect::CheckUpdates]
        );
    }

    #[test]
    fn a_launcher_update_found_while_the_game_runs_waits_for_its_exit() {
        let mut page = checking_launcher();
        page.reduce(Event::GameRunning(true));
        assert!(
            page.reduce(Event::LauncherChecked(Some(v("1.0.14"))))
                .is_empty()
        );
        assert_eq!(page.launcher, LauncherUpdate::Required(v("1.0.14")));
        assert_eq!(page.primary(), (Primary::Busy, false));
        // Game exit: check again (a newer release may exist by now), then update.
        let effects = page.reduce(Event::GameRunning(false));
        assert_eq!(
            effects,
            [
                Effect::RefreshHome,
                Effect::FetchStats,
                Effect::CheckLauncher
            ]
        );
        assert_eq!(page.launcher_action(), Some((LauncherAction::Update, true)));
        assert_eq!(
            page.reduce(Event::LauncherChecked(Some(v("1.0.14")))),
            [Effect::StartLauncherUpdate(v("1.0.14"))]
        );
    }

    #[test]
    fn the_game_exit_checks_the_launcher_before_the_game() {
        let mut page = entered();
        page.reduce(stats());
        page.reduce(Event::GameRunning(true));
        assert_eq!(
            page.reduce(Event::GameRunning(false)),
            [
                Effect::RefreshHome,
                Effect::FetchStats,
                Effect::CheckLauncher
            ]
        );
        assert_eq!(
            page.reduce(Event::LauncherChecked(None)),
            [Effect::CheckUpdates]
        );
    }

    #[test]
    fn another_game_does_not_see_the_zero_hour_update() {
        let mut page = entered();
        page.reduce(stats());
        page.reduce(Event::LauncherChecked(None));
        page.reduce(Event::UpdateChecked(Some(offer())));
        assert_eq!(page.primary(), (Primary::Update, true));
        assert_eq!(page.for_other_game().primary(), (Primary::Play, true));
    }

    #[test]
    fn a_new_game_folder_checks_again_and_holds_play() {
        let mut page = entered();
        page.reduce(stats());
        page.reduce(Event::LauncherChecked(None));
        page.reduce(Event::UpdateChecked(None));
        assert_eq!(page.primary(), (Primary::Play, true));
        assert_eq!(
            page.reduce(Event::GameFolderChanged),
            [Effect::CheckUpdates]
        );
        assert_eq!(page.update, Update::Checking);
        assert_eq!(page.primary(), (Primary::Play, false));
    }

    #[test]
    fn a_channel_change_checks_again() {
        let mut page = entered();
        page.reduce(stats());
        page.reduce(Event::LauncherChecked(None));
        page.reduce(Event::UpdateChecked(None));
        assert_eq!(page.update, Update::UpToDate);
        assert_eq!(page.reduce(Event::ChannelChanged), [Effect::CheckUpdates]);
        assert_eq!(page.update, Update::Checking);
        assert_eq!(page.primary(), (Primary::Play, false));
        // During a check: one more check once it ends, with the new channel.
        assert!(page.reduce(Event::ChannelChanged).is_empty());
        assert_eq!(
            page.reduce(Event::UpdateCheckInvalid {
                message: "not verified".into(),
            }),
            [Effect::CheckUpdates]
        );
        assert_eq!(page.update, Update::Checking);
        assert!(page.check_in_flight);
        page.reduce(Event::UpdateChecked(None));
        assert_eq!(page.update, Update::UpToDate);
        // Never while the game runs or an update runs.
        page.reduce(Event::GameRunning(true));
        assert!(page.reduce(Event::ChannelChanged).is_empty());
    }

    #[test]
    fn the_launcher_is_never_replaced_while_the_game_runs() {
        let mut page = checking_launcher();
        page.reduce(Event::LauncherChecked(Some(v("1.0.14"))));
        page.reduce(Event::LauncherUpdateFailed {
            reason: FailureKind::Other,
        });
        page.reduce(Event::GameRunning(true));
        assert!(page.reduce(Event::LauncherUpdateRequested).is_empty());
        assert_eq!(page.primary(), (Primary::Busy, false));
    }

    // ---- Visual C++ runtime -----------------------------------------------------------------

    use crate::vcruntime::{RuntimeAction, RuntimeStatus, RuntimeVersion};

    fn present() -> RuntimeStatus {
        RuntimeStatus::Present {
            version: RuntimeVersion::new(14, 51, 36247),
        }
    }

    fn outdated() -> RuntimeStatus {
        RuntimeStatus::Outdated {
            version: RuntimeVersion::new(14, 30, 1),
        }
    }

    /// A page that finished its checks, online and up to date, with the runtime result applied.
    fn with_runtime(status: RuntimeStatus) -> MainPage {
        let mut page = entered();
        page.reduce(stats());
        page.reduce(Event::RuntimeChecked(status));
        page
    }

    #[test]
    fn a_present_runtime_leaves_play_alone() {
        for status in [None, Some(present())] {
            let mut page = entered();
            page.reduce(stats());
            if let Some(status) = status {
                page.reduce(Event::RuntimeChecked(status));
            }
            assert_eq!(page.primary(), (Primary::Play, true));
            assert_eq!(page.secondary(), (Secondary::None, false));
            assert!(!page.runtime_needed());
        }
    }

    #[test]
    fn a_missing_or_outdated_runtime_is_offered_before_play() {
        for status in [RuntimeStatus::Missing, outdated()] {
            let page = with_runtime(status);
            assert_eq!(page.primary(), (Primary::InstallRuntime, true));
            // The way around it: the same pattern as the interrupted update.
            assert_eq!(page.secondary(), (Secondary::PlayAnyway, true));
            assert!(page.runtime_needed());
            assert!(page.can_play());
            assert!(page.options_enabled());
        }
        assert_eq!(
            with_runtime(outdated()).runtime,
            RuntimeState::Needed {
                outdated: true,
                failure: None
            }
        );
    }

    #[test]
    fn the_runtime_offer_waits_for_the_update_check_and_does_not_hide_an_update() {
        // While the update check runs, Play stays disabled as before.
        let mut checking = MainPage::default();
        checking.reduce(Event::Entered {
            game_running: false,
        });
        checking.reduce(Event::LauncherChecked(None));
        checking.reduce(Event::RuntimeChecked(RuntimeStatus::Missing));
        assert_eq!(checking.primary(), (Primary::Play, false));
        // An available update comes first; it stages the runtime.
        let mut page = entered();
        page.reduce(stats());
        page.reduce(Event::RuntimeChecked(RuntimeStatus::Missing));
        page.reduce(Event::UpdateChecked(Some(offer())));
        assert_eq!(page.primary(), (Primary::Update, true));
        assert_eq!(page.secondary(), (Secondary::None, false));
        assert!(page.runtime_needed());
        // The update service being down does not hide the runtime.
        let mut down = MainPage::default();
        down.reduce(Event::Entered {
            game_running: false,
        });
        down.reduce(Event::LauncherChecked(None));
        down.reduce(stats());
        down.reduce(Event::UpdateCheckFailed);
        down.reduce(Event::RuntimeChecked(RuntimeStatus::Missing));
        assert_eq!(down.primary(), (Primary::InstallRuntime, true));
    }

    #[test]
    fn nothing_is_installed_without_a_request() {
        let mut page = entered();
        // Detecting a missing runtime only changes what is offered: no effect.
        assert!(
            page.reduce(Event::RuntimeChecked(RuntimeStatus::Missing))
                .is_empty()
        );
        assert!(page.reduce(Event::RefreshTick).len() <= 1);
        assert!(matches!(page.runtime, RuntimeState::Needed { .. }));
    }

    #[test]
    fn the_request_starts_one_installation_and_blocks_the_rest() {
        let mut page = with_runtime(RuntimeStatus::Missing);
        assert_eq!(
            page.reduce(Event::RuntimeInstallRequested(RuntimeAction::Install)),
            [Effect::StartRuntimeInstall(RuntimeAction::Install)]
        );
        assert!(page.runtime.installing() && page.busy());
        assert_eq!(page.primary(), (Primary::Busy, false));
        assert!(!page.can_play());
        assert!(!page.options_enabled());
        // A second click, an update and a repair do nothing meanwhile.
        assert!(
            page.reduce(Event::RuntimeInstallRequested(RuntimeAction::Install))
                .is_empty()
        );
        assert!(page.reduce(Event::UpdateRequested).is_empty());
        assert!(page.reduce(Event::RepairRequested).is_empty());
        // Download and verification can be cancelled, the prompt and the helper cannot.
        assert_eq!(page.secondary(), (Secondary::Cancel, true));
        assert_eq!(page.reduce(Event::CancelRequested), [Effect::CancelUpdate]);
        page.reduce(Event::RuntimeProgress(Progress::Downloading {
            received: 5,
            total: 10,
        }));
        assert_eq!(
            page.runtime,
            RuntimeState::Installing {
                stage: RuntimeStage::Downloading {
                    received: 5,
                    total: 10
                },
                action: RuntimeAction::Install,
                outdated: false,
            }
        );
        page.reduce(Event::RuntimeProgress(Progress::WaitingForPermission));
        assert_eq!(page.secondary(), (Secondary::None, false));
        assert!(page.reduce(Event::CancelRequested).is_empty());
        // A registry read during the installation does not change the state.
        assert!(
            page.reduce(Event::RuntimeChecked(RuntimeStatus::Missing))
                .is_empty()
        );
        assert!(page.runtime.installing());
        assert_eq!(
            page.reduce(Event::RuntimeHelperStarted),
            [Effect::ExitForHelper]
        );
        assert!(matches!(
            page.runtime,
            RuntimeState::Installing {
                stage: RuntimeStage::Applying,
                ..
            }
        ));
        // Late progress cannot move it back.
        page.reduce(Event::RuntimeProgress(Progress::Verifying));
        assert!(matches!(
            page.runtime,
            RuntimeState::Installing {
                stage: RuntimeStage::Applying,
                ..
            }
        ));
    }

    #[test]
    fn a_failure_offers_the_runtime_again_with_the_reason() {
        let mut page = with_runtime(outdated());
        page.reduce(Event::RuntimeInstallRequested(RuntimeAction::Install));
        page.reduce(Event::RuntimeInstallFailed {
            message: "The game runtime could not be downloaded.".into(),
            cancelled: false,
        });
        assert_eq!(
            page.runtime,
            RuntimeState::Needed {
                outdated: true,
                failure: Some("The game runtime could not be downloaded.".into())
            }
        );
        assert_eq!(page.primary(), (Primary::InstallRuntime, true));
        // A registry read keeps the reason; a later success clears everything.
        page.reduce(Event::RuntimeChecked(outdated()));
        assert!(matches!(
            page.runtime,
            RuntimeState::Needed {
                failure: Some(_),
                ..
            }
        ));
        page.reduce(Event::RuntimeChecked(present()));
        assert_eq!(page.runtime, RuntimeState::Ready);
        assert_eq!(page.primary(), (Primary::Play, true));
    }

    #[test]
    fn declining_the_prompt_or_cancelling_is_no_error() {
        let mut page = with_runtime(RuntimeStatus::Missing);
        page.reduce(Event::RuntimeInstallRequested(RuntimeAction::Install));
        page.reduce(Event::RuntimeInstallFailed {
            message: String::new(),
            cancelled: true,
        });
        assert_eq!(
            page.runtime,
            RuntimeState::Needed {
                outdated: false,
                failure: None
            }
        );
        assert_eq!(page.primary(), (Primary::InstallRuntime, true));
    }

    #[test]
    fn a_repair_of_a_present_runtime_returns_to_ready() {
        let mut page = with_runtime(present());
        assert_eq!(
            page.reduce(Event::RuntimeInstallRequested(RuntimeAction::Repair)),
            [Effect::StartRuntimeInstall(RuntimeAction::Repair)]
        );
        page.reduce(Event::RuntimeInstallFailed {
            message: "x".into(),
            cancelled: false,
        });
        assert_eq!(page.runtime, RuntimeState::Ready);
        assert_eq!(page.primary(), (Primary::Play, true));
    }

    #[test]
    fn the_previous_runs_failure_attaches_to_a_missing_runtime_only() {
        let mut page = with_runtime(RuntimeStatus::Missing);
        page.reduce(Event::LastRuntimeFailed {
            message: "failed".into(),
        });
        assert!(matches!(
            page.runtime,
            RuntimeState::Needed {
                failure: Some(_),
                ..
            }
        ));
        // The runtime is there now (for example after a manual install): nothing to show.
        let mut ready = with_runtime(present());
        ready.reduce(Event::LastRuntimeFailed {
            message: "failed".into(),
        });
        assert_eq!(ready.runtime, RuntimeState::Ready);
    }

    #[test]
    fn the_runtime_is_never_installed_while_the_game_runs() {
        let mut page = with_runtime(RuntimeStatus::Missing);
        page.reduce(Event::GameRunning(true));
        assert!(
            page.reduce(Event::RuntimeInstallRequested(RuntimeAction::Install))
                .is_empty()
        );
        assert!(!page.runtime.installing());
        assert_eq!(page.primary(), (Primary::Busy, false));
    }

    #[test]
    fn update_and_play_never_starts_the_game_over_a_missing_runtime() {
        let mut page = with_runtime(RuntimeStatus::Missing);
        assert_eq!(page.auto_launch(), AutoLaunch::Cancel);
        page.reduce(Event::RuntimeChecked(present()));
        assert_eq!(page.auto_launch(), AutoLaunch::Launch);
    }

    #[test]
    fn entering_the_home_forgets_the_runtime_until_it_is_read_again() {
        let mut page = with_runtime(RuntimeStatus::Missing);
        page.reduce(Event::Entered {
            game_running: false,
        });
        assert_eq!(page.runtime, RuntimeState::Unknown);
    }

    #[test]
    fn failed_checks_run_again_when_the_network_returns() {
        let mut page = MainPage::default();
        page.reduce(Event::Entered {
            game_running: false,
        });
        page.reduce(Event::StatsFailed);
        assert_eq!(
            page.reduce(Event::LauncherCheckFailed),
            [Effect::CheckUpdates]
        );
        page.reduce(Event::UpdateCheckFailed);
        assert_eq!(page.launcher, LauncherUpdate::Unavailable);
        assert_eq!(page.update, Update::ServiceUnavailable);
        // Online again: the launcher check runs first, the game check follows it.
        assert_eq!(page.reduce(stats()), [Effect::CheckLauncher]);
        assert_eq!(page.primary(), (Primary::Play, false));
        assert_eq!(
            page.reduce(Event::LauncherChecked(None)),
            [Effect::CheckUpdates]
        );
        // Only the game check failed: it alone runs again.
        page.reduce(Event::UpdateCheckFailed);
        page.reduce(Event::StatsFailed);
        assert_eq!(page.reduce(stats()), [Effect::CheckUpdates]);
        assert_eq!(page.update, Update::Checking);
        page.reduce(Event::UpdateChecked(None));
        // Staying online starts nothing.
        assert!(page.reduce(stats()).is_empty());
    }

    #[test]
    fn another_game_does_not_wait_for_the_zero_hour_check() {
        let mut page = MainPage::default();
        page.reduce(Event::Entered {
            game_running: false,
        });
        page.reduce(stats());
        page.reduce(Event::LauncherChecked(None));
        assert_eq!(page.update, Update::Checking);
        assert_eq!(page.primary(), (Primary::Play, false));
        assert_eq!(page.for_other_game().primary(), (Primary::Play, true));
    }

    #[test]
    fn a_client_update_answer_is_kept_only_for_its_game_and_channel() {
        use crate::{detect::Game, settings::json::Channel};
        let mut check = ClientUpdateCheck::default();
        let first = check.start();
        let second = check.start();
        // A late answer of an earlier check is dropped.
        check.finish(first, Game::ZeroHour, Channel::Test, Ok(Some("old")));
        assert_eq!(check.get(Game::ZeroHour, Channel::Test), None);
        check.finish(second, Game::ZeroHour, Channel::Test, Ok(Some("new")));
        assert_eq!(check.get(Game::ZeroHour, Channel::Test), Some(&"new"));
        assert_eq!(check.get(Game::ZeroHour, Channel::Live), None);
        assert_eq!(check.get(Game::Generals, Channel::Test), None);
        // A channel switch clears it and drops the answer still on its way.
        let pending = check.start();
        check.clear();
        assert_eq!(check.get(Game::ZeroHour, Channel::Test), None);
        check.finish(pending, Game::ZeroHour, Channel::Test, Ok(Some("late")));
        assert_eq!(check.get(Game::ZeroHour, Channel::Test), None);
    }

    #[test]
    fn a_play_click_during_a_client_check_waits_for_it() {
        use crate::{detect::Game, settings::json::Channel};
        let (game, channel) = (Game::ZeroHour, Channel::Live);
        let mut check = ClientUpdateCheck::default();
        // No check runs: the click starts the game at once.
        assert!(!check.press_play());
        let first = check.start();
        assert!(check.checking());
        assert!(check.press_play());
        assert!(check.waiting());
        // Nothing found: the waiting click starts the game.
        check.finish(first, game, channel, Ok(None::<&str>));
        assert_eq!(check.next(game, channel, true, true), ClientNext::Launch);
        assert!(!check.waiting());
        assert_eq!(check.next(game, channel, true, true), ClientNext::Nothing);
        // An update found with auto-update on installs first, then the game starts.
        let second = check.start();
        assert!(check.press_play());
        check.finish(second, game, channel, Ok(Some("new")));
        assert_eq!(
            check.next(game, channel, true, true),
            ClientNext::Install { then_play: true }
        );
        // With auto-update off the waiting click starts the installed game.
        let third = check.start();
        assert!(check.press_play());
        check.finish(third, game, channel, Ok(Some("new")));
        assert_eq!(check.next(game, channel, false, true), ClientNext::Launch);
        // No click: a found update installs by itself only when an install may start.
        assert_eq!(
            check.next(game, channel, true, true),
            ClientNext::Install { then_play: false }
        );
        assert_eq!(check.next(game, channel, true, false), ClientNext::Nothing);
        assert_eq!(check.next(game, channel, false, true), ClientNext::Nothing);
        // The time budget runs out: the click starts the game without the answer.
        check.start();
        assert!(check.press_play());
        assert_eq!(check.next(game, channel, true, true), ClientNext::Nothing);
        assert!(check.give_up_waiting());
        assert!(!check.give_up_waiting());
    }

    #[test]
    fn a_channel_that_needs_a_newer_launcher_blocks_online_play_until_a_check_answers() {
        use crate::{detect::Game, settings::json::Channel};
        let (game, channel) = (Game::ZeroHour, Channel::Live);
        let mut check = ClientUpdateCheck::default();
        let first = check.start();
        check.finish(first, game, channel, Ok(Some("new")));
        let second = check.start();
        assert!(check.press_play());
        check.finish(second, game, channel, Err(CheckFailure::NewerLauncher));
        assert!(check.newer_launcher(game, channel));
        assert!(!check.newer_launcher(Game::Generals, channel));
        assert!(!check.newer_launcher(game, Channel::Test));
        // It is no failed check, and the release found before cannot be installed.
        assert!(!check.failed());
        assert_eq!(check.get(game, channel), None);
        // The click that waited starts the game, which then starts offline (S29).
        assert_eq!(check.next(game, channel, true, true), ClientNext::Launch);
        assert!(!check.waiting());
        let third = check.start();
        check.finish(third, game, channel, Ok(None));
        assert!(!check.newer_launcher(game, channel));
        let fourth = check.start();
        check.finish(fourth, game, channel, Err(CheckFailure::NewerLauncher));
        check.clear();
        assert!(!check.newer_launcher(game, channel));
    }

    #[test]
    fn a_failed_client_check_is_shown_until_the_next_one_answers() {
        use crate::{detect::Game, settings::json::Channel};
        let (game, channel) = (Game::ZeroHour, Channel::Test);
        let mut check = ClientUpdateCheck::default();
        let first = check.start();
        check.finish(first, game, channel, Ok(Some("new")));
        let second = check.start();
        check.finish(second, game, channel, Err(CheckFailure::Failed));
        assert!(check.failed());
        assert!(!check.checking());
        // The update found before stays offered.
        assert_eq!(check.get(game, channel), Some(&"new"));
        let third = check.start();
        check.finish(third, game, channel, Ok(None));
        assert!(!check.failed());
        assert_eq!(check.get(game, channel), None);
        let fourth = check.start();
        check.finish(fourth, game, channel, Err(CheckFailure::Failed));
        check.clear();
        assert!(!check.failed());
    }
}
