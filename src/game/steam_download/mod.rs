//! The games downloaded from Steam with SteamCMD where no Steam client installs them, such as on
//! macOS. Steam's Zero Hour app carries both games: Generals is its `ZH_Generals` folder, the
//! layout detection already knows from a Steam install on Windows.
//!
//! The player signs in with the account name. SteamCMD remembers a sign-in, so the launcher keeps
//! no password: when SteamCMD asks for one, or for a Steam Guard code, the player's answer goes to
//! SteamCMD's input and nowhere else, never to its command line.

mod output;
mod run;
mod tool;

pub use output::{Failure, OutputReader, Progress, ProgressStep, Signal};
pub use run::{Answers, RunEnd, SteamCmdRun, command_args, run};
pub use tool::{ToolError, download_archive, install_tool, tool_program};

use crate::game::detect::{STEAM_ZERO_HOUR_APP, ZERO_HOUR_GENERALS_FOLDER};
use std::path::{Path, PathBuf};

/// The folder Steam names in the app manifest of Zero Hour, which the download is put in.
pub const INSTALL_FOLDER: &str = "Command & Conquer Generals - Zero Hour";
/// The store page of Zero Hour, for an account that does not own it.
pub const STORE_PAGE: &str = "https://store.steampowered.com/app/2732960";

/// The Steam app downloaded, which carries both games.
pub fn app() -> &'static str {
    STEAM_ZERO_HOUR_APP
}

/// The Generals folder inside a downloaded Zero Hour folder.
pub fn generals_folder(zero_hour: &Path) -> PathBuf {
    zero_hour.join(ZERO_HOUR_GENERALS_FOLDER)
}
