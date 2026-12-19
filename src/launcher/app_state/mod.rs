//! Application state: the setup flow, the persisted setup
//! outcome, the launcher home model and the game monitor shared with the UI.
//!
//! This module has no UI dependency. `main.rs` maps it onto the Slint `App` properties.

mod agreement;
mod choices;
mod client_folder;
mod finish;
mod fixes;
mod home;
mod launcher_state;
mod monitor;
mod session;
mod startup;
mod steam_download;
mod ui_state;
mod validation;

#[cfg(test)]
mod test_support;

pub use crate::game::detect::Game;
pub use agreement::{AGREEMENT_VERSION, agreement_text, record_agreement};
pub use choices::{
    AntiCheat, FolderSource, GENERALS_ENABLED, GameSetup, ReadyChoices, ReadyItem, ReadyStep,
    SETUP_GAMES, SetupChoice,
};
pub use client_folder::{anticheat_folder, repair_view};
pub use finish::{finish_setup, relink_folder, save_retail_folder};
pub use fixes::{
    CommonFixes, FixProbe, IniFix, SystemFixProbe, find_common_fixes, retail_reference,
};
pub use home::{Home, gather_home};
pub use launcher_state::LauncherState;
pub use monitor::GameMonitor;
pub use session::{Session, Stage};
pub use startup::{
    initial_session, initial_session_for, move_launcher_json, setup_completed, startup_retirement,
    without_install,
};
pub use steam_download::{SteamDownload, SteamFailure, SteamStep};
pub use ui_state::{FolderLinks, UiState, load_ui_state, save_setup_ui_state, save_ui_state};
pub use validation::{
    Validation, folder_missing, generals_folder_problem, validate_game, validate_setup_game,
};
