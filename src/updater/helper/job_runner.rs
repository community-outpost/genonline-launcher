use super::{
    EXIT_FAILED, EXIT_OK, EXIT_RESTART_REQUIRED,
    execute::validate_helper_location,
    jobs::{EAC_DIR, EAC_SETUP, JOBS_RESULT_FILE, Job, JobResult, JobsReport, read_jobs},
    system::HelperSystem,
    update::run_runtime,
};
use crate::{
    anticheat::restart,
    game::paths::AppPaths,
    platform::{
        fsutil, log,
        vcruntime::{RuntimeAction, RuntimeOutcome},
    },
    settings::config::UpdaterSettings,
    updater::{AREA, UpdateError},
};
use std::{
    io,
    path::{Path, PathBuf},
};

/// The exit code of a job run: failed, restart required or ok.
pub(super) fn jobs_exit_code(report: &JobsReport) -> i32 {
    if !report.succeeded() {
        EXIT_FAILED
    } else if report.restart_required() {
        EXIT_RESTART_REQUIRED
    } else {
        EXIT_OK
    }
}

/// Runs every job in order, where a failure never stops or undoes the others, and writes `<staging>\jobs-result.json`.
pub(super) fn execute_jobs(
    staging: &Path,
    data_dir: Option<&Path>,
    system: &dyn HelperSystem,
) -> i32 {
    let paths = data_dir.map_or_else(AppPaths::system, AppPaths::with_data_dir);
    let jobs = validate_helper_location(staging, system.current_exe().as_deref(), false)
        .and_then(|()| read_jobs(staging));
    let report = match jobs {
        Ok(jobs) => JobsReport {
            jobs: jobs
                .into_iter()
                .map(|job| {
                    log::info(AREA, &format!("Setup job {job:?}"));
                    let result = run_job(job, staging, data_dir, &paths, system);
                    if let Some(message) = &result.message {
                        log::warning(AREA, &format!("Setup job {job:?} failed: {message}"));
                    }
                    result
                })
                .collect(),
            error: None,
        },
        Err(error) => {
            log::error(AREA, "Setup jobs refused", &error);
            JobsReport {
                jobs: Vec::new(),
                error: Some(error.to_string()),
            }
        }
    };
    let written = serde_json::to_vec_pretty(&report)
        .map_err(io::Error::other)
        .and_then(|json| fsutil::atomic_write(&staging.join(JOBS_RESULT_FILE), &json));
    if let Err(error) = written {
        log::error(AREA, "Could not record the setup job results", &error);
    }
    jobs_exit_code(&report)
}

pub(super) fn run_job(
    job: Job,
    staging: &Path,
    data_dir: Option<&Path>,
    paths: &AppPaths,
    system: &dyn HelperSystem,
) -> JobResult {
    match job {
        Job::InstallRuntime => {
            let report = run_runtime(staging, RuntimeAction::Install, paths, system);
            JobResult {
                job,
                ok: report.outcome.succeeded(),
                restart_required: report.outcome == RuntimeOutcome::RestartRequired,
                message: (!report.outcome.succeeded()).then(|| {
                    report
                        .failure_message()
                        .unwrap_or_else(|| "The runtime setup was cancelled.".to_owned())
                }),
                folders: Vec::new(),
            }
        }
        Job::GrantGeneralsFolderAccess | Job::GrantZeroHourFolderAccess => {
            grant_folder_access_job(job, data_dir, system)
        }
        Job::InstallEac => install_eac_job(staging, paths, system),
        Job::CleanAllUsersCompat => {
            // A `--data-dir` sandbox never touches the real machine.
            if data_dir.is_some() {
                return JobResult::succeeded(job, false);
            }
            match crate::game::compat_flags::clean_launcher_exes(system.compat_store(), "all users")
            {
                Ok(_) => JobResult::succeeded(job, false),
                Err(why) => JobResult {
                    job,
                    ok: false,
                    restart_required: false,
                    message: Some(why),
                    folders: Vec::new(),
                },
            }
        }
        Job::AllowFirewall => allow_firewall_job(data_dir, paths, system),
        Job::RetireOldLauncherMachine => {
            // A `--data-dir` sandbox never touches the real machine.
            if data_dir.is_none() {
                system.retire_legacy_installs();
                // The Inno install's own launcher lives in the Zero Hour folders that the machine's administrator-only records name, never in a folder from setup or the pipe.
                let folders: Vec<PathBuf> =
                    crate::game::detect::machine_game_folders(system.machine_records())
                        .into_iter()
                        .filter(|candidate| candidate.game == crate::game::detect::Game::ZeroHour)
                        .map(|candidate| candidate.path)
                        .collect();
                crate::game::legacy::remove_game_folder_launchers(&folders);
            }
            JobResult::succeeded(job, false)
        }
    }
}

