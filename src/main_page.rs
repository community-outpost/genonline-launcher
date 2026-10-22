//! Launcher home state machine for the network and game-process part of porting spec section 13:
//! `_isGameRunning`, `_networkAvailable`, `_statsRefreshInProgress` and the initial loading
//! state. `reduce` is pure; the caller performs the returned `Effect`s (spawning the stats
//! request, refreshing the installation facts) and feeds results back as `Event`s.
//!
//! Not part of this reducer yet (later phases): locate-game, update available, repair, updating.

use crate::api::BasicStats;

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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Run `StatsClient::get_stats` in the background.
    FetchStats,
    /// Re-read the executable, Community Patch and anti-cheat facts (after the game exits).
    RefreshHome,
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

    /// Play is disabled while the game runs and during the network check (spec 13.2: the
    /// primary button starts disabled), so a launch never races the first result.
    pub fn can_play(&self) -> bool {
        !self.game_running && self.network != Network::Checking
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
                // Game running: the stats load is not started (spec 13.3).
                self.start_fetch(&mut effects);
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
                    // Game exit: back to "checking network", refresh the facts and the stats.
                    self.network = Network::Checking;
                    effects.push(Effect::RefreshHome);
                    self.start_fetch(&mut effects);
                }
            }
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
            [Effect::FetchStats]
        );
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
        assert_eq!(effects, [Effect::RefreshHome, Effect::FetchStats]);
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
            [Effect::RefreshHome, Effect::FetchStats]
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
        assert_eq!(effects, [Effect::RefreshHome]);
    }
}
