use super::{
    AREA,
    system::{AdminSession, Elevation, InstallSystem},
};
use crate::{
    anticheat::eac::EacLocations,
    game::{
        legacy,
        paths::{AppPaths, installed_exe_name},
    },
    launcher::{
        app_state::{self, Game},
        uninstall::EntryStore,
    },
    platform::{
        launcher_install::LauncherInstall,
        log,
        profile::{self, Profile},
        shortcut::{self, ShortcutWriter},
    },
    settings::config::UpdaterSettings,
    updater::{
        Cancel, Progress, UpdateClient, UpdateError,
        helper::{self, ElevatedProcess, Elevator, Job, JobResult},
        jobpipe, prepare,
        runtime::{self, RuntimePackage},
    },
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// The real machine. The staging folder that `elevate` creates is removed when the session ends.
pub struct SystemInstall {
    pub paths: AppPaths,
    pub settings: UpdaterSettings,
    pub updates: Option<std::sync::Arc<UpdateClient>>,
    pub runtime: tokio::runtime::Handle,
    pub elevator: std::sync::Arc<dyn Elevator>,
    pub current_exe: PathBuf,
    pub shortcuts: Box<dyn ShortcutWriter>,
    /// Built by `uninstall::entry_store`, which returns `None` in a sandbox.
    pub uninstall_entry: Option<Box<dyn EntryStore>>,
    /// The system folders (`shortcut::Folders::system()`), or the sandbox folders under `--data-dir`.
    pub legacy_folders: shortcut::Folders,
    /// The system registry (`legacy::SystemRegistry`), or `legacy::NoRegistry` under `--data-dir`.
    pub legacy_registry: Box<dyn legacy::Registry + Send + Sync>,
}

impl SystemInstall {
    fn start_helper(
        &self,
        staging: &Path,
        jobs: &[Job],
    ) -> Result<(Box<dyn ElevatedProcess>, jobpipe::Client), Elevation> {
        let failed = |error: &dyn std::fmt::Display| Elevation::Failed(error.to_string());
        let helper_dir = staging.join("helper");
        fs::create_dir_all(&helper_dir).map_err(|e| failed(&e))?;
        let helper_exe = helper_dir.join(installed_exe_name());
        fs::copy(&self.current_exe, &helper_exe).map_err(|e| failed(&e))?;
        let pipe = jobpipe::new_pipe_name().map_err(|e| failed(&e))?;
        let args = helper::serve_jobs_arguments(
            staging,
            &pipe,
            std::process::id(),
            self.paths.override_root(),
        );
        log::info(
            AREA,
            &format!(
                "Starting the setup helper for {} job(s) (administrator permission)",
                jobs.len()
            ),
        );
        let process = match self.elevator.launch_held(&helper_exe, &args, &helper_dir) {
            Ok(process) => process,
            Err(error) if error.raw_os_error() == Some(crate::platform::shell::ERROR_CANCELLED) => {
                return Err(Elevation::Declined);
            }
            Err(error) => {
                log::warning(
                    AREA,
                    &format!(
                        "The setup helper did not start from {} (exists: {}): {error}",
                        helper_exe.display(),
                        helper_exe.is_file()
                    ),
                );
                return Err(failed(&UpdateError::HelperStart(error)));
            }
        };
        let client =
            jobpipe::Client::connect(&pipe, process.pid(), jobpipe::CONNECT_TIMEOUT, &|| {
                process.exit_code().is_none()
            })
            .map_err(|error| {
                Elevation::Failed(format!("The setup helper did not get ready: {error}"))
            })?;
        Ok((process, client))
    }
}

impl InstallSystem for SystemInstall {
    fn elevate(&self, jobs: &[Job]) -> Result<Box<dyn AdminSession + '_>, Elevation> {
        let temp_root = self.paths.temp_root();
        let staging = prepare::new_staging(&temp_root);
        match self.start_helper(&staging, jobs) {
            Ok((process, client)) => Ok(Box::new(SystemSession {
                system: self,
                temp_root,
                staging,
                process,
                client: Some(client),
            })),
            Err(error) => {
                prepare::delete_staging(&temp_root, &staging);
                Err(error)
            }
        }
    }

    fn shortcuts(&self) -> &dyn ShortcutWriter {
        self.shortcuts.as_ref()
    }

    fn running_exe(&self) -> PathBuf {
        self.current_exe.clone()
    }

    fn launcher_install(&self) -> LauncherInstall {
        profile::Active::LAUNCHER_INSTALL
    }

    fn uninstall_entry(&self) -> Option<&dyn EntryStore> {
        self.uninstall_entry.as_deref()
    }

    fn legacy_folders(&self) -> &shortcut::Folders {
        &self.legacy_folders
    }

    fn legacy_registry(&self) -> &dyn legacy::Registry {
        self.legacy_registry.as_ref()
    }

    /// A `--data-dir` sandbox never changes a game folder.
    fn fix_ini(&self, game: Game, folder: &Path) -> Result<usize, String> {
        if self.paths.override_root().is_some() {
            log::info(AREA, "Sandbox (--data-dir): the INI fix is not run");
            return Ok(0);
        }
        crate::inicheck::retail::fix(folder, app_state::retail_reference(game))
            .map(|moves| moves.len())
    }

    /// A `--data-dir` sandbox never changes a game folder.
    fn remove_old_game_launcher(&self, folder: &Path) {
        if self.paths.override_root().is_some() {
            log::info(
                AREA,
                "Sandbox (--data-dir): the old launcher in the game folder stays",
            );
            return;
        }
        legacy::remove_game_folder_launchers(&[folder.to_path_buf()]);
    }
}