/// Adds the Windows Firewall rules of the client exes in the fixed channel folders of the game
/// folders where a client is installed: in the player's client folder (the default one or the one
/// they chose) and inside the retail folders the machine's records name. The job takes no path;
/// each rule allows only `<game folder>\\<live|test>\\genonline_<game>.exe` (`platform::firewall`).
fn allow_firewall_job(
    data_dir: Option<&Path>,
    paths: &AppPaths,
    system: &dyn HelperSystem,
) -> JobResult {
    let mut result = JobResult::succeeded(Job::AllowFirewall, false);
    if data_dir.is_some() {
        log::info(AREA, "Sandbox (--data-dir): the firewall is not changed");
        return result;
    }
    use crate::game::{detect::Game, layout};
    let client_folders: Vec<(Game, PathBuf)> = [Game::ZeroHour, Game::Generals]
        .into_iter()
        .map(|game| {
            (
                game,
                layout::game_folder(paths, game, layout::Location::AppData, Path::new("")),
            )
        })
        .collect();
    let retail: Vec<(Game, PathBuf)> =
        crate::game::detect::machine_game_folders(system.machine_records())
            .into_iter()
            .map(|candidate| (candidate.game, candidate.path))
            .collect();
    let folders = crate::platform::firewall::installed_game_folders(&client_folders, &retail);
    let failed: Vec<String> = crate::platform::firewall::client_rules(&folders)
        .iter()
        .filter_map(|rule| match system.firewall().replace(rule) {
            Ok(()) => {
                log::info(
                    AREA,
                    &format!(
                        "Firewall rule {}: {} programs",
                        rule.name,
                        rule.programs.len()
                    ),
                );
                None
            }
            Err(error) => Some(format!("{}: {error}", rule.name)),
        })
        .collect();
    if !failed.is_empty() {
        result.ok = false;
        result.message = Some(format!(
            "The firewall rules could not be added: {}",
            failed.join("; ")
        ));
    }
    result
}

/// Grants `Users` Modify on the folders of one game that the machine's administrator-only records name (`detect::machine_game_folders`, HKLM only), skipping folders that fail the `acl` rules.
fn grant_folder_access_job(
    job: Job,
    data_dir: Option<&Path>,
    system: &dyn HelperSystem,
) -> JobResult {
    let mut result = JobResult::succeeded(job, false);
    if data_dir.is_some() {
        log::info(
            AREA,
            "Sandbox (--data-dir): game folder access is not changed",
        );
        return result;
    }
    // No folder comes from setup, the pipe or the command line, so the other game's folders are never touched.
    let game = job.folder_access_game();
    let folders: Vec<PathBuf> = crate::game::detect::machine_game_folders(system.machine_records())
        .into_iter()
        .filter(|candidate| Some(candidate.game) == game)
        .map(|candidate| candidate.path)
        .collect();
    result.folders =
        crate::game::folder_access::grant_game_folders(&folders, system.folder_access());
    if let Some(game) = game {
        // A failure only logs a warning: the folder access never depends on it.
        let exes: Vec<PathBuf> = folders
            .iter()
            .flat_map(|folder| crate::game::compat_flags::retail_exes(game, folder))
            .collect();
        crate::game::compat_flags::clean(system.compat_store(), "all users", &exes);
    }
    for folder in &result.folders {
        log::info(
            AREA,
            &format!(
                "Game folder access {}: {:?}",
                folder.path.display(),
                folder.outcome
            ),
        );
    }
    let failed: Vec<String> = result
        .folders
        .iter()
        .filter_map(|folder| match &folder.outcome {
            crate::game::folder_access::Outcome::Failed(why) => {
                Some(format!("{}: {why}", folder.path.display()))
            }
            _ => None,
        })
        .collect();
    if !failed.is_empty() {
        result.ok = false;
        result.message = Some(format!(
            "The game folder access could not be changed for {}",
            failed.join("; ")
        ));
    }
    result
}

