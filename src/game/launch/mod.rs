//! Launching the game and watching its processes.
//!
//! Process creation and enumeration sit behind [`Spawner`] and [`ProcessTable`] so tests never
//! start or inspect real processes.

mod names;
mod open_state;
mod options;
mod plan;
mod relaunch;
mod session;
mod spawn;
mod system;
mod table;
#[cfg(test)]
mod testing;

pub use names::{
    GameProcess, is_bootstrapper_name, is_game_image, is_game_process_name, is_process_of,
    is_retail_name, process_game,
};
pub use open_state::{OPEN_STATE_WARNING_AFTER, OpenStateWatch, open_state_warning};
pub use options::{LaunchOptions, build_args};
pub use plan::{EacLauncherFile, GameLaunchInputs, LaunchError, LaunchPlan, plan_game_launch};
pub use relaunch::{RELAUNCH_EXIT_CODE, RELAUNCH_MIN_INTERVAL, RelaunchDecision, RelaunchGuard};
pub use session::{GameState, QUIET_POLLS_TO_END, SessionTracker};
pub use spawn::{GameChild, Spawner, SystemSpawner, launch};
pub use system::{SystemProcessTable, running_images, terminate, wait_for_exit};
pub use table::{
    ProcessTable, RetailGame, RunningImage, Snapshot, any_game_running, any_runs_from,
    describe_running_processes, game_client_running, is_game_running, is_running_for,
    running_retail,
};