/// The running `--serve-jobs` helper of [`SystemInstall`].
struct SystemSession<'a> {
    system: &'a SystemInstall,
    temp_root: PathBuf,
    staging: PathBuf,
    process: Box<dyn ElevatedProcess>,
    /// `None` once the session ended (done sent, or the pipe broke).
    client: Option<jobpipe::Client>,
}

impl AdminSession for SystemSession<'_> {
    fn stage(
        &mut self,
        job: Job,
        progress: &(dyn Fn(Progress) + Send + Sync),
        cancel: &Cancel,
    ) -> Result<(), UpdateError> {
        let system = self.system;
        match job {
            Job::InstallRuntime => {
                let package =
                    RuntimePackage::from_settings(&system.settings.game_runtime.for_this_system())?;
                let http =
                    runtime::http_client().map_err(|e| UpdateError::Download(e.to_string()))?;
                system.runtime.block_on(runtime::stage(
                    &http,
                    &package,
                    &self.staging,
                    progress,
                    cancel,
                ))?;
            }
            // The setup comes from the verified release package, never from a game folder, unless the service is installed.
            Job::InstallEac if EacLocations::service_setup().is_none() => {
                let client = system
                    .updates
                    .as_ref()
                    .ok_or_else(|| UpdateError::Download("no HTTP client".into()))?;
                system.runtime.block_on(prepare::download_eac_setup(
                    client,
                    &system.settings,
                    &self.staging.join(helper::EAC_DIR).join(helper::EAC_SETUP),
                    &std::env::temp_dir(),
                    progress,
                    cancel,
                ))?;
            }
            Job::GrantGeneralsFolderAccess
            | Job::GrantZeroHourFolderAccess
            | Job::InstallEac
            | Job::RetireOldLauncherMachine
            | Job::CleanAllUsersCompat
            | Job::AllowFirewall => {}
        }
        cancel.check()?;
        Ok(())
    }

    fn run(&mut self, job: Job) -> Result<JobResult, String> {
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| "The setup helper is no longer connected.".to_owned())?;
        client.run(job).map_err(|error| {
            self.client = None;
            error.to_string()
        })
    }

    fn finish(&mut self) {
        if let Some(mut client) = self.client.take()
            && let Err(error) = client.done()
        {
            log::warning(AREA, &format!("Could not end the setup helper: {error}"));
        }
    }
}

impl Drop for SystemSession<'_> {
    fn drop(&mut self) {
        self.finish();
        // The helper exits on `done` or the closed pipe, and its copy is in the staging folder.
        match self.process.wait(Some(std::time::Duration::from_secs(30))) {
            Some(code) => log::info(AREA, &format!("The setup helper exited with code {code}")),
            None => log::warning(AREA, "The setup helper is still running"),
        }
        prepare::delete_staging(&self.temp_root, &self.staging);
    }
}

/// Runs `jobs` once in the elevated helper through the jobs file that setup writes, and returns
/// its report. Play and the repair use it outside setup, so no other elevation path exists.
pub fn run_jobs_elevated(
    elevator: &dyn Elevator,
    current_exe: &Path,
    paths: &AppPaths,
    jobs: &[Job],
) -> Result<helper::JobsReport, Elevation> {
    let failed = |error: &dyn std::fmt::Display| Elevation::Failed(error.to_string());
    let temp_root = paths.temp_root();
    let staging = prepare::new_staging(&temp_root);
    let run = || {
        let helper_dir = staging.join("helper");
        fs::create_dir_all(&helper_dir).map_err(|e| failed(&e))?;
        let helper_exe = helper_dir.join(installed_exe_name());
        fs::copy(current_exe, &helper_exe).map_err(|e| failed(&e))?;
        helper::write_jobs(&staging, jobs).map_err(|e| failed(&e))?;
        let args = helper::apply_jobs_arguments(&staging, paths.override_root());
        log::info(
            AREA,
            &format!("Starting the helper for {jobs:?} (administrator permission)"),
        );
        let code = match elevator.launch_and_wait(&helper_exe, &args, &helper_dir) {
            Ok(code) => code,
            Err(error) if error.raw_os_error() == Some(crate::platform::shell::ERROR_CANCELLED) => {
                return Err(Elevation::Declined);
            }
            Err(error) => return Err(failed(&UpdateError::HelperStart(error))),
        };
        helper::read_jobs_report(&staging).ok_or_else(|| {
            Elevation::Failed(format!(
                "The helper exited with code {code} and wrote no result"
            ))
        })
    };
    let result = run();
    prepare::delete_staging(&temp_root, &staging);
    result
}

