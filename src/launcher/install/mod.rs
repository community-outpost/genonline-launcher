//! Setup's Install step runs in this order:
//!
//! 1. Every line of the Ready list that needs administrator rights becomes one job of ONE elevated
//!    helper (`--serve-jobs`), so Windows asks once. The prompt comes first, before anything is
//!    downloaded, so a declined prompt leaves nothing downloaded, saved or created. The helper then
//!    stays alive for the whole setup. The jobs the setup depends on run first (the old launcher's
//!    all-users pieces and "Fix common problems"), and the helper's idle wait covers the unelevated
//!    steps below. Each line's files are downloaded and verified into the staging folder, which is
//!    always deleted again, and the job is sent to the waiting helper over its pipe (`jobpipe`). The
//!    helper's result is the line's state. A helper that exits or a broken pipe fails the remaining
//!    administrator lines.
//!    "Fix common problems" is one of these lines when a chosen game folder needs write
//!    access. It has one job per game (`grant_generals_folder_access`, `grant_zero_hour_folder_access`),
//!    only for a game whose chosen folder the setup preview expects the helper to open. The job
//!    names the game, never a path.
//! 2. The INI fix runs unelevated for each game folder whose retail INI check found extra or
//!    loose files to move aside (Generals first). It runs after the administrator part made the
//!    folder writable and before the launcher line. It runs the retail check again and moves only
//!    what that fresh check names (`inicheck::retail::fix`). A failed INI fix never fails the
//!    install. Its line shows Failed and Finished says so, and the launcher's health check can offer
//!    it again.
//! 3. The launcher line covers the shortcuts chosen on Ready, the anti-cheat choice
//!    (`plugins.anticheat` of settings.json) and, last, the setup itself (`app_state::finish_setup`:
//!    launcher.json's `send_crash_reports`, launcher-ui.json, the Zero Hour folder). The setup counts
//!    as finished only once that save succeeded.
//! 4. The game lines continue in the launcher. Its home downloads and installs Generals Online for
//!    the game ("Update and play"), so setup does not duplicate it.
//! 5. The Visual C++ runtime and Easy Anti-Cheat run last, as the remaining jobs of the same helper,
//!    so they never block the steps above and need no second prompt. Nothing in setup needs either of
//!    them. A failure, a gone helper or Cancel there never fails the install: the line shows Failed
//!    (Skipped after Cancel), Finished says so (`Finished::eac_failed`, `Finished::runtime_failed`),
//!    and the player installs it later. Easy Anti-Cheat has Options, Anti-cheat service, Install or
//!    Repair, and the launcher offers the runtime before Play. Play itself does not offer Easy
//!    Anti-Cheat and starts without it until it is installed.
//!
//! An upgrade from an old launcher only has the launcher line, after the
//! `retire_old_launcher_machine` job when the Inno install's all-users pieces must go, which is the
//! only prompt. Instead of the shortcut switches it takes over the old launcher's shortcuts
//! ([`Takeover`]). The game folder and the anti-cheat choice stay as the old launcher left them.
//! After the launcher line, fresh install or upgrade, the old Velopack launcher is retired.
//!
//! Cancel stops before the next item. Every side effect goes through [`InstallSystem`], so tests
//! never elevate, run an installer or write the real desktop, Start menu or registry.

mod exe;
mod launcher_line;
mod machine;
mod plan;
mod progress;
mod run;
mod settings;
mod snapshot;
mod system;
mod takeover;
#[cfg(test)]
mod tests;

pub(crate) use exe::install_exe;
pub use exe::{Opening, open_installed};
pub use machine::{SystemInstall, allow_firewall, grant_folder_access, run_jobs_elevated};
pub use plan::{LineState, Plan};
pub use progress::{Detail, Event, Finished, Outcome, Tracker};
pub use run::run;
pub use system::{AdminSession, Elevation, InstallSystem, newer_installed};
pub use takeover::{Takeover, find_takeover};

const AREA: &str = "Setup";
