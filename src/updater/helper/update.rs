use super::{
    EXIT_FAILED, EXIT_OK, EXIT_RESTART_REQUIRED,
    execute::{EXIT_TRACKED_FAILED, validate_helper_location},
    invalid,
    system::HelperSystem,
};
use crate::{
    anticheat::restart,
    game::{controlbar::ControlBarPro, paths::AppPaths},
    platform::{
        log,
        vcruntime::{self, RuntimeAction, RuntimeOutcome, RuntimeReport},
    },
    settings::config::UpdaterSettings,
    updater::{
        AREA, UpdateError,
        apply::{self, ApplyEnv, ApplyRequest, EacInstaller, Mode},
        journal::{self, Recovery, UpdateLock},
        result::{self, UpdateResult},
        runtime,
    },
};
use std::path::Path;

/// Retires the old per-machine install only after a successful update outside a `--data-dir` sandbox, because the update now owns the game files that install put there.
fn should_retire_legacy(update_succeeded: bool, data_dir: Option<&Path>) -> bool {
    update_succeeded && data_dir.is_none()
}

/// Runs the staged redistributable and marks a required restart like Easy Anti-Cheat does, reporting every problem in the result instead of failing.
pub(super) fn run_runtime(
    staging: &Path,
    action: RuntimeAction,
    paths: &AppPaths,
    system: &dyn HelperSystem,
) -> RuntimeReport {
    let pin = match system.game_runtime() {
        Ok(pin) => pin,
        Err(error) => return RuntimeReport::not_run(error.to_string()),
    };
    let report = runtime::install_staged(staging, &pin, action, system.runtime_runner());
    if report.outcome == RuntimeOutcome::RestartRequired
        && let Err(error) = restart::mark_required(
            &paths.pending_restart(),
            vcruntime::COMPONENT,
            chrono::Utc::now(),
            restart::uptime_millis(),
        )
    {
        log::error("Restart", "Could not write the restart marker", &error);
    }
    if let Some(message) = report.failure_message() {
        log::warning(AREA, &message);
    }
    report
}

/// `--install-runtime`: no game files, only the Visual C++ runtime. One UAC prompt covers it.
pub(super) fn execute_install_runtime(
    staging: &Path,
    action: RuntimeAction,
    restart_executable: &Path,
    parent_pid: u32,
    data_dir: Option<&Path>,
    system: &dyn HelperSystem,
) -> i32 {
    system.wait_for_exit(parent_pid);
    let paths = data_dir.map_or_else(AppPaths::system, AppPaths::with_data_dir);
    let report = match validate_helper_location(staging, system.current_exe().as_deref(), false) {
        Ok(()) => run_runtime(staging, action, &paths, system),
        Err(error) => RuntimeReport::not_run(error.to_string()),
    };
    let outcome = report.outcome;
    let message = report.failure_message();
    let summary = UpdateResult {
        ok: outcome.succeeded(),
        version: String::new(),
        message: message.clone(),
        restored: true,
        restart_required: outcome == RuntimeOutcome::RestartRequired,
        play_after: false,
        runtime: Some(report),
        runtime_only: true,
    };
    if let Err(error) = result::write(paths.local_root(), &summary) {
        log::warning(
            AREA,
            &format!("Could not record the runtime result: {error}"),
        );
    }
    if let Err(error) = system.relaunch(restart_executable, data_dir) {
        log::error(AREA, "Could not restart the launcher", &error);
        if let Some(message) = &message {
            system.show_error(message);
        }
    }
    match outcome {
        RuntimeOutcome::Installed => EXIT_OK,
        RuntimeOutcome::RestartRequired => EXIT_RESTART_REQUIRED,
        RuntimeOutcome::Cancelled | RuntimeOutcome::Failed(_) => EXIT_FAILED,
    }
}

/// How one `--apply-update` run was asked to behave (besides the request itself).
pub(super) struct ApplyRun<'a> {
    pub(super) restart_executable: Option<&'a Path>,
    pub(super) parent_pid: Option<u32>,
    pub(super) data_dir: Option<&'a Path>,
    pub(super) play_after: bool,
    pub(super) runtime: Option<RuntimeAction>,
    pub(super) set_aside_journal: bool,
}

/// Shared by the elevated helper and the launcher's unelevated apply (`inprocess`), it runs `apply::apply_staged_with` (lock, journal, rollback, inventory, marker last) after the Control Bar Pro files.
pub(crate) fn apply_request(
    request: &ApplyRequest,
    settings: &UpdaterSettings,
    paths: &AppPaths,
    eac: &dyn EacInstaller,
    game_running: &dyn Fn() -> bool,
    set_aside_journal: bool,
) -> Result<apply::ApplyOutcome, apply::ApplyFailure> {
    let control_bar = ControlBarPro::new(paths.control_bar_state());
    let managed = control_bar.managed_files(&request.target);
    let env = ApplyEnv {
        settings,
        eac,
        game_running,
        control_bar_files: managed.clone().unwrap_or_default(),
        restart_marker: Some(paths.pending_restart()),
        faults: None,
    };
    let outcome = apply::apply_staged_with(request, &env, set_aside_journal)?;
    if managed.is_some() {
        control_bar.forget();
    }
    Ok(outcome)
}

