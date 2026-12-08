//! Launcher home state machine: the running game, the network, the stats
//! refresh, the initial loading state and the runtime and launcher update states. `reduce` is
//! pure. The caller performs the returned `Effect`s (stats request, download, helper start, fact
//! refresh) and feeds results back as `Event`s.
//!
//! Not part of this reducer: locate-game (setup handles a missing game). The Community Patch
//! "repair recommended" state is a status-list row, a home notice and a Content tab notice, not a
//! page state (see `version::community_patch_repair_recommended`).

mod client_check;
mod event;
mod launcher_update;
mod reduce;
mod runtime;
#[cfg(test)]
mod tests;
mod view;

pub use client_check::{CheckFailure, ClientNext, ClientUpdateCheck};
pub use event::{Effect, Event};
pub use launcher_update::{LauncherAction, LauncherStage, LauncherUpdate, RESTART_COUNTDOWN};
pub use runtime::{RuntimeStage, RuntimeState};
pub use view::{AutoLaunch, Network, Primary, Secondary, View};

use crate::{game::launch::RetailGame, online::api::BasicStats};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MainPage {
    pub network: Network,
    /// A client or a retail game runs: every setting, install, update and Play waits.
    pub game_running: bool,
    /// The last client poll found a Generals Online client.
    pub client_running: bool,
    /// The last poll found a retail game, which Stop never ends.
    pub retail: Option<RetailGame>,
    pub stats_in_flight: bool,
    /// The last successful stats, cleared on failure so the counters are hidden.
    pub stats: Option<BasicStats>,
    /// Protocol label of the last success, for diagnostics.
    pub protocol_label: Option<String>,
    pub latency_ms: Option<u32>,
    pub runtime: RuntimeState,
    pub launcher: LauncherUpdate,
    pub launcher_check_in_flight: bool,
    /// A Retry click makes the next launcher check install the failed release, which a plain check never retries.
    pub launcher_retry_requested: bool,
    /// Easy Anti-Cheat or EOS P2P needs the EOS plugin, which a Repair starts for as soon as the checks are done and nothing runs.
    pub plugin_repair_wanted: bool,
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
            runtime: RuntimeState::Unknown,
            launcher: LauncherUpdate::Idle,
            launcher_check_in_flight: false,
            launcher_retry_requested: false,
            plugin_repair_wanted: false,
        }
    }
}