/// The staged Easy Anti-Cheat setup, when it is a plain file below the staging folder.
fn staged_eac_setup(staging: &Path) -> Option<PathBuf> {
    let folder = staging.join(EAC_DIR);
    let setup = folder.join(EAC_SETUP);
    let plain = |path: &Path| !fsutil::is_reparse_point(path).unwrap_or(true);
    (fsutil::is_strictly_within(staging, &setup)
        && plain(&folder)
        && plain(&setup)
        && setup.is_file())
    .then_some(setup)
}

/// Installs Easy Anti-Cheat from its installed service or the staged setup, never from a game folder.
fn install_eac_job(staging: &Path, paths: &AppPaths, system: &dyn HelperSystem) -> JobResult {
    let failed = |message: String| JobResult {
        job: Job::InstallEac,
        ok: false,
        restart_required: false,
        message: Some(message),
        folders: Vec::new(),
    };
    if system.game_running() {
        return failed(UpdateError::GameRunning.to_string());
    }
    let product_id = match UpdaterSettings::load_validated() {
        Ok(settings) => settings.easy_anticheat.product_id,
        Err(error) => return failed(error.to_string()),
    };
    let Some(setup) = system
        .eac_service_setup()
        .or_else(|| staged_eac_setup(staging))
    else {
        return failed("The Easy Anti-Cheat setup was not staged.".to_owned());
    };
    // Held until the setup exited: nobody can change, rename or delete the verified bytes.
    let locked = match crate::anticheat::eac::open_locked(&setup) {
        Ok(file) => file,
        Err(error) => {
            return failed(format!(
                "The Easy Anti-Cheat setup could not be opened: {error}"
            ));
        }
    };
    // After the lock: no junction from the staging folder (or Program Files, for the installed
    // service) down to the setup.
    let root = if fsutil::is_strictly_within(staging, &setup) {
        staging.to_path_buf()
    } else {
        setup
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_default()
    };
    if !crate::anticheat::eac::plain_below(&root, &setup) {
        return failed(crate::anticheat::eac::SETUP_NOT_VERIFIED.to_owned());
    }
    if let Err(message) = system.verify_eac_setup(&locked, &setup) {
        return failed(message);
    }
    let working_dir = setup.parent().map(Path::to_path_buf).unwrap_or_default();
    let outcome = system.eac().install(&setup, &product_id, &working_dir);
    drop(locked);
    match outcome {
        Ok(0) => JobResult::succeeded(Job::InstallEac, false),
        Ok(code) if crate::anticheat::eac::requires_restart(code) => {
            if let Err(error) = restart::mark_required(
                &paths.pending_restart(),
                crate::anticheat::eac::COMPONENT,
                chrono::Utc::now(),
                restart::uptime_millis(),
            ) {
                log::error("Restart", "Could not write the restart marker", &error);
            }
            JobResult::succeeded(Job::InstallEac, true)
        }
        Ok(code) => failed(format!(
            "The Easy Anti-Cheat setup exited with code {code}."
        )),
        Err(error) => failed(format!(
            "The Easy Anti-Cheat setup could not be started: {error}"
        )),
    }
}