/// Adds the client's Windows Firewall rules for the game folders as they are now through the
/// elevated helper (one administrator prompt), the job setup runs. A move of the client folder
/// runs it so the rules follow the folder.
pub fn allow_firewall(
    elevator: &dyn Elevator,
    current_exe: &Path,
    paths: &AppPaths,
) -> Result<(), Elevation> {
    let report = run_jobs_elevated(elevator, current_exe, paths, &[Job::AllowFirewall])?;
    if report.succeeded() {
        return Ok(());
    }
    Err(Elevation::Failed(
        report
            .error
            .or_else(|| report.jobs.iter().find_map(|job| job.message.clone()))
            .unwrap_or_else(|| "the helper reported a failure".to_owned()),
    ))
}

/// Opens the folder of `game` for the `Users` group through the elevated helper (one administrator prompt), the same job setup runs.
pub fn grant_folder_access(
    elevator: &dyn Elevator,
    current_exe: &Path,
    paths: &AppPaths,
    game: Game,
) -> Result<(), Elevation> {
    let job = Job::folder_access(game);
    let report = run_jobs_elevated(elevator, current_exe, paths, &[job])?;
    if report.succeeded() {
        return Ok(());
    }
    Err(Elevation::Failed(
        report
            .error
            .or_else(|| report.jobs.iter().find_map(|job| job.message.clone()))
            .unwrap_or_else(|| "the helper reported a failure".to_owned()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::helper::{HelperCommand, JobResult, JobsReport};
    use std::{ffi::OsString, io};

    struct Fake(fn(&Path) -> io::Result<i32>);

    impl Elevator for Fake {
        fn launch(&self, _: &Path, _: &[OsString], _: &Path) -> io::Result<()> {
            Ok(())
        }
        fn launch_and_wait(&self, _: &Path, args: &[OsString], _: &Path) -> io::Result<i32> {
            let Ok(HelperCommand::ApplyJobs { staging, .. }) = helper::parse(args) else {
                panic!("not a jobs run");
            };
            assert!(staging.join("helper").join(installed_exe_name()).is_file());
            (self.0)(&staging)
        }
    }

    fn run(fake: Fake) -> (tempfile::TempDir, Result<JobsReport, Elevation>) {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("launcher.exe");
        fs::write(&exe, "exe").unwrap();
        let paths = AppPaths::with_data_dir(&dir.path().join("data"));
        let result = run_jobs_elevated(&fake, &exe, &paths, &[Job::CleanAllUsersCompat]);
        (dir, result)
    }

    #[test]
    fn the_report_comes_back_and_the_staging_folder_goes() {
        let (dir, result) = run(Fake(|staging| {
            let report = JobsReport {
                jobs: vec![JobResult {
                    job: Job::CleanAllUsersCompat,
                    ok: true,
                    restart_required: false,
                    message: None,
                    folders: Vec::new(),
                }],
                error: None,
            };
            fs::write(
                staging.join("jobs-result.json"),
                serde_json::to_vec(&report).unwrap(),
            )?;
            Ok(0)
        }));
        assert!(result.unwrap().succeeded());
        let temp = AppPaths::with_data_dir(&dir.path().join("data")).temp_root();
        assert!(fs::read_dir(&temp).map_or(true, |mut entries| entries.next().is_none()));
    }

    #[test]
    fn a_declined_prompt_and_a_silent_helper_say_so() {
        let (_dir, declined) = run(Fake(|_| {
            Err(io::Error::from_raw_os_error(
                crate::platform::shell::ERROR_CANCELLED,
            ))
        }));
        assert_eq!(declined.unwrap_err(), Elevation::Declined);
        let (_dir, silent) = run(Fake(|_| Ok(3)));
        assert_eq!(
            silent.unwrap_err(),
            Elevation::Failed("The helper exited with code 3 and wrote no result".into())
        );
        let (_dir, refused) = run(Fake(|_| Err(io::Error::other("no shell"))));
        assert!(matches!(refused.unwrap_err(), Elevation::Failed(why) if why.contains("no shell")));
    }
}
