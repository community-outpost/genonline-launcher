//! Launcher home state machine (porting spec section 13): `_isGameRunning`, `_networkAvailable`,
//! `_statsRefreshInProgress`, the initial loading state, and the update states
//! (`_gameUpdateCheckInProgress`, `_availableUpdate`, `_updateInProgress`). `reduce` is pure; the
//! caller performs the returned `Effect`s (stats request, update check, download, helper start,
//! fact refresh) and feeds results back as `Event`s.
//!
//! Not part of this reducer: locate-game (setup handles a missing game). The Community Patch
//! "repair recommended" state is a play-bar fact and a Content tab notice, not a page state (see
//! `version::community_patch_repair_recommended`).

use crate::{api::BasicStats, updater::Progress};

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
    /// The helper is applying (started by this launcher, or found holding the update lock).
    Applying(Option<Offer>),
    /// The last attempt failed. `restored`: the installation is exactly as before.
    Failed {
        offer: Option<Offer>,
        message: String,
        stage: FailureStage,
        restored: bool,
    },
    /// An interrupted update left a journal that needs administrator rights to undo.
    RecoveryNeeded,
}

impl Update {
    /// `_updateInProgress`: download through apply.
    pub fn in_progress(&self) -> bool {
        matches!(
            self,
            Self::Downloading { .. }
                | Self::Verifying(_)
                | Self::WaitingForPermission(_)
                | Self::Applying(_)
        )
    }

    pub fn offer(&self) -> Option<&Offer> {
        match self {
            Self::Available(offer)
            | Self::Downloading { offer, .. }
            | Self::Verifying(offer)
            | Self::WaitingForPermission(offer) => Some(offer),
            Self::Applying(offer) | Self::Failed { offer, .. } => offer.as_ref(),
            _ => None,
        }
    }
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

/// What the primary button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primary {
    Play,
    PlayOffline,
    /// "Update and play".
    Update,
    /// "Retry update".
    Retry,
    /// "Restore installation".
    Restore,
    /// Disabled while something runs (game, check, download, install).
    Busy,
}

/// The quiet link under the primary button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Secondary {
    None,
    PlayWithoutUpdating,
    Cancel,
    PlayAnyway,
}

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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MainPage {
    pub network: Network,
    pub game_running: bool,
    /// `_statsRefreshInProgress`.
    pub stats_in_flight: bool,
    /// The last successful stats, cleared on failure so the counters are hidden.
    pub stats: Option<BasicStats>,
    /// Protocol label of the last success, for diagnostics.
    pub protocol_label: Option<String>,
    pub latency_ms: Option<u32>,
    pub update: Update,
    /// `_gameUpdateCheckInProgress`.
    pub check_in_flight: bool,
    /// The "What's new" link (spec 4.4).
    pub patch_notes: Option<PatchNotes>,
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
    /// A 1 s process poll result.
    GameRunning(bool),
    /// The update check finished: `Some` when an update is required.
    UpdateChecked(Option<Offer>),
    /// The manifest could not be loaded.
    UpdateCheckFailed,
    /// "Update and play" or "Retry update".
    UpdateRequested,
    /// Options > Troubleshooting > Repair installation (spec 4.6).
    RepairRequested,
    UpdateProgress(Progress),
    /// The helper was started; the launcher exits so it can apply.
    HelperStarted,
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
    CancelUpdate,
    /// The helper is running: close the launcher (`Application.Current.Shutdown()`).
    ExitForHelper,
    /// Start the elevated helper in recovery mode.
    StartRecovery,
}

