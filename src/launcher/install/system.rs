use crate::{
    game::{legacy, paths::AppPaths},
    launcher::{app_state::Game, uninstall::EntryStore},
    platform::{
        launcher_install::LauncherInstall,
        shortcut::{self, ShortcutWriter},
    },
    updater::{
        Cancel, Progress, UpdateError,
        helper::{Job, JobResult},
        selfupdate::Version,
    },
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Why the elevated helper is not running.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Elevation {
    /// The UAC prompt was declined (error 1223): nothing was downloaded or changed.
    Declined,
    /// The helper could not be started or did not get ready, and the reason goes to the log and the failure screen.
    Failed(String),
}

/// The machine, as far as the install touches it, which tests fake.
pub trait InstallSystem: Send + Sync {
    /// Starts the elevated helper (the one UAC prompt) for `jobs`, before anything is
    /// downloaded, and connects to it.
    fn elevate(&self, jobs: &[Job]) -> Result<Box<dyn AdminSession + '_>, Elevation>;
    fn shortcuts(&self) -> &dyn ShortcutWriter;
    /// The running launcher: the launcher line copies it to `AppPaths::installed_exe`, which the
    /// shortcuts and the uninstall entry name, unless the launcher runs in place.
    fn running_exe(&self) -> PathBuf;
    /// Whether the launcher line copies the running launcher into the data root or leaves it in place.
    fn launcher_install(&self) -> LauncherInstall;
    /// The Apps & features entry, which is `None` for a `--data-dir` sandbox (`uninstall::entry_store`).
    fn uninstall_entry(&self) -> Option<&dyn EntryStore>;
    /// Where the old launchers' pieces are looked for (`shortcut::Folders::sandbox` under
    /// `--data-dir`).
    fn legacy_folders(&self) -> &shortcut::Folders;
    /// The registry of the old launchers' uninstall entries (`legacy::NoRegistry` under
    /// `--data-dir`).
    fn legacy_registry(&self) -> &dyn legacy::Registry;
    /// Runs the retail INI fix of `game`'s folder unelevated, moving aside what a fresh retail check names, and returns how many files moved.
    fn fix_ini(&self, game: Game, folder: &Path) -> Result<usize, String>;
    /// Deletes the Inno install's `GeneralsOnlineZH.exe` from the Zero Hour folder unelevated, and does nothing under `--data-dir`.
    fn remove_old_game_launcher(&self, folder: &Path);
    /// Returns the installed launcher's version when it is newer than this one, which setup then keeps.
    fn newer_installed_launcher(&self, paths: &AppPaths) -> Option<Version> {
        newer_installed(paths)
    }
}

/// Returns the installed launcher's PE version when it is newer than the running one, and `None` when it is not or cannot be read.
pub fn newer_installed(paths: &AppPaths) -> Option<Version> {
    let bytes = fs::read(paths.installed_exe()).ok()?;
    let installed = crate::updater::selfupdate::exe_version(&bytes).ok()?;
    (installed > crate::updater::selfupdate::running_version()).then_some(installed)
}

/// The running elevated helper, whose drop ends the session and removes the staging folder.
pub trait AdminSession {
    /// Downloads and verifies what `job` needs into its fixed staged place. `progress` hears the
    /// download and the verification.
    fn stage(
        &mut self,
        job: Job,
        progress: &(dyn Fn(Progress) + Send + Sync),
        cancel: &Cancel,
    ) -> Result<(), UpdateError>;
    /// Sends `job` to the helper and waits for its result. `Err` means the helper is gone (it exited, refused or lost its pipe), so no further job can run.
    fn run(&mut self, job: Job) -> Result<JobResult, String>;
    fn finish(&mut self);
}
