//! The elevated update helper: the same `genonline_launcher.exe`, copied into the staging folder and started
//! through `runas`.
//!
//! Command lines (the C# contract, `LauncherUpdateService.cs:388-409`, `:467-483`):
//!
//! ```text
//! --apply-update --staging S --target T --documents D --version V --install-eac True|False
//!                [--install-eos True|False] --restart-executable E --parent-pid P [--data-dir X] [--play-after True|False]
//! --apply-initial-game-setup --staging S --target T --documents D --version V --install-eac B
//! --recover-update --target T --documents D [--restart-executable E] [--data-dir X]
//! --install-runtime --staging S --action install|repair --restart-executable E --parent-pid P
//!                   [--data-dir X]
//! --apply-jobs --staging S [--data-dir X]
//! --serve-jobs --staging S --pipe \\.\pipe\GeneralsOnline-setup-<hex> --parent-pid P [--data-dir X]
//! ```
//!
//! `--apply-update` options are read in pairs with case-insensitive names, the last value wins
//! (`ParseOptions`). `--apply-initial-game-setup` (tracked setup, used by the Burn installer's
//! worker) must have exactly 11 arguments and exactly those five options. `--data-dir` keeps a
//! `--data-dir` sandbox across the relaunch, `--play-after` carries "Update and play" into
//! `last-update-result.json` (the relaunched launcher then starts the game) and `--recover-update`
//! lets the launcher ask for an elevated rollback of an interrupted update. `--runtime-action
//! install|repair` (optional, `--apply-update` only) and `--install-runtime` run the pinned Visual
//! C++ redistributable from `<staging>\runtime\` (`runtime`): inside an update after the files
//! committed, or alone. The installer path and its hashes are never arguments: the helper takes
//! them from its own embedded configuration. `--install-eos` (EOS P2P on, `--apply-update` only)
//! installs the EOS plugin even when its folder is missing. The launcher always writes it, and a
//! command line without it (a launcher from before EOS P2P) means false.
//!
//! `--apply-jobs` (setup's one administrator prompt) runs every
//! administrator job of the install in one elevated run: the job list is read from
//! `<staging>\jobs.json` (never from the command line), checked (known jobs, each once, in the
//! fixed order) and applied in that order. One job failing never undoes another. The result goes
//! to `<staging>\jobs-result.json`. It neither waits for nor relaunches the launcher: setup stays
//! open and waits for the helper to exit. Only verified staged files run: the runtime is checked
//! against the embedded pin, and Easy Anti-Cheat runs from its installed service or from the
//! setup staged in `<staging>\eac\`, never from a game folder.
//!
//! `--serve-jobs` (onboarding's prompt first) is started right after the
//! Install click, before anything is downloaded. It runs the same jobs from the same fixed staged
//! places with the same checks, but takes them one at a time over a named pipe (`jobpipe`) while
//! setup downloads: only from the launcher process that started it (`--parent-pid`), never a
//! path, and replies with each job's result. It ends on `done`, a disconnect, the launcher
//! exiting or 30 minutes without a message, and writes no result file.

mod command;
mod elevate;
mod execute;
mod job_runner;
mod jobs;
mod serve;
mod system;
mod update;

#[cfg(test)]
mod fixtures;
#[cfg(test)]
mod job_runner_tests;
#[cfg(test)]
mod serve_tests;

pub use command::{
    APPLY_INITIAL_SETUP, HelperCommand, apply_arguments, apply_arguments_with_runtime,
    apply_jobs_arguments, install_runtime_arguments, is_helper_invocation, parse,
    recover_arguments, serve_jobs_arguments, set_aside_journal_arguments,
};
pub use elevate::{ElevatedProcess, Elevator, RunasElevator};
pub use execute::{EXIT_FAILED, EXIT_OK, EXIT_RESTART_REQUIRED, HELPER_EXE, execute};
pub use jobs::{
    EAC_DIR, EAC_SETUP, Job, JobResult, JobsReport, read_jobs_report, validate_jobs, write_jobs,
};
pub use system::{HelperSystem, SystemHelper};
pub use update::recover_in_process;
pub(crate) use update::{apply_request, update_report};

use super::UpdateError;

fn invalid(message: impl Into<String>) -> UpdateError {
    UpdateError::InvalidArguments(message.into())
}