impl Default for MainPage {
    fn default() -> Self {
        Self {
            network: Network::Checking,
            game_running: false,
            stats_in_flight: false,
            stats: None,
            protocol_label: None,
            latency_ms: None,
            update: Update::Idle,
            check_in_flight: false,
            patch_notes: None,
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

    /// `!_networkAvailable`: Play then launches offline (no Easy Anti-Cheat).
    pub fn offline(&self) -> bool {
        self.network != Network::Online
    }

    /// Launching is disabled while the game runs, during the network check (spec 13.2: the
    /// primary button starts disabled, so a launch never races the first result) and while an
    /// update is being installed.
    pub fn can_play(&self) -> bool {
        !self.game_running && self.network != Network::Checking && !self.update.in_progress()
    }

    /// The primary button and whether it is enabled (spec 13.5 "Primary button").
    pub fn primary(&self) -> (Primary, bool) {
        if self.game_running {
            return (Primary::Busy, false);
        }
        match &self.update {
            Update::Available(_) => (Primary::Update, true),
            Update::Failed { .. } => (Primary::Retry, true),
            Update::RecoveryNeeded => (Primary::Restore, true),
            // `UpdatePlayButtonAvailability`: Play waits for the update check.
            Update::Checking => (Primary::Play, false),
            update if update.in_progress() => (Primary::Busy, false),
            _ if self.network == Network::Unavailable => (Primary::PlayOffline, true),
            _ => (Primary::Play, self.can_play()),
        }
    }

    /// The link under the primary button and whether it can be clicked.
    pub fn secondary(&self) -> (Secondary, bool) {
        if self.game_running {
            return (Secondary::None, false);
        }
        match &self.update {
            Update::Available(_) | Update::Failed { .. } => {
                (Secondary::PlayWithoutUpdating, self.can_play())
            }
            Update::Downloading { .. } | Update::Verifying(_) => (Secondary::Cancel, true),
            Update::RecoveryNeeded => (Secondary::PlayAnyway, self.can_play()),
            _ => (Secondary::None, false),
        }
    }

    /// The Options button is off while the game runs or an update is being installed.
    pub fn options_enabled(&self) -> bool {
        !self.game_running && !self.update.in_progress()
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
            || matches!(self.update, Update::Idle | Update::Checking)
            || self.network == Network::Checking;
        if checking {
            return AutoLaunch::Wait;
        }
        match self.primary() {
            (Primary::Play | Primary::PlayOffline, true) => AutoLaunch::Launch,
            _ => AutoLaunch::Cancel,
        }
    }

    fn start_check(&mut self, effects: &mut Vec<Effect>) {
        if self.check_in_flight || self.game_running || self.update.in_progress() {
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

    fn start_update(&mut self, offer: Offer, effects: &mut Vec<Effect>) {
        let repair = offer.repair;
        self.update = Update::Downloading {
            offer,
            received: 0,
            total: 0,
        };
        effects.push(Effect::StartUpdate { repair });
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
                *self = Self::default();
                self.game_running = game_running;
                // Game running: neither the stats load nor the update check starts (spec 13.3).
                self.start_fetch(&mut effects);
                self.start_check(&mut effects);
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
                self.network = Network::Online;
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
            Event::GameRunning(running) => {
                if running == self.game_running {
                    return effects;
                }
                self.game_running = running;
                if !running {
                    // Game exit: back to "checking network", refresh the facts, the stats and
                    // the update check (`RefreshAfterGameExitAsync`).
                    self.network = Network::Checking;
                    effects.push(Effect::RefreshHome);
                    self.start_fetch(&mut effects);
                    self.start_check(&mut effects);
                }
            }
            Event::UpdateChecked(offer) => {
                self.check_in_flight = false;
                match (&mut self.update, offer) {
                    // Keep showing a failure (with its retry) or a pending recovery.
                    (Update::Failed { offer: slot, .. }, offer) => *slot = offer,
                    (Update::RecoveryNeeded, _) => {}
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
            Event::UpdateRequested => {
                if self.game_running || self.update.in_progress() {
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
                if !self.game_running && !self.update.in_progress() {
                    self.start_update(Offer::repair(), &mut effects);
                }
            }
            Event::UpdateProgress(progress) => {
                if !self.update.in_progress() || matches!(self.update, Update::Applying(_)) {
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
                if matches!(
                    self.update,
                    Update::Downloading { .. } | Update::Verifying(_)
                ) {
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
                RecoveryCheck::Busy => self.update = Update::Applying(None),
                RecoveryCheck::NeedsElevation => self.update = Update::RecoveryNeeded,
            },
            Event::RecoveryRequested => {
                if self.update == Update::RecoveryNeeded && !self.game_running {
                    self.update = Update::Applying(None);
                    effects.push(Effect::StartRecovery);
                }
            }
            Event::PatchNotes(notes) => self.patch_notes = notes,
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
            [Effect::FetchStats, Effect::CheckUpdates]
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
                Effect::CheckUpdates
            ]
        );
        assert_eq!(page.view(), View::Checking);
        assert!(!page.can_play());
        // Repeating the same poll result does nothing.
        assert!(page.reduce(Event::GameRunning(false)).is_empty());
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
                Effect::CheckUpdates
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
        assert_eq!(effects, [Effect::RefreshHome, Effect::CheckUpdates]);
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
        assert_eq!(page.secondary(), (Secondary::PlayWithoutUpdating, true));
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
        assert_eq!(page.secondary(), (Secondary::PlayWithoutUpdating, true));
        assert_eq!(
            page.reduce(Event::UpdateRequested),
            [Effect::StartUpdate { repair: false }]
        );
    }

    #[test]
    fn a_rolled_back_update_from_the_last_run_stays_visible() {
        let mut page = MainPage::default();
        page.reduce(Event::Entered {
            game_running: false,
        });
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

    /// The relaunch after "Update and play": entered, checks running.
    fn relaunched() -> MainPage {
        let mut page = MainPage::default();
        page.reduce(Event::Entered {
            game_running: false,
        });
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

    #[test]
    fn no_update_check_or_update_while_the_game_runs() {
        let mut page = MainPage::default();
        assert!(
            page.reduce(Event::Entered { game_running: true })
                .iter()
                .all(|e| *e != Effect::CheckUpdates)
        );
        assert_eq!(page.update, Update::Idle);
        assert!(page.reduce(Event::RepairRequested).is_empty());
        assert_eq!(page.primary(), (Primary::Busy, false));
    }
}
