use super::invalid;
use crate::{platform::fsutil, updater::UpdateError};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

pub(super) const JOBS_FILE: &str = "jobs.json";
pub(super) const JOBS_RESULT_FILE: &str = "jobs-result.json";
/// The staged Easy Anti-Cheat setup: `<staging>\eac\EasyAntiCheat_EOS_Setup.exe`.
pub const EAC_DIR: &str = "eac";
pub const EAC_SETUP: &str = "EasyAntiCheat_EOS_Setup.exe";
const JOBS_LIMIT: u64 = 4 * 1024;

/// One administrator job of setup, in the order they run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Job {
    /// The pinned Visual C++ runtime from `<staging>\runtime\` (verified again) and always first.
    InstallRuntime,
    /// Grants `Users` Modify on the Generals folders named by the machine's administrator-only records (`acl`), so the job names the game and never a path.
    GrantGeneralsFolderAccess,
    /// The same for the Zero Hour folders.
    GrantZeroHourFolderAccess,
    /// Easy Anti-Cheat: its installed service, else the setup staged in `<staging>\eac\`.
    InstallEac,
    /// The old launcher's per-machine install (`legacy::retire_machine_installs`).
    RetireOldLauncherMachine,
    /// The harmful all-users compatibility settings of the launcher's exes, by exe name only.
    CleanAllUsersCompat,
    /// Windows Firewall rules for the client exes of the fixed channel folders where a client is
    /// installed: in the player's client folder and inside the retail folders the machine's
    /// records name. The job names no path (`platform::firewall`).
    AllowFirewall,
}

/// `jobs.json`: the job names as plain strings (no other shape of a job is accepted).
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct JobList {
    jobs: Vec<String>,
}

impl Job {
    pub fn as_str(self) -> &'static str {
        match self {
            Job::InstallRuntime => "install_runtime",
            Job::GrantGeneralsFolderAccess => "grant_generals_folder_access",
            Job::GrantZeroHourFolderAccess => "grant_zero_hour_folder_access",
            Job::InstallEac => "install_eac",
            Job::RetireOldLauncherMachine => "retire_old_launcher_machine",
            Job::CleanAllUsersCompat => "clean_all_users_compat",
            Job::AllowFirewall => "allow_firewall",
        }
    }

    /// The game whose folders a folder access job opens.
    pub fn folder_access_game(self) -> Option<crate::game::detect::Game> {
        match self {
            Job::GrantGeneralsFolderAccess => Some(crate::game::detect::Game::Generals),
            Job::GrantZeroHourFolderAccess => Some(crate::game::detect::Game::ZeroHour),
            _ => None,
        }
    }

    pub fn folder_access(game: crate::game::detect::Game) -> Self {
        match game {
            crate::game::detect::Game::Generals => Job::GrantGeneralsFolderAccess,
            crate::game::detect::Game::ZeroHour => Job::GrantZeroHourFolderAccess,
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        [
            Job::InstallRuntime,
            Job::GrantGeneralsFolderAccess,
            Job::GrantZeroHourFolderAccess,
            Job::InstallEac,
            Job::RetireOldLauncherMachine,
            Job::CleanAllUsersCompat,
            Job::AllowFirewall,
        ]
        .into_iter()
        .find(|job| job.as_str() == name)
    }
}

/// The result of one job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobResult {
    pub job: Job,
    pub ok: bool,
    #[serde(default)]
    pub restart_required: bool,
    #[serde(default)]
    pub message: Option<String>,
    /// Folder access jobs list each folder of the machine's records, granted or skipped, with the reason.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<crate::game::folder_access::FolderGrant>,
}

/// `<staging>\jobs-result.json`: one result per job that ran, or why none ran.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobsReport {
    pub jobs: Vec<JobResult>,
    /// Set when the list was refused or the helper may not run here. No job ran then.
    #[serde(default)]
    pub error: Option<String>,
}

impl JobResult {
    pub(super) fn succeeded(job: Job, restart_required: bool) -> Self {
        Self {
            job,
            ok: true,
            restart_required,
            message: None,
            folders: Vec::new(),
        }
    }
}

impl JobsReport {
    pub fn succeeded(&self) -> bool {
        self.error.is_none() && self.jobs.iter().all(|job| job.ok)
    }