/// Builds the report of one apply, which the launcher's own apply reads directly from `last-update-result.json`.
pub(crate) fn update_report(
    request: &ApplyRequest,
    outcome: &Result<apply::ApplyOutcome, apply::ApplyFailure>,
    play_after: bool,
    runtime_report: Option<RuntimeReport>,
) -> UpdateResult {
    match outcome {
        Ok(applied) => UpdateResult {
            ok: true,
            version: request.version.trim().to_owned(),
            message: None,
            restored: true,
            restart_required: applied.restart_required
                || runtime_report
                    .as_ref()
                    .is_some_and(|r| r.outcome == RuntimeOutcome::RestartRequired),
            // "Update and play" only counts when the update was installed and the game has
            // the runtime it needs.
            play_after: play_after
                && runtime_report
                    .as_ref()
                    .is_none_or(|r| r.outcome.succeeded()),
            runtime: runtime_report,
            runtime_only: false,
        },
        Err(failure) => {
            log::warning(AREA, &format!("Staged update failed: {}", failure.error));
            UpdateResult {
                ok: false,
                version: request.version.trim().to_owned(),
                message: Some(failure.error.to_string()),
                restored: failure.restored,
                restart_required: false,
                // Never launch after a failure or rollback.
                play_after: false,
                runtime: None,
                runtime_only: false,
            }
        }
    }
}

pub(super) fn execute_apply(
    request: &ApplyRequest,
    run: ApplyRun<'_>,
    system: &dyn HelperSystem,
) -> i32 {
    let ApplyRun {
        restart_executable,
        parent_pid,
        data_dir,
        play_after,
        runtime,
        set_aside_journal,
    } = run;
    if let Some(pid) = parent_pid {
        system.wait_for_exit(pid);
    }
    let paths = data_dir.map_or_else(AppPaths::system, AppPaths::with_data_dir);
    let outcome = validate_helper_location(&request.staging, system.current_exe().as_deref(), true)
        .and_then(|()| UpdaterSettings::load_validated().map_err(|e| invalid(e.to_string())))
        .map_err(|error| apply::ApplyFailure {
            error,
            changed: false,
            restored: true,
        })
        .and_then(|settings| {
            apply_request(
                request,
                &settings,
                &paths,
                system.eac(),
                &|| system.game_running(),
                // Only an interactive repair asks for it.
                set_aside_journal && request.mode == Mode::Interactive,
            )
        });
    if should_retire_legacy(outcome.is_ok(), data_dir) {
        system.retire_legacy_installs();
    }
    // The runtime runs only after the file changes committed and never undoes them: its failure
    // is reported next to a successful update.
    let runtime_report = match (&outcome, runtime) {
        (Ok(_), Some(action)) if request.mode == Mode::Interactive => {
            Some(run_runtime(&request.staging, action, &paths, system))
        }
        _ => None,
    };
    let report = update_report(request, &outcome, play_after, runtime_report.clone());
    if request.mode == Mode::Interactive
        && let Err(error) = result::write(paths.local_root(), &report)
    {
        log::warning(
            AREA,
            &format!("Could not record the update result: {error}"),
        );
    }
    match request.mode {
        Mode::Interactive => {
            if let Some(exe) = restart_executable
                && let Err(error) = system.relaunch(exe, data_dir)
            {
                log::error(AREA, "Could not restart the launcher", &error);
                if let Some(message) = report.message.clone().or_else(|| {
                    runtime_report
                        .as_ref()
                        .and_then(RuntimeReport::failure_message)
                }) {
                    system.show_error(&message);
                }
            }
            if report.ok { EXIT_OK } else { EXIT_FAILED }
        }
        Mode::Tracked => match outcome {
            Ok(applied) if applied.restart_required => EXIT_RESTART_REQUIRED,
            Ok(_) => EXIT_OK,
            Err(_) => EXIT_TRACKED_FAILED,
        },
    }
}

/// Runs the start-up recovery only when no helper holds the lock, and returns `JournalUnusable` for a journal no recovery can undo (audit M8, so a repair is offered instead).
pub fn recover_in_process(target: &Path, documents: &Path) -> Result<Recovery, UpdateError> {
    if !journal::journal_exists(target) {
        return Ok(Recovery::Nothing);
    }
    let _lock = match UpdateLock::acquire(target) {
        Ok(lock) => lock,
        Err(UpdateError::Busy) => return Err(UpdateError::Busy),
        Err(error) => {
            // The folder cannot be written here, and reading tells whether elevation would help.
            journal::check(target, documents)?;
            return Err(error);
        }
    };
    journal::recover(target, documents, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_installs_are_retired_only_after_a_real_successful_update() {
        assert!(should_retire_legacy(true, None));
        assert!(!should_retire_legacy(false, None));
        assert!(!should_retire_legacy(
            true,
            Some(Path::new(r"C:\Temp\sandbox"))
        ));
    }

    #[test]
    fn the_start_up_recovery_tells_an_unusable_journal_from_one_that_needs_rights() {
        let dir = tempfile::tempdir().unwrap();
        let (game, docs) = (dir.path().join("game"), dir.path().join("docs"));
        std::fs::create_dir_all(&game).unwrap();
        std::fs::create_dir_all(&docs).unwrap();
        assert_eq!(recover_in_process(&game, &docs).unwrap(), Recovery::Nothing);
        std::fs::write(journal::journal_path(&game), "garbage\n{}\n").unwrap();
        assert!(matches!(
            recover_in_process(&game, &docs),
            Err(UpdateError::JournalUnusable(_))
        ));
        // Never changed by the check.
        assert!(journal::journal_exists(&game));
        // A held lock is reported as busy, before anything is read.
        let lock = UpdateLock::acquire(&game).unwrap();
        assert!(matches!(
            recover_in_process(&game, &docs),
            Err(UpdateError::Busy)
        ));
        drop(lock);
    }
}
