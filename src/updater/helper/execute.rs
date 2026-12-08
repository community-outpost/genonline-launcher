use super::{
    command::HelperCommand,
    invalid,
    job_runner::execute_jobs,
    serve::execute_serve,
    system::HelperSystem,
    update::{ApplyRun, execute_apply, execute_install_runtime},
};
use crate::{
    platform::{fsutil, log},
    updater::{
        AREA, UpdateError,
        journal::{self, UpdateLock},
    },
};
use std::path::Path;

/// The helper copy must have exactly this name (`ValidateTrackedSetupPaths`).
pub const HELPER_EXE: &str = "genonline_launcher.exe";
/// Exit codes: success, failure, restart required (tracked), tracked failure (`ERROR_INSTALL_FAILURE`).
pub const EXIT_OK: i32 = 0;
pub const EXIT_FAILED: i32 = 1;
pub const EXIT_RESTART_REQUIRED: i32 = 3010;
pub(super) const EXIT_TRACKED_FAILED: i32 = 1603;

/// Mirrors `ValidateTrackedSetupPaths`: the helper must run as `<staging>\helper\genonline_launcher.exe` with no link on the staging path, the helper folder or the payload.
pub(super) fn validate_helper_location(
    staging: &Path,
    current: Option<&Path>,
    payload: bool,
) -> Result<(), UpdateError> {
    let staging = std::path::absolute(staging)?;
    let expected = staging.join("helper").join(HELPER_EXE);
    let current = current.ok_or_else(|| invalid("The update helper path is unavailable."))?;
    if !fsutil::same_path(current, &expected) {
        return Err(invalid(
            "The update helper must run from its prepared helper directory.",
        ));
    }
    let mut checked = vec![expected.clone(), staging.join("helper")];
    if payload {
        checked.push(staging.join("payload"));
    }
    for path in checked {
        if fsutil::is_reparse_point(&path).unwrap_or(true) {
            return Err(invalid(
                "The update staging folder contains a file-system link.",
            ));
        }
    }
    if fsutil::has_reparse_ancestor(&staging).unwrap_or(true) {
        return Err(invalid(
            "The update staging folder must not pass through file-system links.",
        ));
    }
    Ok(())
}

/// Runs a helper command and returns the process exit code.
pub fn execute(command: HelperCommand, system: &dyn HelperSystem) -> i32 {
    match command {
        HelperCommand::Apply {
            request,
            restart_executable,
            parent_pid,
            data_dir,
            play_after,
            runtime,
            set_aside_journal,
        } => execute_apply(
            &request,
            ApplyRun {
                restart_executable: restart_executable.as_deref(),
                parent_pid,
                data_dir: data_dir.as_deref(),
                play_after,
                runtime,
                set_aside_journal,
            },
            system,
        ),
        HelperCommand::InstallRuntime {
            staging,
            action,
            restart_executable,
            parent_pid,
            data_dir,
        } => execute_install_runtime(
            &staging,
            action,
            &restart_executable,
            parent_pid,
            data_dir.as_deref(),
            system,
        ),
        HelperCommand::Recover {
            target,
            documents,
            restart_executable,
            data_dir,
        } => {
            let outcome = UpdateLock::acquire(&target)
                .and_then(|_lock| journal::recover(&target, &documents, None));
            let code = match &outcome {
                Ok(recovery) => {
                    log::info(AREA, &format!("Recovery finished: {recovery:?}"));
                    EXIT_OK
                }
                Err(error) => {
                    log::error(AREA, "Recovery failed", error);
                    EXIT_FAILED
                }
            };
            if let Some(exe) = restart_executable
                && let Err(error) = system.relaunch(&exe, data_dir.as_deref())
            {
                log::error(AREA, "Could not restart the launcher", &error);
                if let Err(failure) = &outcome {
                    system.show_error(&failure.to_string());
                }
            }
            code
        }
        HelperCommand::ApplyJobs { staging, data_dir } => {
            execute_jobs(&staging, data_dir.as_deref(), system)
        }
        HelperCommand::ServeJobs {
            staging,
            pipe,
            parent_pid,
            data_dir,
        } => execute_serve(&staging, &pipe, parent_pid, data_dir.as_deref(), system),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_runtime_only_helper_needs_no_payload_but_the_helper_location() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("Updates").join("runtime-x");
        std::fs::create_dir_all(staging.join("helper")).unwrap();
        std::fs::write(staging.join("helper").join(HELPER_EXE), "exe").unwrap();
        let exe = staging.join("helper").join(HELPER_EXE);
        assert!(validate_helper_location(&staging, Some(&exe), false).is_ok());
        // An update helper without a payload folder is still refused.
        assert!(validate_helper_location(&staging, Some(&exe), true).is_err());
        assert!(
            validate_helper_location(&staging, Some(&dir.path().join(HELPER_EXE)), false).is_err()
        );
    }

    #[test]
    fn the_helper_must_run_from_its_staging_copy() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("Updates").join("x");
        std::fs::create_dir_all(staging.join("helper")).unwrap();
        std::fs::create_dir_all(staging.join("payload")).unwrap();
        std::fs::write(staging.join("helper").join(HELPER_EXE), "exe").unwrap();
        let exe = staging.join("helper").join("genonline_launcher.EXE");
        assert!(validate_helper_location(&staging, Some(&exe), true).is_ok());
        assert!(
            validate_helper_location(
                &staging,
                Some(&dir.path().join("genonline_launcher.exe")),
                true
            )
            .is_err()
        );
        assert!(validate_helper_location(&staging, None, true).is_err());
    }
}