    pub fn restart_required(&self) -> bool {
        self.jobs.iter().any(|job| job.restart_required)
    }
}

/// A job list is not empty, and holds known jobs, each once, in the fixed order.
pub fn validate_jobs(jobs: &[Job]) -> Result<(), UpdateError> {
    if jobs.is_empty() {
        return Err(invalid("The job list is empty."));
    }
    if !jobs.windows(2).all(|pair| pair[0] < pair[1]) {
        return Err(invalid(
            "The job list must name each job once, in the fixed order.",
        ));
    }
    Ok(())
}

/// Writes `<staging>\jobs.json` (setup, before the prompt).
pub fn write_jobs(staging: &Path, jobs: &[Job]) -> io::Result<()> {
    validate_jobs(jobs).map_err(io::Error::other)?;
    let json = serde_json::to_vec_pretty(&JobList {
        jobs: jobs.iter().map(|job| job.as_str().to_owned()).collect(),
    })
    .map_err(io::Error::other)?;
    fsutil::atomic_write(&staging.join(JOBS_FILE), &json)
}

pub(super) fn read_jobs(staging: &Path) -> Result<Vec<Job>, UpdateError> {
    let bytes = fsutil::read_limited(&staging.join(JOBS_FILE), JOBS_LIMIT)?;
    let list: JobList = serde_json::from_slice(&bytes)
        .map_err(|error| invalid(format!("The job list is invalid: {error}")))?;
    let jobs = list
        .jobs
        .iter()
        .map(|name| Job::parse(name).ok_or_else(|| invalid(format!("Unknown setup job {name:?}"))))
        .collect::<Result<Vec<_>, _>>()?;
    validate_jobs(&jobs)?;
    Ok(jobs)
}

/// Reads `<staging>\jobs-result.json` (setup, after the helper exited).
pub fn read_jobs_report(staging: &Path) -> Option<JobsReport> {
    let bytes = fsutil::read_limited(&staging.join(JOBS_RESULT_FILE), 64 * 1024).ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The folder access job sits after the runtime and before Easy Anti-Cheat, and the existing jobs keep their names and order.
    #[test]
    fn the_folder_access_job_has_its_fixed_place_in_the_order() {
        assert_eq!(
            Job::parse("grant_zero_hour_folder_access"),
            Some(Job::GrantZeroHourFolderAccess)
        );
        assert_eq!(
            Job::GrantZeroHourFolderAccess.as_str(),
            "grant_zero_hour_folder_access"
        );
        assert!(
            validate_jobs(&[
                Job::InstallRuntime,
                Job::GrantZeroHourFolderAccess,
                Job::InstallEac,
                Job::RetireOldLauncherMachine
            ])
            .is_ok()
        );
        assert!(validate_jobs(&[Job::GrantZeroHourFolderAccess, Job::InstallRuntime]).is_err());
        assert!(validate_jobs(&[Job::InstallEac, Job::GrantZeroHourFolderAccess]).is_err());
        assert!(
            validate_jobs(&[
                Job::GrantZeroHourFolderAccess,
                Job::GrantZeroHourFolderAccess
            ])
            .is_err()
        );
        assert_eq!(
            Job::parse("grant_generals_folder_access"),
            Some(Job::GrantGeneralsFolderAccess)
        );
        assert!(
            validate_jobs(&[
                Job::InstallRuntime,
                Job::GrantGeneralsFolderAccess,
                Job::GrantZeroHourFolderAccess,
                Job::InstallEac
            ])
            .is_ok()
        );
        assert!(
            validate_jobs(&[
                Job::GrantZeroHourFolderAccess,
                Job::GrantGeneralsFolderAccess
            ])
            .is_err()
        );
        assert_eq!(Job::parse("grant_game_folder_access"), None);
        for (job, name) in [
            (Job::InstallRuntime, "install_runtime"),
            (Job::InstallEac, "install_eac"),
            (Job::RetireOldLauncherMachine, "retire_old_launcher_machine"),
        ] {
            assert_eq!((job.as_str(), Job::parse(name)), (name, Some(job)));
        }
        assert!(validate_jobs(&[Job::InstallRuntime, Job::InstallEac]).is_ok());
    }
}
