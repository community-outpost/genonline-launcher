//! The elevated update helper: the same `genonline_launcher.exe`, copied into the staging folder and started
//! through `runas` (spec 4.5, 15 and 16(b)).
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
//! installs the EOS plugin even when its folder is missing; the launcher always writes it, and a
//! command line without it (a launcher from before EOS P2P) means false.
//!
//! `--apply-jobs` (setup's one administrator prompt, LAUNCHER_LIFECYCLE §1.1 and §4) runs every
//! administrator job of the install in one elevated run: the job list is read from
//! `<staging>\jobs.json` (never from the command line), checked (known jobs, each once, in the
//! fixed order) and applied in that order; one job failing never undoes another. The result goes
//! to `<staging>\jobs-result.json`. It neither waits for nor relaunches the launcher: setup stays
//! open and waits for the helper to exit. Only verified staged files run: the runtime is checked
//! against the embedded pin, and Easy Anti-Cheat runs from its installed service or from the
//! setup staged in `<staging>\eac\`, never from a game folder.
//!
//! `--serve-jobs` (onboarding's prompt first, LAUNCHER_LIFECYCLE §1.1) is started right after the
//! Install click, before anything is downloaded. It runs the same jobs from the same fixed staged
//! places with the same checks, but takes them one at a time over a named pipe (`jobpipe`) while
//! setup downloads: only from the launcher process that started it (`--parent-pid`), never a
//! path, and replies with each job's result. It ends on `done`, a disconnect, the launcher
//! exiting or 30 minutes without a message, and writes no result file.

use super::{
    AREA, UpdateError,
    apply::{self, ApplyEnv, ApplyRequest, EacInstaller, Mode},
    journal::{self, Recovery, UpdateLock},
    result::{self, UpdateResult},
    runtime::{self, RuntimeRunner, SystemRuntimeRunner},
};
use crate::{
    config::{GameRuntime, UpdaterSettings},
    controlbar::ControlBarPro,
    fsutil, log,
    paths::AppPaths,
    restart, unelevated,
    vcruntime::{self, RuntimeAction, RuntimeOutcome, RuntimeReport},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
};

pub const APPLY_UPDATE: &str = "--apply-update";
pub const APPLY_INITIAL_SETUP: &str = "--apply-initial-game-setup";
pub const RECOVER_UPDATE: &str = "--recover-update";
/// Installs only the Visual C++ runtime (no game update pending).
pub const INSTALL_RUNTIME: &str = "--install-runtime";
/// Every administrator job of setup in one elevated run (`<staging>\jobs.json`).
pub const APPLY_JOBS: &str = "--apply-jobs";
/// The same jobs, sent one at a time over setup's pipe (`jobpipe`).
pub const SERVE_JOBS: &str = "--serve-jobs";
/// The job list and its result, inside the staging folder.
pub const JOBS_FILE: &str = "jobs.json";
pub const JOBS_RESULT_FILE: &str = "jobs-result.json";
/// The staged Easy Anti-Cheat setup: `<staging>\eac\EasyAntiCheat_EOS_Setup.exe`.
pub const EAC_DIR: &str = "eac";
pub const EAC_SETUP: &str = "EasyAntiCheat_EOS_Setup.exe";
const JOBS_LIMIT: u64 = 4 * 1024;
/// The helper copy must have exactly this name (`ValidateTrackedSetupPaths`).
pub const HELPER_EXE: &str = "genonline_launcher.exe";
/// Exit codes: success, failure, restart required (tracked), tracked failure (`ERROR_INSTALL_FAILURE`).
pub const EXIT_OK: i32 = 0;
pub const EXIT_FAILED: i32 = 1;
pub const EXIT_RESTART_REQUIRED: i32 = 3010;
pub const EXIT_TRACKED_FAILED: i32 = 1603;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HelperCommand {
    Apply {
        request: ApplyRequest,
        /// Interactive only.
        restart_executable: Option<PathBuf>,
        parent_pid: Option<u32>,
        data_dir: Option<PathBuf>,
        /// "Update and play": reported in the result file when the update succeeds.
        play_after: bool,
        /// Run the staged Visual C++ runtime after the files committed (interactive only).
        runtime: Option<RuntimeAction>,
        /// A repair: a leftover journal that cannot be used is set aside instead of stopping
        /// the update (`--set-aside-journal`, interactive only).
        set_aside_journal: bool,
    },
    /// Only the Visual C++ runtime, from `<staging>\runtime\`.
    InstallRuntime {
        staging: PathBuf,
        action: RuntimeAction,
        restart_executable: PathBuf,
        parent_pid: u32,
        data_dir: Option<PathBuf>,
    },
    Recover {
        target: PathBuf,
        documents: PathBuf,
        restart_executable: Option<PathBuf>,
        data_dir: Option<PathBuf>,
    },
    /// Setup's administrator jobs, listed in `<staging>\jobs.json`.
    ApplyJobs {
        staging: PathBuf,
        data_dir: Option<PathBuf>,
    },
    /// Setup's administrator jobs, sent over the pipe `pipe` by the launcher `parent_pid`.
    ServeJobs {
        staging: PathBuf,
        pipe: String,
        parent_pid: u32,
        data_dir: Option<PathBuf>,
    },
}

/// One administrator job of setup, in the order they run (LAUNCHER_LIFECYCLE §1.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Job {
    /// The pinned Visual C++ runtime from `<staging>\runtime\` (verified again); always first.
    InstallRuntime,
    /// `Users` gets Modify on the Generals folders that the machine's administrator-only records
    /// name (`acl`, LAUNCHER_LIFECYCLE §4.1). The job names the game, never a path: the helper
    /// finds the folders itself.
    GrantGeneralsFolderAccess,
    /// The same for the Zero Hour folders.
    GrantZeroHourFolderAccess,
    /// Easy Anti-Cheat: its installed service, else the setup staged in `<staging>\eac\`.
    InstallEac,
    /// The old launcher's per-machine install (`legacy::retire_machine_installs`).
    RetireOldLauncherMachine,
    /// The once-only cleanup of legacy Generals Online files from a retail game folder that needs
    /// administrator rights (PATCH_FORMAT 13.1 step 5): the list is staged in
    /// `<staging>\quarantine.json` (`updater::v2::cleanup::stage_request`), the folder must be one
    /// the machine's records name for that game, every file is checked again to be a legacy file
    /// of it, and the files are moved to the quarantine. Always last.
    QuarantineLegacyFiles,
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
            Job::QuarantineLegacyFiles => "quarantine_legacy_files",
        }
    }

    /// The game whose folders a folder access job opens.
    pub fn folder_access_game(self) -> Option<crate::detect::Game> {
        match self {
            Job::GrantGeneralsFolderAccess => Some(crate::detect::Game::Generals),
            Job::GrantZeroHourFolderAccess => Some(crate::detect::Game::ZeroHour),
            _ => None,
        }
    }

    /// The folder access job of `game`.
    pub fn folder_access(game: crate::detect::Game) -> Self {
        match game {
            crate::detect::Game::Generals => Job::GrantGeneralsFolderAccess,
            crate::detect::Game::ZeroHour => Job::GrantZeroHourFolderAccess,
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        [
            Job::InstallRuntime,
            Job::GrantGeneralsFolderAccess,
            Job::GrantZeroHourFolderAccess,
            Job::InstallEac,
            Job::RetireOldLauncherMachine,
            Job::QuarantineLegacyFiles,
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
    /// The folder access jobs: each folder of the machine's records, granted or skipped and
    /// why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<crate::acl::FolderGrant>,
}

/// `<staging>\jobs-result.json`: one result per job that ran, or why none ran.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobsReport {
    pub jobs: Vec<JobResult>,
    /// Set when the list was refused or the helper may not run here; no job ran then.
    #[serde(default)]
    pub error: Option<String>,
}

impl JobResult {
    fn succeeded(job: Job, restart_required: bool) -> Self {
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
    /// Every listed job ran and succeeded.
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

fn read_jobs(staging: &Path) -> Result<Vec<Job>, UpdateError> {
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

/// True when the first argument selects a helper mode (case-insensitive, as
/// `IsApplyUpdateInvocation`).
pub fn is_helper_invocation(args: &[OsString]) -> bool {
    args.first().is_some_and(|first| {
        let first = first.to_string_lossy();
        [
            APPLY_UPDATE,
            APPLY_INITIAL_SETUP,
            RECOVER_UPDATE,
            INSTALL_RUNTIME,
            APPLY_JOBS,
            SERVE_JOBS,
        ]
        .iter()
        .any(|mode| first.eq_ignore_ascii_case(mode))
    })
}

fn invalid(message: impl Into<String>) -> UpdateError {
    UpdateError::InvalidArguments(message.into())
}

/// `ParseOptions`: pairs, case-insensitive names, the last value wins; a trailing odd argument
/// is ignored.
fn parse_options(values: &[OsString]) -> HashMap<String, OsString> {
    let mut options = HashMap::new();
    for pair in values.as_chunks::<2>().0 {
        options.insert(pair[0].to_string_lossy().to_lowercase(), pair[1].clone());
    }
    options
}

/// `GetRequiredOption`: present and not blank.
fn required(options: &HashMap<String, OsString>, name: &str) -> Result<OsString, UpdateError> {
    options
        .get(name)
        .filter(|v| !v.to_string_lossy().trim().is_empty())
        .cloned()
        .ok_or_else(|| invalid(format!("Missing updater option: {name}")))
}

/// `true` / `false`, case-insensitive, surrounding white space allowed.
fn parse_bool(value: &OsStr) -> Option<bool> {
    let value = value.to_string_lossy();
    let value = value.trim();
    if value.eq_ignore_ascii_case("true") {
        Some(true)
    } else if value.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

/// An optional boolean option: absent or not a boolean `true` is false.
fn flag(options: &HashMap<String, OsString>, name: &str) -> bool {
    options
        .get(name)
        .and_then(|value| parse_bool(value))
        .unwrap_or(false)
}

fn parse_pid(value: &OsStr) -> Result<u32, UpdateError> {
    value
        .to_string_lossy()
        .trim()
        .parse::<u32>()
        .map_err(|_| invalid("The parent process id is invalid."))
}

fn optional_path(options: &HashMap<String, OsString>, name: &str) -> Option<PathBuf> {
    options
        .get(name)
        .filter(|v| !v.to_string_lossy().trim().is_empty())
        .map(PathBuf::from)
}

pub fn parse(args: &[OsString]) -> Result<HelperCommand, UpdateError> {
    let Some(first) = args.first().map(|a| a.to_string_lossy().into_owned()) else {
        return Err(invalid("No helper mode was given."));
    };
    if first == APPLY_INITIAL_SETUP {
        // `ApplyInitialGameUpdateAsync`: strict shape.
        let options = parse_options(&args[1..]);
        let allowed = [
            "--staging",
            "--target",
            "--documents",
            "--version",
            "--install-eac",
        ];
        let exact_names = args[1..]
            .as_chunks::<2>()
            .0
            .iter()
            .all(|pair| allowed.contains(&pair[0].to_string_lossy().as_ref()));
        if args.len() != 11 || options.len() != allowed.len() || !exact_names {
            return Err(invalid("The tracked game setup options are invalid."));
        }
        let install_eac = parse_bool(&required(&options, "--install-eac")?)
            .ok_or_else(|| invalid("The tracked game setup choices are invalid."))?;
        return Ok(HelperCommand::Apply {
            request: ApplyRequest {
                staging: required(&options, "--staging")?.into(),
                target: required(&options, "--target")?.into(),
                documents: required(&options, "--documents")?.into(),
                version: required(&options, "--version")?
                    .to_string_lossy()
                    .into_owned(),
                install_eac,
                // The tracked setup has no EOS P2P argument; Setup's choice reaches the client
                // through client.json, and Easy Anti-Cheat keeps the plugin anyway.
                install_eos: false,
                mode: Mode::Tracked,
            },
            restart_executable: None,
            parent_pid: None,
            data_dir: None,
            play_after: false,
            runtime: None,
            set_aside_journal: false,
        });
    }
    let options = parse_options(&args[1..]);
    if first.eq_ignore_ascii_case(APPLY_UPDATE) {
        let parent_pid = parse_pid(&required(&options, "--parent-pid")?)?;
        return Ok(HelperCommand::Apply {
            request: ApplyRequest {
                staging: required(&options, "--staging")?.into(),
                target: required(&options, "--target")?.into(),
                documents: required(&options, "--documents")?.into(),
                version: required(&options, "--version")?
                    .to_string_lossy()
                    .into_owned(),
                // Interactive: anything but "true" is false.
                install_eac: parse_bool(&required(&options, "--install-eac")?).unwrap_or(false),
                // Absent in command lines from launchers before EOS P2P.
                install_eos: flag(&options, "--install-eos"),
                mode: Mode::Interactive,
            },
            restart_executable: Some(required(&options, "--restart-executable")?.into()),
            parent_pid: Some(parent_pid),
            data_dir: optional_path(&options, "--data-dir"),
            play_after: flag(&options, "--play-after"),
            // An unknown value means no runtime step (never a guess).
            runtime: options
                .get("--runtime-action")
                .and_then(|value| RuntimeAction::parse(&value.to_string_lossy())),
            // Absent in every plain update and in launchers before it.
            set_aside_journal: flag(&options, "--set-aside-journal"),
        });
    }
    if first.eq_ignore_ascii_case(INSTALL_RUNTIME) {
        let pid = required(&options, "--parent-pid")?;
        let action = required(&options, "--action")?;
        return Ok(HelperCommand::InstallRuntime {
            staging: required(&options, "--staging")?.into(),
            action: RuntimeAction::parse(&action.to_string_lossy())
                .ok_or_else(|| invalid("The runtime action is invalid."))?,
            restart_executable: required(&options, "--restart-executable")?.into(),
            parent_pid: parse_pid(&pid)?,
            data_dir: optional_path(&options, "--data-dir"),
        });
    }
    if first.eq_ignore_ascii_case(APPLY_JOBS) {
        return Ok(HelperCommand::ApplyJobs {
            staging: required(&options, "--staging")?.into(),
            data_dir: optional_path(&options, "--data-dir"),
        });
    }
    if first.eq_ignore_ascii_case(SERVE_JOBS) {
        let pipe = required(&options, "--pipe")?.to_string_lossy().into_owned();
        if !crate::jobpipe::is_pipe_name(&pipe) {
            return Err(invalid("The setup pipe name is invalid."));
        }
        return Ok(HelperCommand::ServeJobs {
            staging: required(&options, "--staging")?.into(),
            pipe,
            parent_pid: parse_pid(&required(&options, "--parent-pid")?)?,
            data_dir: optional_path(&options, "--data-dir"),
        });
    }
    if first.eq_ignore_ascii_case(RECOVER_UPDATE) {
        return Ok(HelperCommand::Recover {
            target: required(&options, "--target")?.into(),
            documents: required(&options, "--documents")?.into(),
            restart_executable: optional_path(&options, "--restart-executable"),
            data_dir: optional_path(&options, "--data-dir"),
        });
    }
    Err(invalid(format!("Unknown helper mode {first}")))
}

/// `CreateApplyStartInfo` (interactive): the argument list for `--apply-update`.
pub fn apply_arguments(
    request: &ApplyRequest,
    restart_executable: &Path,
    parent_pid: u32,
    data_dir: Option<&Path>,
    play_after: bool,
) -> Vec<OsString> {
    apply_arguments_with_runtime(
        request,
        restart_executable,
        parent_pid,
        data_dir,
        play_after,
        None,
    )
}

/// `apply_arguments` plus the optional `--runtime-action` pair, appended last so the base
/// argument list keeps its shape.
pub fn apply_arguments_with_runtime(
    request: &ApplyRequest,
    restart_executable: &Path,
    parent_pid: u32,
    data_dir: Option<&Path>,
    play_after: bool,
    runtime: Option<RuntimeAction>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![APPLY_UPDATE.into()];
    let mut add = |name: &str, value: OsString| {
        args.push(name.into());
        args.push(value);
    };
    add("--staging", request.staging.clone().into());
    add("--target", request.target.clone().into());
    add("--documents", request.documents.clone().into());
    add("--version", request.version.clone().into());
    add(
        "--install-eac",
        if request.install_eac { "True" } else { "False" }.into(),
    );
    add(
        "--install-eos",
        if request.install_eos { "True" } else { "False" }.into(),
    );
    add("--restart-executable", restart_executable.into());
    add("--parent-pid", parent_pid.to_string().into());
    if let Some(dir) = data_dir {
        add("--data-dir", dir.into());
    }
    if play_after {
        add("--play-after", "True".into());
    }
    if let Some(action) = runtime {
        add("--runtime-action", action.as_str().into());
    }
    args
}

/// The optional `--set-aside-journal True` pair a repair appends to the `--apply-update`
/// arguments (after everything else, so the base list keeps its shape).
pub fn set_aside_journal_arguments() -> [OsString; 2] {
    ["--set-aside-journal".into(), "True".into()]
}

/// `--install-runtime` arguments.
pub fn install_runtime_arguments(
    staging: &Path,
    action: RuntimeAction,
    restart_executable: &Path,
    parent_pid: u32,
    data_dir: Option<&Path>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![INSTALL_RUNTIME.into()];
    args.extend(["--staging".into(), staging.into()]);
    args.extend(["--action".into(), action.as_str().into()]);
    args.extend(["--restart-executable".into(), restart_executable.into()]);
    args.extend(["--parent-pid".into(), parent_pid.to_string().into()]);
    if let Some(dir) = data_dir {
        args.extend(["--data-dir".into(), dir.into()]);
    }
    args
}

/// `--apply-jobs` arguments: only the staging folder (the jobs are in its `jobs.json`).
pub fn apply_jobs_arguments(staging: &Path, data_dir: Option<&Path>) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![APPLY_JOBS.into()];
    args.extend(["--staging".into(), staging.into()]);
    if let Some(dir) = data_dir {
        args.extend(["--data-dir".into(), dir.into()]);
    }
    args
}

/// `--serve-jobs` arguments: the staging folder, the pipe and the launcher's process id.
pub fn serve_jobs_arguments(
    staging: &Path,
    pipe: &str,
    parent_pid: u32,
    data_dir: Option<&Path>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![SERVE_JOBS.into()];
    args.extend(["--staging".into(), staging.into()]);
    args.extend(["--pipe".into(), pipe.into()]);
    args.extend(["--parent-pid".into(), parent_pid.to_string().into()]);
    if let Some(dir) = data_dir {
        args.extend(["--data-dir".into(), dir.into()]);
    }
    args
}

/// `--recover-update` arguments.
pub fn recover_arguments(
    target: &Path,
    documents: &Path,
    restart_executable: Option<&Path>,
    data_dir: Option<&Path>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![RECOVER_UPDATE.into()];
    args.extend(["--target".into(), target.into()]);
    args.extend(["--documents".into(), documents.into()]);
    if let Some(exe) = restart_executable {
        args.extend(["--restart-executable".into(), exe.into()]);
    }
    if let Some(dir) = data_dir {
        args.extend(["--data-dir".into(), dir.into()]);
    }
    args
}

/// Starts a program elevated (UAC). Returns once the process was created; a declined prompt is
/// an `io::Error` with `raw_os_error() == Some(1223)`. Tests run the helper in-process instead.
pub trait Elevator: Send + Sync {
    fn launch(&self, program: &Path, args: &[OsString], working_dir: &Path) -> io::Result<()>;

    /// Like `launch`, then waits for the process to exit and returns its exit code (setup's
    /// `--apply-jobs`). Elevators that cannot wait refuse.
    fn launch_and_wait(
        &self,
        program: &Path,
        args: &[OsString],
        working_dir: &Path,
    ) -> io::Result<i32> {
        let _ = (program, args, working_dir);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "This elevator cannot wait for the helper",
        ))
    }

    /// Like `launch`, keeping the process to watch it (setup's `--serve-jobs`: its pipe must be
    /// served by exactly this process). Elevators that cannot keep it refuse.
    fn launch_held(
        &self,
        program: &Path,
        args: &[OsString],
        working_dir: &Path,
    ) -> io::Result<Box<dyn ElevatedProcess>> {
        let _ = (program, args, working_dir);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "This elevator cannot keep the helper process",
        ))
    }
}

/// An elevated process started by [`Elevator::launch_held`].
pub trait ElevatedProcess: Send + Sync {
    fn pid(&self) -> u32;
    /// The exit code once the process has exited.
    fn exit_code(&self) -> Option<i32>;
    /// Waits up to `timeout` (forever with `None`) and returns the exit code if it exited.
    fn wait(&self, timeout: Option<std::time::Duration>) -> Option<i32>;
}

/// `ShellExecuteExW` with the `runas` verb: always asks for elevation, even when the game folder
/// is writable (spec 16(b)).
pub struct RunasElevator;

/// Quotes one argument for `CommandLineToArgvW` (backslashes before a quote are doubled).
pub fn quote_argument(arg: &OsStr) -> String {
    let arg = arg.to_string_lossy();
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\u{b}', '"']) {
        return arg.into_owned();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

impl Elevator for RunasElevator {
    #[cfg(windows)]
    fn launch(&self, program: &Path, args: &[OsString], working_dir: &Path) -> io::Result<()> {
        runas(program, args, working_dir, false).map(drop)
    }

    #[cfg(windows)]
    fn launch_and_wait(
        &self,
        program: &Path,
        args: &[OsString],
        working_dir: &Path,
    ) -> io::Result<i32> {
        runas(program, args, working_dir, true)
    }

    #[cfg(windows)]
    fn launch_held(
        &self,
        program: &Path,
        args: &[OsString],
        working_dir: &Path,
    ) -> io::Result<Box<dyn ElevatedProcess>> {
        match runas_process(program, args, working_dir)? {
            Some(process) => Ok(Box::new(process)),
            None => Err(io::Error::other("The helper process cannot be watched")),
        }
    }

    #[cfg(not(windows))]
    fn launch(&self, _program: &Path, _args: &[OsString], _working_dir: &Path) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Elevation is only available on Windows",
        ))
    }
}

/// `ShellExecuteExW` with the `runas` verb; with `wait`, waits for the process and returns its
/// exit code (0 otherwise).
#[cfg(windows)]
fn runas(program: &Path, args: &[OsString], working_dir: &Path, wait: bool) -> io::Result<i32> {
    match runas_process(program, args, working_dir)? {
        Some(process) if wait => process.wait(None).ok_or_else(io::Error::last_os_error),
        None if wait => Err(io::Error::other("The helper process cannot be waited for")),
        _ => Ok(0),
    }
}

/// An elevated process started through `runas`; the handle is closed once, when dropped.
#[cfg(windows)]
struct RunasProcess(std::os::windows::io::OwnedHandle);

#[cfg(windows)]
impl ElevatedProcess for RunasProcess {
    fn pid(&self) -> u32 {
        use std::os::windows::io::AsRawHandle;
        // SAFETY: a valid process handle.
        unsafe { windows_sys::Win32::System::Threading::GetProcessId(self.0.as_raw_handle()) }
    }

    fn exit_code(&self) -> Option<i32> {
        self.wait(Some(std::time::Duration::ZERO))
    }

    fn wait(&self, timeout: Option<std::time::Duration>) -> Option<i32> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::{
            Foundation::WAIT_OBJECT_0,
            System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
        };
        let millis = timeout.map_or(INFINITE, |timeout| {
            u32::try_from(timeout.as_millis()).map_or(INFINITE - 1, |ms| ms.min(INFINITE - 1))
        });
        let mut exit_code: u32 = 0;
        // SAFETY: a valid process handle owned by `self`.
        unsafe {
            if WaitForSingleObject(self.0.as_raw_handle(), millis) != WAIT_OBJECT_0
                || GetExitCodeProcess(self.0.as_raw_handle(), &mut exit_code) == 0
            {
                return None;
            }
        }
        // Exit codes are DWORDs; the helper's are small, a crash code wraps like .NET's.
        Some(exit_code as i32)
    }
}

/// Starts `program` elevated and returns its process (`None` when Windows gave no handle).
#[cfg(windows)]
fn runas_process(
    program: &Path,
    args: &[OsString],
    working_dir: &Path,
) -> io::Result<Option<RunasProcess>> {
    use std::os::windows::{ffi::OsStrExt, io::FromRawHandle};
    use windows_sys::Win32::{
        Foundation::GetLastError,
        UI::{
            Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    };
    fn wide(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    }
    let parameters: Vec<String> = args.iter().map(|a| quote_argument(a)).collect();
    let verb = wide("runas".as_ref());
    let file = wide(program.as_os_str());
    let directory = wide(working_dir.as_os_str());
    let parameters = wide(parameters.join(" ").as_ref());
    // SAFETY: a zeroed SHELLEXECUTEINFOW is valid once `cbSize` and the fields below are set;
    // every pointer refers to a NUL-terminated buffer that outlives the call, and the returned
    // process handle is owned exactly once.
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = u32::try_from(std::mem::size_of::<SHELLEXECUTEINFOW>()).unwrap_or(0);
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = parameters.as_ptr();
        info.lpDirectory = directory.as_ptr();
        info.nShow = SW_SHOWNORMAL;
        if ShellExecuteExW(&mut info) == 0 {
            return Err(io::Error::from_raw_os_error(
                i32::try_from(GetLastError()).unwrap_or(i32::MAX),
            ));
        }
        Ok((!info.hProcess.is_null()).then(|| {
            RunasProcess(std::os::windows::io::OwnedHandle::from_raw_handle(
                info.hProcess,
            ))
        }))
    }
}

/// What the helper needs from the machine; faked in tests.
pub trait HelperSystem {
    /// Waits until the launcher that started the helper has exited.
    fn wait_for_exit(&self, pid: u32);
    fn current_exe(&self) -> Option<PathBuf>;
    fn game_running(&self) -> bool;
    fn eac(&self) -> &dyn EacInstaller;
    /// Runs the Visual C++ redistributable.
    fn runtime_runner(&self) -> &dyn RuntimeRunner;
    /// The pin the staged redistributable is checked against (the embedded configuration;
    /// tests substitute their own).
    fn game_runtime(&self) -> Result<GameRuntime, UpdateError> {
        UpdaterSettings::load_validated()
            .map(|settings| settings.game_runtime.for_this_system())
            .map_err(|error| invalid(error.to_string()))
    }
    /// Starts the launcher again (`TryRestartLauncher`).
    fn relaunch(&self, executable: &Path, data_dir: Option<&Path>) -> io::Result<()>;
    /// The last resort when the launcher cannot be relaunched to show a failure.
    fn show_error(&self, message: &str);
    /// Removes the per-machine installs this launcher replaces (`legacy::retire_machine_installs`).
    fn retire_legacy_installs(&self);
    /// The installed Easy Anti-Cheat service executable (under Program Files, which only
    /// administrators can change), when present. It takes the setup's arguments.
    fn eac_service_setup(&self) -> Option<PathBuf> {
        crate::eac::EacLocations::service_setup()
    }
    /// Verifies the opened Easy Anti-Cheat setup before it runs elevated: Authenticode, the setup
    /// signed by `EasyAntiCheat Oy` and the installed service by `Epic Games Inc.`
    /// (`eac::check_signer`).
    fn verify_eac_setup(&self, setup: &std::fs::File, path: &Path) -> Result<(), String> {
        crate::eac::verify_setup_signature(setup, path)
    }
    /// `--serve-jobs`: the exe of the process that connected is the launcher this helper was
    /// copied from (the same bytes as the helper's own exe).
    fn is_launcher_image(&self, image: &Path) -> bool {
        self.current_exe()
            .is_some_and(|own| crate::jobpipe::same_contents(&own, image))
    }
    /// The machine's install records the folder access jobs read (`HKLM` only).
    fn machine_records(&self) -> &dyn crate::detect::Sources {
        &crate::detect::MachineRecords
    }
    /// `quarantine_legacy_files` (PATCH_FORMAT 13.1 step 5): whether users without administrator
    /// rights can rename the held retail folder or a folder above it
    /// (`fsutil::renamable_by_non_admins`); such a folder is refused. The real check always, the
    /// `--data-dir` sandbox included; tests substitute their own.
    fn renamable_by_non_admins(&self, folder: &fsutil::HeldRoot) -> io::Result<bool> {
        fsutil::renamable_by_non_admins(folder)
    }
    /// Reads and changes game folder access (`acl`).
    fn folder_access(&self) -> &dyn crate::acl::FolderAccess {
        &crate::acl::SystemFolderAccess
    }
    /// `--serve-jobs`: how long to wait for setup to connect, and for each message.
    fn serve_timeouts(&self) -> (std::time::Duration, std::time::Duration) {
        (
            crate::jobpipe::CONNECT_TIMEOUT,
            crate::jobpipe::IDLE_TIMEOUT,
        )
    }
}

/// The real machine.
pub struct SystemHelper {
    eac: apply::SystemEacInstaller,
    runtime: SystemRuntimeRunner,
}

impl SystemHelper {
    pub fn new() -> Self {
        Self {
            eac: apply::SystemEacInstaller,
            runtime: SystemRuntimeRunner,
        }
    }
}

impl Default for SystemHelper {
    fn default() -> Self {
        Self::new()
    }
}

impl HelperSystem for SystemHelper {
    fn wait_for_exit(&self, pid: u32) {
        wait_for_process_exit(pid);
    }

    fn current_exe(&self) -> Option<PathBuf> {
        std::env::current_exe().ok()
    }

    fn game_running(&self) -> bool {
        crate::process::is_game_running(&crate::process::SystemProcessTable)
    }

    fn eac(&self) -> &dyn EacInstaller {
        &self.eac
    }

    fn runtime_runner(&self) -> &dyn RuntimeRunner {
        &self.runtime
    }

    fn relaunch(&self, executable: &Path, data_dir: Option<&Path>) -> io::Result<()> {
        // The helper is elevated: the launcher must not inherit that token (nor, with an
        // over-the-shoulder administrator, that account), so it starts as the shell user.
        let request = relaunch_request(executable, data_dir);
        unelevated::launch_unelevated(&unelevated::SystemPlatform, &request).map(drop)
    }

    fn show_error(&self, message: &str) {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("Generals Online update")
            .set_description(format!("The update could not be completed\n\n{message}"))
            .show();
    }

    fn retire_legacy_installs(&self) {
        crate::legacy::retire_machine_installs();
    }
}

/// The elevated helper retires the old per-machine install after an update succeeded: it now owns
/// the game files that install put there. Never inside a `--data-dir` sandbox, which must not
/// touch the real machine.
fn should_retire_legacy(update_succeeded: bool, data_dir: Option<&Path>) -> bool {
    update_succeeded && data_dir.is_none()
}

/// The relaunch command: the launcher's folder as working directory and the `--data-dir`
/// sandbox, if any. "Update and play" needs no argument: it travels in `last-update-result.json`.
fn relaunch_request(executable: &Path, data_dir: Option<&Path>) -> unelevated::Request {
    let mut args: Vec<OsString> = Vec::new();
    if let Some(dir) = data_dir {
        args.extend(["--data-dir".into(), dir.into()]);
    }
    unelevated::Request {
        program: executable.to_path_buf(),
        args,
        working_dir: executable.parent().map(Path::to_path_buf),
    }
}

/// `WaitForProcessExitAsync`: a process that cannot be opened has already exited.
#[cfg(windows)]
pub fn wait_for_process_exit(pid: u32) {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    // SAFETY: the handle is checked for null and closed exactly once.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return;
        }
        WaitForSingleObject(handle, INFINITE);
        CloseHandle(handle);
    }
}

#[cfg(not(windows))]
pub fn wait_for_process_exit(_pid: u32) {}

fn same_file_path(a: &Path, b: &Path) -> bool {
    fsutil::is_within_or_equal(a, b) && fsutil::is_within_or_equal(b, a)
}

/// The helper must run as `<staging>\helper\genonline_launcher.exe`, with no link on the staging path, the
/// helper folder or the payload (`ValidateTrackedSetupPaths`; checked in both modes here). A
/// runtime-only run has no payload (`payload == false`).
fn validate_helper_location(
    staging: &Path,
    current: Option<&Path>,
    payload: bool,
) -> Result<(), UpdateError> {
    let staging = std::path::absolute(staging)?;
    let expected = staging.join("helper").join(HELPER_EXE);
    let current = current.ok_or_else(|| invalid("The update helper path is unavailable."))?;
    if !same_file_path(current, &expected) {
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

/// The exit code of a job run: failed, restart required or ok.
fn jobs_exit_code(report: &JobsReport) -> i32 {
    if !report.succeeded() {
        EXIT_FAILED
    } else if report.restart_required() {
        EXIT_RESTART_REQUIRED
    } else {
        EXIT_OK
    }
}

/// `--serve-jobs`: serves setup's pipe (see `jobpipe` for the rules) and runs each job it names,
/// in order, from its fixed staged place with the checks of `--apply-jobs`.
fn execute_serve(
    staging: &Path,
    pipe: &str,
    parent_pid: u32,
    data_dir: Option<&Path>,
    system: &dyn HelperSystem,
) -> i32 {
    match serve_jobs(staging, pipe, parent_pid, data_dir, system) {
        Ok(report) => {
            if let Some(error) = &report.error {
                log::warning(AREA, &format!("The setup session ended early: {error}"));
            }
            jobs_exit_code(&report)
        }
        Err(error) => {
            log::error(AREA, "Setup jobs refused", &error);
            EXIT_FAILED
        }
    }
}

fn serve_jobs(
    staging: &Path,
    pipe: &str,
    parent_pid: u32,
    data_dir: Option<&Path>,
    system: &dyn HelperSystem,
) -> Result<JobsReport, UpdateError> {
    use crate::jobpipe::{self, Order, Reply, Request};
    validate_helper_location(staging, system.current_exe().as_deref(), false)?;
    if !jobpipe::is_pipe_name(pipe) {
        return Err(invalid("The setup pipe name is invalid."));
    }
    let paths = data_dir.map_or_else(AppPaths::system, AppPaths::with_data_dir);
    // Held for the whole session: the launcher's process id cannot be reused meanwhile.
    let parent = jobpipe::Process::open(parent_pid)
        .map_err(|error| invalid(format!("The launcher process cannot be opened: {error}")))?;
    let server = jobpipe::Server::create(pipe, &parent.user_sid()?).map_err(|error| {
        invalid(format!(
            "The setup pipe could not be created (another process may hold its name): {error}"
        ))
    })?;
    let (connect, idle) = system.serve_timeouts();
    server.accept(connect, &parent)?;
    let client = server.client_pid()?;
    if client != parent_pid {
        return Err(invalid(format!(
            "The setup pipe was opened by process {client}, not by the launcher {parent_pid}."
        )));
    }
    if !system.is_launcher_image(&parent.image()?) {
        return Err(invalid(
            "The launcher that connected is not the one this helper was copied from.",
        ));
    }
    log::info(AREA, "Setup connected; waiting for its jobs");
    let mut order = Order::default();
    let mut report = JobsReport::default();
    loop {
        let line = match server.read_line(idle, &parent) {
            Ok(Some(line)) => line,
            Ok(None) => {
                report.error = Some("The launcher disconnected.".to_owned());
                break;
            }
            Err(error) => {
                report.error = Some(error.to_string());
                if error.kind() == io::ErrorKind::InvalidData {
                    let _ = server.write_line(&Reply::error(error.to_string()).to_line());
                }
                break;
            }
        };
        let request = jobpipe::parse_request(&line).and_then(|request| match request {
            Request::Job(job) => order.admit(job).map(|()| request),
            Request::Done => Ok(request),
        });
        let job = match request {
            Ok(Request::Done) => break,
            Ok(Request::Job(job)) => job,
            Err(message) => {
                log::warning(AREA, &format!("Setup message refused: {message}"));
                let _ = server.write_line(&Reply::error(message.clone()).to_line());
                report.error = Some(message);
                break;
            }
        };
        // A job whose launcher is gone never runs.
        if !server.is_connected() {
            report.error = Some("The launcher disconnected before the job ran.".to_owned());
            break;
        }
        log::info(AREA, &format!("Setup job {job:?}"));
        let result = run_job(job, staging, data_dir, &paths, system);
        if let Some(message) = &result.message {
            log::warning(AREA, &format!("Setup job {job:?} failed: {message}"));
        }
        report.jobs.push(result.clone());
        if let Err(error) = server.write_line(&Reply::result(result).to_line()) {
            report.error = Some(format!("The result could not be sent: {error}"));
            break;
        }
    }
    Ok(report)
}

/// `--apply-jobs`: checks the helper location and the job list, runs every job in order (a
/// failure never stops or undoes the others) and writes `<staging>\jobs-result.json`.
fn execute_jobs(staging: &Path, data_dir: Option<&Path>, system: &dyn HelperSystem) -> i32 {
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

fn run_job(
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
        Job::RetireOldLauncherMachine => {
            // A `--data-dir` sandbox never touches the real machine.
            if data_dir.is_none() {
                system.retire_legacy_installs();
                // The Inno install's own launcher in the Zero Hour folders the machine's
                // administrator-only records name (never a folder from setup or the pipe).
                let folders: Vec<PathBuf> =
                    crate::detect::machine_game_folders(system.machine_records())
                        .into_iter()
                        .filter(|candidate| candidate.game == crate::detect::Game::ZeroHour)
                        .map(|candidate| candidate.path)
                        .collect();
                crate::legacy::remove_game_folder_launchers(&folders);
            }
            JobResult::succeeded(job, false)
        }
        Job::QuarantineLegacyFiles => quarantine_job(job, staging, data_dir, paths, system),
    }
}

/// `quarantine_legacy_files` (PATCH_FORMAT 13.1 step 5): moves the staged legacy files of one
/// retail game folder to the quarantine through `updater::v2::cleanup::apply_staged`. The folder
/// must be one of that game's folders in the machine's administrator-only records, or, in a
/// `--data-dir` sandbox, a folder inside the sandbox (never the real machine's), and one users
/// without administrator rights cannot rename (`HelperSystem::renamable_by_non_admins`, in the
/// sandbox too).
fn quarantine_job(
    job: Job,
    staging: &Path,
    data_dir: Option<&Path>,
    paths: &AppPaths,
    system: &dyn HelperSystem,
) -> JobResult {
    use crate::updater::v2::{V2Game, cleanup};
    let settings = match UpdaterSettings::load_validated() {
        Ok(settings) => settings,
        Err(error) => {
            return JobResult {
                ok: false,
                message: Some(error.to_string()),
                ..JobResult::succeeded(job, false)
            };
        }
    };
    let allowed = |folder: &Path, game: V2Game| match data_dir {
        Some(root) => fsutil::is_strictly_within(root, folder),
        None => crate::detect::machine_game_folders(system.machine_records())
            .into_iter()
            .any(|candidate| {
                V2Game::from(candidate.game) == game && same_file_path(&candidate.path, folder)
            }),
    };
    let renamable = |folder: &fsutil::HeldRoot| system.renamable_by_non_admins(folder);
    match cleanup::apply_staged(staging, paths, &settings, &allowed, &renamable) {
        Ok(result) if result.failed.is_empty() => JobResult::succeeded(job, false),
        Ok(result) => JobResult {
            ok: false,
            message: Some(format!(
                "{} legacy file(s) could not be moved: {}",
                result.failed.len(),
                result
                    .failed
                    .iter()
                    .map(|failed| format!("{} ({})", failed.path, failed.error))
                    .collect::<Vec<_>>()
                    .join("; ")
            )),
            ..JobResult::succeeded(job, false)
        },
        Err(message) => JobResult {
            ok: false,
            message: Some(message),
            ..JobResult::succeeded(job, false)
        },
    }
}

/// `grant_generals_folder_access` / `grant_zero_hour_folder_access` (LAUNCHER_LIFECYCLE §4.1):
/// `Users` gets Modify on the folders of that one game that the machine's administrator-only
/// records name (`detect::machine_game_folders`, `HKLM` only), each checked against the rules of
/// `acl`. No folder comes from setup, the pipe or the command line, and the other game's folders
/// are never touched. The result names every folder, granted or skipped and why; it fails only
/// when a folder could not be changed. A `--data-dir` sandbox never touches the real machine.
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
    let game = job.folder_access_game();
    let folders: Vec<PathBuf> = crate::detect::machine_game_folders(system.machine_records())
        .into_iter()
        .filter(|candidate| Some(candidate.game) == game)
        .map(|candidate| candidate.path)
        .collect();
    result.folders = crate::acl::grant_game_folders(&folders, system.folder_access());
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
            crate::acl::Outcome::Failed(why) => Some(format!("{}: {why}", folder.path.display())),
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

/// Installs Easy Anti-Cheat from its installed service or the staged setup; never from a game
/// folder (LAUNCHER_LIFECYCLE §4.1 rule 2). A restart exit code writes the restart marker.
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
    let locked = match crate::eac::open_locked(&setup) {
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
    if !crate::eac::plain_below(&root, &setup) {
        return failed(crate::eac::SETUP_NOT_VERIFIED.to_owned());
    }
    if let Err(message) = system.verify_eac_setup(&locked, &setup) {
        return failed(message);
    }
    let working_dir = setup.parent().map(Path::to_path_buf).unwrap_or_default();
    let outcome = system.eac().install(&setup, &product_id, &working_dir);
    drop(locked);
    match outcome {
        Ok(0) => JobResult::succeeded(Job::InstallEac, false),
        Ok(code) if crate::eac::requires_restart(code) => {
            if let Err(error) = restart::mark_required(
                &paths.pending_restart(),
                crate::eac::COMPONENT,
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

/// Runs the staged redistributable and records a required Windows restart in the pending-restart
/// marker (the same mechanism as Easy Anti-Cheat). Never fails: every problem is in the report.
fn run_runtime(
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
fn execute_install_runtime(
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
    if let Some(updates) = result::updates_root_of(staging)
        && let Err(error) = result::write(&updates, &summary)
    {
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
struct ApplyRun<'a> {
    restart_executable: Option<&'a Path>,
    parent_pid: Option<u32>,
    data_dir: Option<&'a Path>,
    play_after: bool,
    runtime: Option<RuntimeAction>,
    set_aside_journal: bool,
}

/// The apply itself, shared by the elevated helper and the launcher's own unelevated apply
/// (`inprocess`): Control Bar Pro's managed files go first, a required restart is marked in
/// `paths.pending_restart()`, then `apply::apply_staged_with` (lock, journal, rollback,
/// inventory, marker last).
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

/// The report of one apply (`last-update-result.json` for the helper; the launcher's own apply
/// reads it directly). `runtime_report` is the runtime step that ran after the files committed.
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

fn execute_apply(request: &ApplyRequest, run: ApplyRun<'_>, system: &dyn HelperSystem) -> i32 {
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
        && let Some(updates) = result::updates_root_of(&request.staging)
        && let Err(error) = result::write(&updates, &report)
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

/// Recovery the launcher runs itself at start-up: only when no helper holds the lock. Returns
/// `Ok(Recovery::Nothing)` when there is no journal, `Err(UpdateError::Busy)` while a helper
/// holds the lock and `Err(UpdateError::JournalUnusable)` for a journal no recovery can undo
/// (audit M8: a repair is offered then, not the elevated restore). Any other error means the
/// rollback needs rights this account does not have.
pub fn recover_in_process(target: &Path, documents: &Path) -> Result<Recovery, UpdateError> {
    if !journal::journal_exists(target) {
        return Ok(Recovery::Nothing);
    }
    let _lock = match UpdateLock::acquire(target) {
        Ok(lock) => lock,
        Err(UpdateError::Busy) => return Err(UpdateError::Busy),
        Err(error) => {
            // The folder cannot be written here; reading tells whether elevation would help.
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
    fn the_relaunch_request_keeps_the_sandbox_and_the_launcher_folder() {
        let exe = Path::new(r"C:\Launcher\genonline_launcher.exe");
        let plain = relaunch_request(exe, None);
        assert!(plain.args.is_empty());
        assert_eq!(
            plain.working_dir.as_deref(),
            Some(Path::new(r"C:\Launcher"))
        );
        let sandbox = relaunch_request(exe, Some(Path::new(r"C:\Temp\sandbox")));
        assert_eq!(sandbox.program, exe);
        assert_eq!(sandbox.args, os(&["--data-dir", r"C:\Temp\sandbox"]));
    }

    fn os(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    fn request() -> ApplyRequest {
        ApplyRequest {
            staging: PathBuf::from(r"C:\L\Updates\240117-ab"),
            target: PathBuf::from(r"C:\Games\Zero Hour"),
            documents: PathBuf::from(
                r"C:\Users\A B\Documents\Command and Conquer Generals Zero Hour Data",
            ),
            version: "240117".into(),
            install_eac: false,
            install_eos: false,
            mode: Mode::Interactive,
        }
    }

    #[test]
    fn apply_arguments_round_trip() {
        let args = apply_arguments(
            &request(),
            Path::new(r"C:\L\genonline_launcher.exe"),
            42,
            None,
            false,
        );
        assert_eq!(args.len(), 17);
        assert!(is_helper_invocation(&args));
        assert_eq!(
            parse(&args).unwrap(),
            HelperCommand::Apply {
                request: request(),
                restart_executable: Some(PathBuf::from(r"C:\L\genonline_launcher.exe")),
                parent_pid: Some(42),
                data_dir: None,
                play_after: false,
                runtime: None,
                set_aside_journal: false,
            }
        );
        let with_dir = apply_arguments(
            &request(),
            Path::new("E"),
            1,
            Some(Path::new(r"D:\s")),
            false,
        );
        assert_eq!(with_dir.len(), 19);
        let HelperCommand::Apply { data_dir, .. } = parse(&with_dir).unwrap() else {
            panic!()
        };
        assert_eq!(data_dir, Some(PathBuf::from(r"D:\s")));
    }

    #[test]
    fn the_repair_asks_the_helper_to_set_an_unusable_journal_aside() {
        let exe = Path::new(r"C:\L\genonline_launcher.exe");
        let plain = apply_arguments(&request(), exe, 42, None, false);
        let HelperCommand::Apply {
            set_aside_journal, ..
        } = parse(&plain).unwrap()
        else {
            panic!()
        };
        // Absent (every launcher before it, and every plain update): off.
        assert!(!set_aside_journal);
        let mut repair = plain.clone();
        repair.extend(set_aside_journal_arguments());
        let HelperCommand::Apply {
            set_aside_journal,
            request: parsed,
            ..
        } = parse(&repair).unwrap()
        else {
            panic!()
        };
        assert!(set_aside_journal);
        assert_eq!(parsed, request());
        // The tracked setup never sets anything aside.
        let tracked = os(&[
            APPLY_INITIAL_SETUP,
            "--staging",
            r"C:\S",
            "--target",
            r"C:\T",
            "--documents",
            r"C:\D\Command and Conquer Generals Zero Hour Data",
            "--version",
            "1",
            "--install-eac",
            "False",
        ]);
        let HelperCommand::Apply {
            set_aside_journal, ..
        } = parse(&tracked).unwrap()
        else {
            panic!()
        };
        assert!(!set_aside_journal);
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

    #[test]
    fn the_eos_p2p_choice_round_trips_and_defaults_to_off() {
        let exe = Path::new(r"C:\L\genonline_launcher.exe");
        for install_eos in [true, false] {
            let request = ApplyRequest {
                install_eos,
                ..request()
            };
            let args = apply_arguments(&request, exe, 42, None, false);
            let at = args.iter().position(|a| a == "--install-eos").unwrap();
            assert_eq!(args[at + 1], if install_eos { "True" } else { "False" });
            let HelperCommand::Apply {
                request: parsed, ..
            } = parse(&args).unwrap()
            else {
                panic!()
            };
            assert_eq!(parsed, request);
            assert!(!parsed.install_eac);
        }
        // A launcher from before the switch omits the argument: EOS P2P is not forced on.
        let old = os(&[
            APPLY_UPDATE,
            "--staging",
            "S",
            "--target",
            "T",
            "--documents",
            "D",
            "--version",
            "V",
            "--install-eac",
            "True",
            "--restart-executable",
            "E",
            "--parent-pid",
            "7",
        ]);
        let HelperCommand::Apply { request, .. } = parse(&old).unwrap() else {
            panic!()
        };
        assert!(request.install_eac);
        assert!(!request.install_eos);
    }

    #[test]
    fn update_and_play_is_carried_by_an_optional_argument() {
        let exe = Path::new(r"C:\L\genonline_launcher.exe");
        // Not asked for: the argument is absent, and the parser says no.
        let plain = apply_arguments(&request(), exe, 42, None, false);
        assert!(!plain.iter().any(|a| a == "--play-after"));
        let HelperCommand::Apply { play_after, .. } = parse(&plain).unwrap() else {
            panic!()
        };
        assert!(!play_after);
        // Asked for: the pair is appended, so the base argument list keeps its shape.
        let play = apply_arguments(&request(), exe, 42, Some(Path::new(r"D:\s")), true);
        assert_eq!(play.len(), 21);
        assert_eq!(&play[play.len() - 2..], ["--play-after", "True"]);
        let HelperCommand::Apply {
            play_after,
            data_dir,
            ..
        } = parse(&play).unwrap()
        else {
            panic!()
        };
        assert!(play_after);
        assert_eq!(data_dir, Some(PathBuf::from(r"D:\s")));
        // Anything but a boolean true means no (lenient like the other interactive options).
        let mut odd = play.clone();
        let last = odd.len() - 1;
        odd[last] = "maybe".into();
        let HelperCommand::Apply { play_after, .. } = parse(&odd).unwrap() else {
            panic!()
        };
        assert!(!play_after);
    }

    #[test]
    fn interactive_parsing_is_lenient_like_csharp() {
        let args = os(&[
            "--APPLY-UPDATE",
            "--Staging",
            "S",
            "--target",
            "T",
            "--documents",
            "D",
            "--version",
            "V",
            "--install-eac",
            " TRUE ",
            "--restart-executable",
            "E",
            "--parent-pid",
            "7",
            "--target",
            "T2",
            "dangling",
        ]);
        let HelperCommand::Apply {
            request,
            parent_pid,
            ..
        } = parse(&args).unwrap()
        else {
            panic!()
        };
        assert_eq!(request.target, PathBuf::from("T2"));
        assert!(request.install_eac);
        assert_eq!(parent_pid, Some(7));
        let mut bad_bool = args.clone();
        bad_bool[10] = "yes".into();
        let HelperCommand::Apply { request, .. } = parse(&bad_bool).unwrap() else {
            panic!()
        };
        assert!(!request.install_eac);
        let mut missing = args.clone();
        missing[6] = " ".into();
        assert!(parse(&missing).is_err());
        let mut bad_pid = args;
        bad_pid[14] = "x".into();
        assert!(parse(&bad_pid).is_err());
    }

    #[test]
    fn tracked_parsing_is_strict() {
        let good = os(&[
            APPLY_INITIAL_SETUP,
            "--staging",
            "S",
            "--target",
            "T",
            "--documents",
            "D",
            "--version",
            "V",
            "--install-eac",
            "False",
        ]);
        let HelperCommand::Apply {
            request,
            restart_executable,
            ..
        } = parse(&good).unwrap()
        else {
            panic!()
        };
        assert_eq!(request.mode, Mode::Tracked);
        assert_eq!(restart_executable, None);
        let mut extra = good.clone();
        extra.extend(os(&["--parent-pid", "1"]));
        assert!(parse(&extra).is_err());
        let mut wrong_case = good.clone();
        wrong_case[1] = "--Staging".into();
        assert!(parse(&wrong_case).is_err());
        let mut duplicate = good.clone();
        duplicate[3] = "--staging".into();
        assert!(parse(&duplicate).is_err());
        let mut bad_bool = good.clone();
        bad_bool[10] = "maybe".into();
        assert!(parse(&bad_bool).is_err());
        // The mode name itself is compared exactly.
        let mut upper = good;
        upper[0] = "--APPLY-INITIAL-GAME-SETUP".into();
        assert!(parse(&upper).is_err());
    }

    #[test]
    fn the_runtime_action_is_an_optional_pair_of_the_apply_arguments() {
        let exe = Path::new(r"C:\L\genonline_launcher.exe");
        let plain = apply_arguments(&request(), exe, 42, None, false);
        assert!(!plain.iter().any(|a| a == "--runtime-action"));
        let HelperCommand::Apply { runtime, .. } = parse(&plain).unwrap() else {
            panic!()
        };
        assert_eq!(runtime, None);
        let with = apply_arguments_with_runtime(
            &request(),
            exe,
            42,
            Some(Path::new(r"D:\s")),
            true,
            Some(RuntimeAction::Install),
        );
        assert_eq!(&with[with.len() - 2..], ["--runtime-action", "install"]);
        let HelperCommand::Apply {
            runtime,
            play_after,
            data_dir,
            ..
        } = parse(&with).unwrap()
        else {
            panic!()
        };
        assert_eq!(runtime, Some(RuntimeAction::Install));
        assert!(play_after);
        assert_eq!(data_dir, Some(PathBuf::from(r"D:\s")));
        // An unknown action means no runtime step, never a guess; the tracked mode has none.
        let mut odd = with;
        let last = odd.len() - 1;
        odd[last] = "uninstall".into();
        let HelperCommand::Apply { runtime, .. } = parse(&odd).unwrap() else {
            panic!()
        };
        assert_eq!(runtime, None);
    }

    #[test]
    fn install_runtime_arguments_round_trip() {
        let args = install_runtime_arguments(
            Path::new(r"C:\L\Updates\runtime-ab"),
            RuntimeAction::Repair,
            Path::new(r"C:\L\genonline_launcher.exe"),
            42,
            Some(Path::new(r"D:\s")),
        );
        assert!(is_helper_invocation(&args));
        assert_eq!(
            parse(&args).unwrap(),
            HelperCommand::InstallRuntime {
                staging: PathBuf::from(r"C:\L\Updates\runtime-ab"),
                action: RuntimeAction::Repair,
                restart_executable: PathBuf::from(r"C:\L\genonline_launcher.exe"),
                parent_pid: 42,
                data_dir: Some(PathBuf::from(r"D:\s")),
            }
        );
        // The installer path and its hashes are never arguments.
        assert!(!args.iter().any(|a| a.to_string_lossy().contains("sha")));
        let without_dir = install_runtime_arguments(
            Path::new("S"),
            RuntimeAction::Install,
            Path::new("E"),
            1,
            None,
        );
        assert_eq!(without_dir.len(), 9);
        // Every option is required; the action and the pid must be valid.
        for index in [2, 4, 6, 8] {
            let mut blank = without_dir.clone();
            blank[index] = " ".into();
            assert!(parse(&blank).is_err(), "{index}");
        }
        let mut bad_action = without_dir.clone();
        bad_action[4] = "uninstall".into();
        assert!(parse(&bad_action).is_err());
        let mut bad_pid = without_dir;
        bad_pid[8] = "x".into();
        assert!(parse(&bad_pid).is_err());
    }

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
    fn recover_arguments_round_trip() {
        let args = recover_arguments(Path::new("T"), Path::new("D"), Some(Path::new("E")), None);
        assert_eq!(
            parse(&args).unwrap(),
            HelperCommand::Recover {
                target: "T".into(),
                documents: "D".into(),
                restart_executable: Some("E".into()),
                data_dir: None,
            }
        );
        assert!(!is_helper_invocation(&os(&["-win"])));
        assert!(!is_helper_invocation(&[]));
    }

    #[test]
    fn arguments_are_quoted_for_command_line_to_argv() {
        assert_eq!(quote_argument(OsStr::new("plain")), "plain");
        assert_eq!(quote_argument(OsStr::new("")), "\"\"");
        assert_eq!(quote_argument(OsStr::new(r"C:\A B\")), r#""C:\A B\\""#);
        assert_eq!(quote_argument(OsStr::new(r#"a"b"#)), r#""a\"b""#);
        assert_eq!(quote_argument(OsStr::new(r#"a\"b c"#)), r#""a\\\"b c""#);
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

    // ---- --apply-jobs: one elevated run for every administrator job of setup (§1.1) ---------

    use crate::{
        config::GameRuntime,
        registry::{Hive, View},
        updater::{
            apply::EacInstaller,
            runtime::{self as vc, RuntimeRunner},
            testkit::fake_runtime_pin,
        },
    };
    use std::sync::Mutex;

    const RUNTIME_BYTES: &[u8] = b"fake VC runtime installer for the job list";

    #[derive(Default)]
    struct Calls(Mutex<Vec<String>>);

    impl Calls {
        fn push(&self, call: String) {
            self.0.lock().unwrap().push(call);
        }
        fn list(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }

    /// Records every runtime, Easy Anti-Cheat and legacy call in one ordered list; runs nothing.
    #[derive(Default)]
    struct JobSystem {
        exe: Option<PathBuf>,
        runtime_code: i32,
        eac_code: i32,
        game_running: bool,
        service_setup: Option<PathBuf>,
        /// Check the Easy Anti-Cheat setup's signature for real (otherwise it counts as signed).
        real_verify: bool,
        /// `--serve-jobs`: the connected launcher's exe is not the helper's original.
        foreign_image: bool,
        /// `--serve-jobs`: the image check waits for this signal (to act between connect and the
        /// first message).
        gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        /// `--serve-jobs`: connect and idle timeouts (20 s each by default).
        timeouts: Option<(std::time::Duration, std::time::Duration)>,
        calls: Arc<Calls>,
        runner: JobRunner,
        eac: JobEac,
        /// The machine's install records (`HKLM` and `HKCU` values); never the real registry.
        records: JobRecords,
        /// Folder access: never the real ACLs; grants are recorded in `calls`.
        access: JobAccess,
        /// The quarantine's rename check: `None` reads the real ACLs, otherwise this answer.
        renamable: Option<bool>,
    }

    #[derive(Default)]
    struct JobRecords(std::collections::HashMap<(Hive, View, String, String), String>);

    impl JobRecords {
        fn set(&mut self, hive: Hive, view: View, key: &str, value: &str, data: &Path) {
            self.0.insert(
                (hive, view, key.to_lowercase(), value.to_lowercase()),
                data.to_string_lossy().into_owned(),
            );
        }
    }

    impl crate::detect::Sources for JobRecords {
        fn base_dir(&self) -> Option<PathBuf> {
            None
        }
        fn current_dir(&self) -> Option<PathBuf> {
            None
        }
        fn saved_install_path(&self) -> Option<String> {
            None
        }
        fn registry_string(
            &self,
            hive: Hive,
            view: View,
            key: &str,
            value: &str,
        ) -> Option<String> {
            self.0
                .get(&(hive, view, key.to_lowercase(), value.to_lowercase()))
                .cloned()
        }
        fn program_files_x86(&self) -> Option<PathBuf> {
            None
        }
    }

    #[derive(Default)]
    struct JobAccess {
        writable: Vec<PathBuf>,
        windows: Option<PathBuf>,
        calls: Arc<Calls>,
    }

    impl crate::acl::FolderAccess for JobAccess {
        fn users_can_write(&self, folder: &Path) -> io::Result<bool> {
            Ok(self.writable.iter().any(|w| w == folder))
        }
        fn admin_owned(&self, _folder: &Path) -> io::Result<bool> {
            Ok(true)
        }
        fn grant_users_modify(&self, folder: &Path) -> io::Result<()> {
            self.calls.push(format!("grant {}", folder.display()));
            Ok(())
        }
        fn windows_dir(&self) -> Option<PathBuf> {
            self.windows.clone()
        }
    }

    #[derive(Default)]
    struct JobRunner {
        code: i32,
        calls: Arc<Calls>,
    }

    impl RuntimeRunner for JobRunner {
        fn run(&self, _installer: &Path, args: &[&str], _working_dir: &Path) -> io::Result<i32> {
            self.calls.push(format!("runtime {}", args.join(" ")));
            Ok(self.code)
        }
    }

    #[derive(Default)]
    struct JobEac {
        code: i32,
        calls: Arc<Calls>,
    }

    impl EacInstaller for JobEac {
        /// The jobs verify through `HelperSystem::verify_eac_setup` (faked by the job fakes).
        fn verify(&self, _setup: &std::fs::File, _path: &Path) -> Result<(), String> {
            Ok(())
        }

        fn install(&self, setup: &Path, product_id: &str, _working_dir: &Path) -> io::Result<i32> {
            // While the setup runs, nobody may change or replace it.
            if std::fs::OpenOptions::new().write(true).open(setup).is_ok() {
                self.calls.push("setup writable while running".into());
            }
            self.calls
                .push(format!("eac {} {product_id}", setup.display()));
            Ok(self.code)
        }
    }

    use std::sync::Arc;

    impl JobSystem {
        fn new(staging: &Path) -> Self {
            Self {
                exe: Some(staging.join("helper").join(HELPER_EXE)),
                renamable: Some(false),
                ..Self::default()
            }
            .wired()
        }

        /// Shares the call list with the runner and the installer, with their exit codes.
        fn wired(mut self) -> Self {
            self.runner = JobRunner {
                code: self.runtime_code,
                calls: self.calls.clone(),
            };
            self.eac = JobEac {
                code: self.eac_code,
                calls: self.calls.clone(),
            };
            self.access.calls = self.calls.clone();
            self
        }
    }

    impl HelperSystem for JobSystem {
        fn wait_for_exit(&self, pid: u32) {
            self.calls.push(format!("wait {pid}"));
        }
        fn current_exe(&self) -> Option<PathBuf> {
            self.exe.clone()
        }
        fn game_running(&self) -> bool {
            self.game_running
        }
        fn eac(&self) -> &dyn EacInstaller {
            &self.eac
        }
        fn runtime_runner(&self) -> &dyn RuntimeRunner {
            &self.runner
        }
        fn game_runtime(&self) -> Result<GameRuntime, UpdateError> {
            Ok(fake_runtime_pin(RUNTIME_BYTES))
        }
        fn eac_service_setup(&self) -> Option<PathBuf> {
            self.service_setup.clone()
        }
        fn verify_eac_setup(&self, setup: &std::fs::File, path: &Path) -> Result<(), String> {
            if self.real_verify {
                crate::eac::verify_setup_signature(setup, path)
            } else {
                Ok(())
            }
        }
        fn relaunch(&self, executable: &Path, _data_dir: Option<&Path>) -> io::Result<()> {
            self.calls
                .push(format!("relaunch {}", executable.display()));
            Ok(())
        }
        fn show_error(&self, message: &str) {
            panic!("unexpected error dialog: {message}");
        }
        fn retire_legacy_installs(&self) {
            self.calls.push("retire".into());
        }
        fn is_launcher_image(&self, _image: &Path) -> bool {
            if let Some(gate) = self.gate.lock().unwrap().take() {
                let _ = gate.recv();
            }
            !self.foreign_image
        }
        fn machine_records(&self) -> &dyn crate::detect::Sources {
            &self.records
        }
        fn renamable_by_non_admins(&self, folder: &fsutil::HeldRoot) -> io::Result<bool> {
            match self.renamable {
                Some(answer) => Ok(answer),
                None => fsutil::renamable_by_non_admins(folder),
            }
        }
        fn folder_access(&self) -> &dyn crate::acl::FolderAccess {
            &self.access
        }
        fn serve_timeouts(&self) -> (std::time::Duration, std::time::Duration) {
            self.timeouts.unwrap_or((
                std::time::Duration::from_secs(20),
                std::time::Duration::from_secs(20),
            ))
        }
    }

    /// A staging folder as setup prepares it: the helper copy, the verified runtime, the Easy
    /// Anti-Cheat setup and the job list.
    fn job_staging(dir: &Path, jobs: &[Job]) -> PathBuf {
        let staging = dir.join("Updates").join("setup-test");
        std::fs::create_dir_all(staging.join("helper")).unwrap();
        std::fs::write(staging.join("helper").join(HELPER_EXE), "exe").unwrap();
        let runtime = vc::staged_path(&staging, "VC_redist.x86.exe");
        std::fs::create_dir_all(runtime.parent().unwrap()).unwrap();
        std::fs::write(runtime, RUNTIME_BYTES).unwrap();
        std::fs::create_dir_all(staging.join(EAC_DIR)).unwrap();
        std::fs::write(staging.join(EAC_DIR).join(EAC_SETUP), "eac setup").unwrap();
        write_jobs(&staging, jobs).unwrap();
        staging
    }

    fn run_jobs(staging: &Path, data_dir: Option<&Path>, system: &JobSystem) -> i32 {
        let args = apply_jobs_arguments(staging, data_dir);
        execute(parse(&args).unwrap(), system)
    }

    #[test]
    fn apply_jobs_arguments_round_trip() {
        let staging = Path::new(r"C:\L\Updates\setup-ab");
        let args = apply_jobs_arguments(staging, Some(Path::new(r"C:\Sand box")));
        assert_eq!(
            args,
            os(&[
                "--apply-jobs",
                "--staging",
                r"C:\L\Updates\setup-ab",
                "--data-dir",
                r"C:\Sand box"
            ])
        );
        assert!(is_helper_invocation(&args));
        assert_eq!(
            parse(&args).unwrap(),
            HelperCommand::ApplyJobs {
                staging: staging.into(),
                data_dir: Some(r"C:\Sand box".into()),
            }
        );
        // The staging folder is required; nothing else is taken from the command line.
        assert!(parse(&os(&["--apply-jobs"])).is_err());
        assert_eq!(
            parse(&apply_jobs_arguments(staging, None)).unwrap(),
            HelperCommand::ApplyJobs {
                staging: staging.into(),
                data_dir: None,
            }
        );
    }

    #[test]
    fn every_job_runs_once_in_order_in_one_helper_run() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(
            dir.path(),
            &[
                Job::InstallRuntime,
                Job::InstallEac,
                Job::RetireOldLauncherMachine,
            ],
        );
        let system = JobSystem::new(&staging);
        // Outside a sandbox the old per-machine install is retired too.
        let code = run_jobs(&staging, None, &system);
        assert_eq!(code, EXIT_OK);
        let product = UpdaterSettings::load_validated()
            .unwrap()
            .easy_anticheat
            .product_id;
        assert_eq!(
            system.calls.list(),
            [
                "runtime /install /quiet /norestart".to_owned(),
                format!(
                    "eac {} {product}",
                    staging.join(EAC_DIR).join(EAC_SETUP).display()
                ),
                "retire".to_owned(),
            ]
        );
        let report = read_jobs_report(&staging).unwrap();
        assert_eq!(
            report
                .jobs
                .iter()
                .map(|r| (r.job, r.ok))
                .collect::<Vec<_>>(),
            [
                (Job::InstallRuntime, true),
                (Job::InstallEac, true),
                (Job::RetireOldLauncherMachine, true)
            ]
        );
        assert_eq!(report.error, None);
    }

    const ZH_RECORD: &str =
        r"SOFTWARE\Electronic Arts\EA Games\Command and Conquer Generals Zero Hour";
    const GENERALS_RECORD: &str = r"SOFTWARE\Electronic Arts\EA Games\Generals";
    const DECADE_RECORD: &str =
        r"SOFTWARE\Electronic Arts\EA Games\Command and Conquer The First Decade";

    fn game_folder(dir: &Path, archive: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(archive), "inert test fixture").unwrap();
        dir.to_path_buf()
    }

    /// S17 / §4.1: `grant_zero_hour_folder_access` takes its folders only from the machine's
    /// `HKLM` records and grants only those that pass every rule; the result names each folder
    /// with its outcome. An HKCU-only, a non-game, a Windows and an already-writable folder are
    /// never granted, and (B2) neither is the recorded Generals folder: its game was not selected.
    #[test]
    fn grant_game_folder_access_grants_only_hklm_backed_game_folders() {
        use crate::acl::Outcome;
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::GrantZeroHourFolderAccess]);
        let games = dir.path().join("Games");
        let zero_hour = game_folder(&games.join("Zero Hour"), "W3DZH.big");
        let generals = game_folder(&games.join("Generals"), "INI.big");
        let user_only = game_folder(&games.join("User Zero Hour"), "W3DZH.big");
        let writable = game_folder(&games.join("Writable Zero Hour"), "W3DZH.big");
        let windows = dir.path().join("Windows");
        let under_windows = game_folder(&windows.join("Zero Hour"), "W3DZH.big");
        let not_game = games.join("Empty");
        std::fs::create_dir_all(&not_game).unwrap();
        let mut system = JobSystem::new(&staging);
        let lm = Hive::LocalMachine;
        let records = &mut system.records;
        records.set(lm, View::Registry32, ZH_RECORD, "InstallPath", &zero_hour);
        records.set(
            lm,
            View::Registry64,
            GENERALS_RECORD,
            "InstallPath",
            &generals,
        );
        records.set(
            lm,
            View::Registry64,
            r"SOFTWARE\Electronic Arts\EA Games\ZeroHour",
            "InstallPath",
            &writable,
        );
        records.set(
            lm,
            View::Registry32,
            DECADE_RECORD,
            "zh_folder",
            &under_windows,
        );
        records.set(lm, View::Registry64, DECADE_RECORD, "zh_folder", &not_game);
        for view in [View::Default, View::Registry32, View::Registry64] {
            records.set(
                Hive::CurrentUser,
                view,
                ZH_RECORD,
                "InstallPath",
                &user_only,
            );
        }
        system.access.writable.push(writable.clone());
        system.access.windows = Some(windows);
        let system = system.wired();
        assert_eq!(run_jobs(&staging, None, &system), EXIT_OK);
        assert_eq!(
            system.calls.list(),
            [format!("grant {}", zero_hour.display())]
        );
        let report = read_jobs_report(&staging).unwrap();
        assert_eq!(report.jobs.len(), 1);
        let result = &report.jobs[0];
        assert_eq!(
            (result.job, result.ok, &result.message),
            (Job::GrantZeroHourFolderAccess, true, &None)
        );
        assert_eq!(
            result
                .folders
                .iter()
                .map(|f| (f.path.clone(), f.outcome.clone()))
                .collect::<Vec<_>>(),
            [
                (zero_hour, Outcome::Granted),
                (under_windows, Outcome::UnderWindows),
                (writable, Outcome::AlreadyWritable),
            ]
        );
        assert!(!result.folders.iter().any(|f| f.path == generals));
    }

    /// B2: each game's job opens only that game's recorded folders; both jobs run in their fixed
    /// order, Generals first.
    #[test]
    fn each_folder_access_job_opens_only_its_own_game() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(
            dir.path(),
            &[
                Job::GrantGeneralsFolderAccess,
                Job::GrantZeroHourFolderAccess,
            ],
        );
        let zero_hour = game_folder(&dir.path().join("Zero Hour"), "W3DZH.big");
        let generals = game_folder(&dir.path().join("Generals"), "INI.big");
        let mut system = JobSystem::new(&staging);
        let lm = Hive::LocalMachine;
        system
            .records
            .set(lm, View::Registry32, ZH_RECORD, "InstallPath", &zero_hour);
        system.records.set(
            lm,
            View::Registry32,
            GENERALS_RECORD,
            "InstallPath",
            &generals,
        );
        system.access.windows = Some(dir.path().join("Windows"));
        let system = system.wired();
        assert_eq!(run_jobs(&staging, None, &system), EXIT_OK);
        assert_eq!(
            system.calls.list(),
            [
                format!("grant {}", generals.display()),
                format!("grant {}", zero_hour.display()),
            ]
        );
        let report = read_jobs_report(&staging).unwrap();
        let folders = |i: usize| {
            report.jobs[i]
                .folders
                .iter()
                .map(|f| f.path.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(report.jobs[0].job, Job::GrantGeneralsFolderAccess);
        assert_eq!(folders(0), [generals]);
        assert_eq!(folders(1), [zero_hour]);
    }

    /// A junction named by an `HKLM` record is never granted.
    #[test]
    fn grant_game_folder_access_skips_a_junction() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::GrantZeroHourFolderAccess]);
        let real = game_folder(&dir.path().join("real"), "W3DZH.big");
        let link = dir.path().join("link");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .output()
            .is_ok_and(|o| o.status.success());
        if !made {
            eprintln!("skipped: cannot create a directory junction here");
            return;
        }
        let mut system = JobSystem::new(&staging);
        let lm = Hive::LocalMachine;
        system
            .records
            .set(lm, View::Registry32, ZH_RECORD, "InstallPath", &link);
        system.access.windows = Some(dir.path().join("Windows"));
        let system = system.wired();
        assert_eq!(run_jobs(&staging, None, &system), EXIT_OK);
        assert!(system.calls.list().is_empty());
        let report = read_jobs_report(&staging).unwrap();
        assert_eq!(
            report.jobs[0].folders[0].outcome,
            crate::acl::Outcome::ReparsePoint
        );
        std::fs::remove_dir(&link).unwrap();
    }

    /// A sandbox never changes folder access.
    #[test]
    fn a_sandbox_never_changes_game_folder_access() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::GrantZeroHourFolderAccess]);
        let zero_hour = game_folder(&dir.path().join("Zero Hour"), "W3DZH.big");
        let mut system = JobSystem::new(&staging);
        let lm = Hive::LocalMachine;
        system
            .records
            .set(lm, View::Registry32, ZH_RECORD, "InstallPath", &zero_hour);
        system.access.windows = Some(dir.path().join("Windows"));
        let system = system.wired();
        let data = dir.path().join("data");
        assert_eq!(run_jobs(&staging, Some(&data), &system), EXIT_OK);
        assert!(system.calls.list().is_empty());
        let report = read_jobs_report(&staging).unwrap();
        assert!(report.jobs[0].ok && report.jobs[0].folders.is_empty());
    }

    /// §4.1 rule 2: nothing elevated executes from a folder the job opened. With the folder
    /// granted and an Easy Anti-Cheat setup inside it, the staged setup is the one that runs.
    #[test]
    fn nothing_runs_from_a_granted_game_folder() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(
            dir.path(),
            &[
                Job::InstallRuntime,
                Job::GrantZeroHourFolderAccess,
                Job::InstallEac,
            ],
        );
        let zero_hour = game_folder(&dir.path().join("Zero Hour"), "W3DZH.big");
        let planted = zero_hour.join("EasyAntiCheat").join(EAC_SETUP);
        std::fs::create_dir_all(planted.parent().unwrap()).unwrap();
        std::fs::write(&planted, "planted").unwrap();
        let mut system = JobSystem::new(&staging);
        let lm = Hive::LocalMachine;
        system
            .records
            .set(lm, View::Registry32, ZH_RECORD, "InstallPath", &zero_hour);
        system.access.windows = Some(dir.path().join("Windows"));
        let system = system.wired();
        assert_eq!(run_jobs(&staging, None, &system), EXIT_OK);
        let calls = system.calls.list();
        assert_eq!(calls.len(), 3, "{calls:?}");
        assert_eq!(calls[1], format!("grant {}", zero_hour.display()));
        let staged = staging.join(EAC_DIR).join(EAC_SETUP);
        assert!(calls[2].starts_with(&format!("eac {}", staged.display())));
        let game = zero_hour.display().to_string();
        assert!(calls.iter().skip(2).all(|call| !call.contains(&game)));
    }

    /// E1: `<staging>\eac` as a junction: the job fails and the setup never runs.
    #[test]
    fn a_junction_for_the_staged_eac_folder_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::InstallEac]);
        let real = dir.path().join("elsewhere");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join(EAC_SETUP), "other bytes").unwrap();
        std::fs::remove_dir_all(staging.join(EAC_DIR)).unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(staging.join(EAC_DIR))
            .arg(&real)
            .output()
            .is_ok_and(|o| o.status.success());
        if !made {
            eprintln!("skipped: cannot create a directory junction here");
            return;
        }
        let system = JobSystem::new(&staging);
        assert_eq!(run_jobs(&staging, None, &system), EXIT_FAILED);
        assert!(system.calls.list().is_empty(), "{:?}", system.calls.list());
        let report = read_jobs_report(&staging).unwrap();
        assert!(!report.jobs[0].ok);
        std::fs::remove_dir(staging.join(EAC_DIR)).unwrap();
    }

    /// The new job takes its fixed place: after the runtime, before Easy Anti-Cheat; the existing
    /// jobs keep their names and order.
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

    /// LAUNCHER_LIFECYCLE 2.3: the job removes `GeneralsOnlineZH.exe` from the Zero Hour folders
    /// the `HKLM` records name, never from a folder only `HKCU` names.
    #[test]
    fn retiring_the_machine_install_removes_the_old_launcher_from_hklm_game_folders() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::RetireOldLauncherMachine]);
        let games = dir.path().join("Games");
        let zero_hour = game_folder(&games.join("Zero Hour"), "W3DZH.big");
        let user_only = game_folder(&games.join("User Zero Hour"), "W3DZH.big");
        for folder in [&zero_hour, &user_only] {
            std::fs::write(folder.join(crate::legacy::GAME_FOLDER_LAUNCHER), "old").unwrap();
        }
        let mut system = JobSystem::new(&staging);
        let records = &mut system.records;
        records.set(
            Hive::LocalMachine,
            View::Registry32,
            ZH_RECORD,
            "InstallPath",
            &zero_hour,
        );
        records.set(
            Hive::CurrentUser,
            View::Default,
            ZH_RECORD,
            "InstallPath",
            &user_only,
        );
        let system = system.wired();
        assert_eq!(run_jobs(&staging, None, &system), EXIT_OK);
        assert_eq!(system.calls.list(), ["retire"]);
        assert!(!zero_hour.join(crate::legacy::GAME_FOLDER_LAUNCHER).exists());
        assert!(zero_hour.join("W3DZH.big").exists());
        assert!(user_only.join(crate::legacy::GAME_FOLDER_LAUNCHER).exists());
    }

    #[test]
    fn a_sandbox_never_retires_the_machine_install() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let staging = job_staging(dir.path(), &[Job::RetireOldLauncherMachine]);
        let system = JobSystem::new(&staging);
        assert_eq!(run_jobs(&staging, Some(&data), &system), EXIT_OK);
        assert!(system.calls.list().is_empty());
        assert!(read_jobs_report(&staging).unwrap().jobs[0].ok);
    }

    #[test]
    fn the_installed_easy_anticheat_service_is_preferred_and_nothing_runs_from_a_game_folder() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::InstallEac]);
        let service = dir.path().join("EasyAntiCheat_EOS.exe");
        std::fs::write(&service, "service").unwrap();
        let system = JobSystem {
            service_setup: Some(service.clone()),
            ..JobSystem::new(&staging)
        }
        .wired();
        assert_eq!(run_jobs(&staging, None, &system), EXIT_OK);
        assert_eq!(system.calls.list().len(), 1);
        assert!(system.calls.list()[0].contains(&service.display().to_string()));
        // Without a service and without a staged setup the job fails; no other file is tried.
        let bare = dir.path().join("bare");
        let staging = job_staging(&bare, &[Job::InstallEac]);
        std::fs::remove_file(staging.join(EAC_DIR).join(EAC_SETUP)).unwrap();
        let system = JobSystem::new(&staging);
        assert_eq!(run_jobs(&staging, None, &system), EXIT_FAILED);
        assert!(system.calls.list().is_empty());
        let report = read_jobs_report(&staging).unwrap();
        assert!(!report.jobs[0].ok && report.jobs[0].message.is_some());
    }

    #[test]
    fn one_failed_job_does_not_stop_or_undo_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::InstallRuntime, Job::InstallEac]);
        let system = JobSystem {
            runtime_code: 1603,
            ..JobSystem::new(&staging)
        }
        .wired();
        assert_eq!(run_jobs(&staging, None, &system), EXIT_FAILED);
        assert_eq!(system.calls.list().len(), 2);
        let report = read_jobs_report(&staging).unwrap();
        assert!(!report.jobs[0].ok && report.jobs[0].message.as_ref().unwrap().contains("1603"));
        assert!(report.jobs[1].ok);
    }

    #[test]
    fn restart_codes_are_reported_and_marked() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let staging = job_staging(dir.path(), &[Job::InstallEac]);
        let system = JobSystem {
            eac_code: 3010,
            ..JobSystem::new(&staging)
        }
        .wired();
        assert_eq!(
            run_jobs(&staging, Some(&data), &system),
            EXIT_RESTART_REQUIRED
        );
        let report = read_jobs_report(&staging).unwrap();
        assert!(report.jobs[0].ok && report.jobs[0].restart_required);
        let marker = crate::restart::pending_now(&AppPaths::with_data_dir(&data).pending_restart());
        assert_eq!(marker.unwrap().component, crate::eac::COMPONENT);
    }

    #[test]
    fn the_easy_anticheat_job_waits_for_the_game_to_close() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::InstallEac]);
        let system = JobSystem {
            game_running: true,
            ..JobSystem::new(&staging)
        }
        .wired();
        assert_eq!(run_jobs(&staging, None, &system), EXIT_FAILED);
        assert!(system.calls.list().is_empty());
    }

    #[test]
    fn a_job_list_must_be_known_unique_and_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
        let system = JobSystem::new(&staging);
        for bad in [
            r#"{"jobs":[]}"#,
            r#"{"jobs":["install_runtime","install_runtime"]}"#,
            r#"{"jobs":["install_eac","install_runtime"]}"#,
            r#"{"jobs":["apply_update"]}"#,
            r#"{"jobs":["install_runtime"],"path":"C:\\evil.exe"}"#,
            r#"{"jobs":[{"install_runtime":null}]}"#,
            r#"{"jobs":[{"install_runtime":{}}]}"#,
            "not json",
        ] {
            std::fs::write(staging.join(JOBS_FILE), bad).unwrap();
            assert_eq!(run_jobs(&staging, None, &system), EXIT_FAILED, "{bad}");
            let report = read_jobs_report(&staging).unwrap();
            assert!(report.jobs.is_empty() && report.error.is_some(), "{bad}");
        }
        assert!(system.calls.list().is_empty());
        assert!(validate_jobs(&[Job::InstallRuntime, Job::RetireOldLauncherMachine]).is_ok());
    }

    #[test]
    fn the_job_list_runs_only_from_its_staging_copy() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
        let system = JobSystem {
            exe: Some(dir.path().join("genonline_launcher.exe")),
            ..JobSystem::default()
        }
        .wired();
        assert_eq!(run_jobs(&staging, None, &system), EXIT_FAILED);
        assert!(system.calls.list().is_empty());
        assert!(read_jobs_report(&staging).unwrap().error.is_some());
    }

    /// S1: an Easy Anti-Cheat setup that is not signed (or was swapped) never runs elevated.
    #[test]
    fn an_unverified_easy_anticheat_setup_never_runs() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::InstallEac]);
        let system = JobSystem {
            real_verify: true,
            ..JobSystem::new(&staging)
        }
        .wired();
        assert_eq!(run_jobs(&staging, None, &system), EXIT_FAILED);
        assert!(system.calls.list().is_empty(), "{:?}", system.calls.list());
        let report = read_jobs_report(&staging).unwrap();
        assert_eq!(
            report.jobs[0].message.as_deref(),
            Some("The Easy Anti-Cheat setup failed verification.")
        );
        // The installed service is verified the same way.
        let service = dir.path().join("EasyAntiCheat_EOS.exe");
        std::fs::write(&service, "not signed").unwrap();
        let system = JobSystem {
            real_verify: true,
            service_setup: Some(service),
            ..JobSystem::new(&staging)
        }
        .wired();
        assert_eq!(run_jobs(&staging, None, &system), EXIT_FAILED);
        assert!(system.calls.list().is_empty());
    }

    #[test]
    fn the_easy_anticheat_setup_is_locked_while_it_runs() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::InstallEac]);
        let system = JobSystem::new(&staging);
        assert_eq!(run_jobs(&staging, None, &system), EXIT_OK);
        let calls = system.calls.list();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(calls[0].starts_with("eac "));
        // Released afterwards.
        assert!(
            std::fs::OpenOptions::new()
                .write(true)
                .open(staging.join(EAC_DIR).join(EAC_SETUP))
                .is_ok()
        );
    }

    #[test]
    fn the_existing_modes_parse_as_before() {
        // --install-runtime keeps its shape (used by the home and Troubleshooting).
        let args = install_runtime_arguments(
            Path::new(r"C:\U\runtime-1"),
            RuntimeAction::Install,
            Path::new(r"C:\L\genonline_launcher.exe"),
            5,
            None,
        );
        assert!(matches!(
            parse(&args).unwrap(),
            HelperCommand::InstallRuntime { parent_pid: 5, .. }
        ));
        assert!(matches!(
            parse(&recover_arguments(
                Path::new(r"C:\G"),
                Path::new(r"C:\D"),
                None,
                None
            ))
            .unwrap(),
            HelperCommand::Recover { .. }
        ));
        assert!(parse(&os(&["--apply-everything"])).is_err());
    }

    // ---- --serve-jobs: the prompt first, the jobs over setup's pipe (§1.1) -------------------

    use crate::jobpipe;
    use std::time::{Duration, Instant};

    const PIPE: &str = r"\\.\pipe\GeneralsOnline-setup-0123456789abcdef0123456789abcdef";

    #[test]
    fn serve_jobs_arguments_round_trip() {
        let staging = Path::new(r"C:\L\Updates\setup-ab");
        let args = serve_jobs_arguments(staging, PIPE, 4242, Some(Path::new(r"C:\Sand box")));
        assert_eq!(
            args,
            os(&[
                "--serve-jobs",
                "--staging",
                r"C:\L\Updates\setup-ab",
                "--pipe",
                PIPE,
                "--parent-pid",
                "4242",
                "--data-dir",
                r"C:\Sand box"
            ])
        );
        assert!(is_helper_invocation(&args));
        assert_eq!(
            parse(&args).unwrap(),
            HelperCommand::ServeJobs {
                staging: staging.into(),
                pipe: PIPE.into(),
                parent_pid: 4242,
                data_dir: Some(r"C:\Sand box".into()),
            }
        );
        // Every option is required; the pipe must be a setup pipe name, never another path.
        for bad in [
            os(&["--serve-jobs", "--staging", r"C:\S", "--pipe", PIPE]),
            os(&["--serve-jobs", "--pipe", PIPE, "--parent-pid", "1"]),
            os(&["--serve-jobs", "--staging", r"C:\S", "--parent-pid", "1"]),
            os(&[
                "--serve-jobs",
                "--staging",
                r"C:\S",
                "--pipe",
                PIPE,
                "--parent-pid",
                "x",
            ]),
            os(&[
                "--serve-jobs",
                "--staging",
                r"C:\S",
                "--pipe",
                r"\\.\pipe\anything",
                "--parent-pid",
                "1",
            ]),
            os(&[
                "--serve-jobs",
                "--staging",
                r"C:\S",
                "--pipe",
                r"C:\Games\Zero Hour\evil.exe",
                "--parent-pid",
                "1",
            ]),
        ] {
            assert!(parse(&bad).is_err(), "{bad:?}");
        }
    }

    /// Runs `--serve-jobs` in a thread while `talk` plays setup (with this process as the
    /// launcher unless `parent` says otherwise).
    fn serving(
        staging: &Path,
        parent: Option<u32>,
        system: &JobSystem,
        talk: impl FnOnce(&str),
    ) -> i32 {
        let pipe = jobpipe::new_pipe_name().unwrap();
        let data = staging.join("data");
        let args = serve_jobs_arguments(
            staging,
            &pipe,
            parent.unwrap_or_else(std::process::id),
            Some(&data),
        );
        let command = parse(&args).unwrap();
        std::thread::scope(|scope| {
            let helper = scope.spawn(|| execute(command, system));
            talk(&pipe);
            helper.join().unwrap()
        })
    }

    /// Setup's end: the helper runs in this process.
    fn connect(pipe: &str) -> io::Result<jobpipe::Client> {
        jobpipe::Client::connect(pipe, std::process::id(), Duration::from_secs(20), &|| true)
    }

    #[test]
    fn serve_runs_each_job_it_is_sent_in_order_and_answers() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
        let system = JobSystem::new(&staging);
        let code = serving(&staging, None, &system, |pipe| {
            let mut setup = connect(pipe).unwrap();
            // Nothing runs before it is asked for.
            assert!(system.calls.list().is_empty());
            let runtime = setup.run(Job::InstallRuntime).unwrap();
            assert!(runtime.ok, "{runtime:?}");
            assert_eq!(system.calls.list().len(), 1);
            let eac = setup.run(Job::InstallEac).unwrap();
            assert!(eac.ok && !eac.restart_required, "{eac:?}");
            setup.done().unwrap();
        });
        assert_eq!(code, EXIT_OK);
        let product = UpdaterSettings::load_validated()
            .unwrap()
            .easy_anticheat
            .product_id;
        // The fixed staged places, verified as by --apply-jobs; no result file.
        assert_eq!(
            system.calls.list(),
            [
                "runtime /install /quiet /norestart".to_owned(),
                format!(
                    "eac {} {product}",
                    staging.join(EAC_DIR).join(EAC_SETUP).display()
                ),
            ]
        );
        assert!(!staging.join(JOBS_RESULT_FILE).exists());
    }

    #[test]
    fn serve_refuses_a_client_that_is_not_the_launcher_that_started_it() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
        let system = JobSystem::new(&staging);
        // The helper was started by another process (a harmless stand-in for the launcher).
        let mut other = std::process::Command::new("ping")
            .args(["-n", "60", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let code = serving(&staging, Some(other.id()), &system, |pipe| {
            let mut setup = connect(pipe).unwrap();
            assert!(setup.run(Job::InstallRuntime).is_err());
        });
        let _ = other.kill();
        let _ = other.wait();
        assert_eq!(code, EXIT_FAILED);
        assert!(system.calls.list().is_empty(), "{:?}", system.calls.list());
    }

    #[test]
    fn serve_refuses_a_launcher_whose_exe_is_not_the_helpers_original() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
        let system = JobSystem {
            foreign_image: true,
            ..JobSystem::new(&staging)
        }
        .wired();
        let code = serving(&staging, None, &system, |pipe| {
            let mut setup = connect(pipe).unwrap();
            assert!(setup.run(Job::InstallRuntime).is_err());
        });
        assert_eq!(code, EXIT_FAILED);
        assert!(system.calls.list().is_empty());
        // The real check compares the bytes of both exes.
        let own = std::env::current_exe().unwrap();
        assert!(SystemHelper::new().is_launcher_image(&own));
        assert!(!SystemHelper::new().is_launcher_image(&staging.join("helper").join(HELPER_EXE)));
    }

    #[test]
    fn serve_fails_closed_when_its_pipe_name_is_taken() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
        let system = JobSystem::new(&staging);
        let pipe = jobpipe::new_pipe_name().unwrap();
        let me = jobpipe::Process::open(std::process::id()).unwrap();
        let _squatter = jobpipe::Server::create(&pipe, &me.user_sid().unwrap()).unwrap();
        let started = Instant::now();
        let args = serve_jobs_arguments(&staging, &pipe, std::process::id(), None);
        assert_eq!(execute(parse(&args).unwrap(), &system), EXIT_FAILED);
        // At once, not after waiting for a client.
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(system.calls.list().is_empty());
    }

    #[test]
    fn serve_refuses_bad_messages_and_runs_nothing_after_them() {
        let oversize = format!("{{\"job\":\"install_eac\"{}}}\n", " ".repeat(200));
        let cases: [(&[Job], &str); 8] = [
            (&[], "not json\n"),
            (&[], &oversize),
            (&[], "{\"job\":\"apply_update\"}\n"),
            (
                &[],
                "{\"job\":\"install_eac\",\"path\":\"C:\\\\evil.exe\"}\n",
            ),
            (&[], "{\"path\":\"C:\\\\Games\\\\Zero Hour\\\\game.exe\"}\n"),
            (&[Job::InstallRuntime], "{\"job\":\"install_runtime\"}\n"),
            (&[Job::InstallEac], "{\"job\":\"install_runtime\"}\n"),
            (
                &[],
                "{\"job\":\"install_runtime\"}\n{\"job\":\"install_eac\"}\n",
            ),
        ];
        for (before, bad) in cases {
            let dir = tempfile::tempdir().unwrap();
            let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
            let system = JobSystem::new(&staging);
            let code = serving(&staging, None, &system, |pipe| {
                let mut setup = connect(pipe).unwrap();
                for &job in before {
                    assert!(setup.run(job).unwrap().ok);
                }
                setup.send(bad.as_bytes()).unwrap();
                let reply = setup.reply().unwrap().unwrap();
                assert!(reply.result.is_none() && reply.error.is_some(), "{bad}");
                // The session is over: nothing more is read or run.
                let _ = setup.send(b"{\"job\":\"retire_old_launcher_machine\"}\n");
                assert_eq!(setup.reply().unwrap(), None, "{bad}");
            });
            assert_eq!(code, EXIT_FAILED, "{bad}");
            assert_eq!(system.calls.list().len(), before.len(), "{bad}");
        }
    }

    #[test]
    fn serve_never_runs_a_job_after_a_disconnect() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
        let (open, gate) = std::sync::mpsc::channel();
        let system = JobSystem {
            gate: Mutex::new(Some(gate)),
            ..JobSystem::new(&staging)
        }
        .wired();
        let code = serving(&staging, None, &system, |pipe| {
            let mut setup = connect(pipe).unwrap();
            // The job arrives, but setup is gone before the helper gets to it.
            setup
                .send(&jobpipe::Request::Job(Job::InstallRuntime).to_line())
                .unwrap();
            drop(setup);
            open.send(()).unwrap();
        });
        assert_eq!(code, EXIT_FAILED);
        assert!(system.calls.list().is_empty(), "{:?}", system.calls.list());
    }

    #[test]
    fn serve_ends_after_its_timeouts() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
        let short = Duration::from_millis(300);
        // Nobody connects.
        let system = JobSystem {
            timeouts: Some((short, Duration::from_secs(20))),
            ..JobSystem::new(&staging)
        }
        .wired();
        let started = Instant::now();
        assert_eq!(serving(&staging, None, &system, |_| {}), EXIT_FAILED);
        assert!(started.elapsed() < Duration::from_secs(10));
        // Setup connects and then says nothing.
        let system = JobSystem {
            timeouts: Some((Duration::from_secs(20), short)),
            ..JobSystem::new(&staging)
        }
        .wired();
        let code = serving(&staging, None, &system, |pipe| {
            let mut setup = connect(pipe).unwrap();
            assert_eq!(setup.reply().unwrap(), None);
        });
        assert_eq!(code, EXIT_FAILED);
        assert!(system.calls.list().is_empty());
    }

    #[test]
    fn serve_runs_only_from_its_staging_copy() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
        let system = JobSystem {
            exe: Some(dir.path().join("genonline_launcher.exe")),
            timeouts: Some((Duration::from_millis(300), Duration::from_millis(300))),
            ..JobSystem::default()
        }
        .wired();
        let code = serving(&staging, None, &system, |pipe| {
            // No pipe is ever created.
            let error = jobpipe::Client::connect(
                pipe,
                std::process::id(),
                Duration::from_millis(500),
                &|| true,
            )
            .err()
            .unwrap();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        });
        assert_eq!(code, EXIT_FAILED);
        assert!(system.calls.list().is_empty());
    }

    /// The staged files are verified again exactly as --apply-jobs does: a runtime that does not
    /// match its pin and an unsigned Easy Anti-Cheat setup never run.
    #[test]
    fn serve_verifies_the_staged_files_like_apply_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
        std::fs::write(
            vc::staged_path(&staging, "VC_redist.x86.exe"),
            b"swapped after the download",
        )
        .unwrap();
        let system = JobSystem {
            real_verify: true,
            ..JobSystem::new(&staging)
        }
        .wired();
        let code = serving(&staging, None, &system, |pipe| {
            let mut setup = connect(pipe).unwrap();
            let runtime = setup.run(Job::InstallRuntime).unwrap();
            assert!(!runtime.ok && runtime.message.is_some(), "{runtime:?}");
            let eac = setup.run(Job::InstallEac).unwrap();
            assert_eq!(
                eac.message.as_deref(),
                Some("The Easy Anti-Cheat setup failed verification.")
            );
            setup.done().unwrap();
        });
        assert_eq!(code, EXIT_FAILED);
        assert!(system.calls.list().is_empty(), "{:?}", system.calls.list());
    }

    // ---- quarantine_legacy_files (PATCH_FORMAT 13.1 step 5) ----------------------------------

    #[test]
    fn the_quarantine_job_comes_last_and_the_other_jobs_keep_their_order() {
        let all = [
            Job::InstallRuntime,
            Job::GrantGeneralsFolderAccess,
            Job::GrantZeroHourFolderAccess,
            Job::InstallEac,
            Job::RetireOldLauncherMachine,
            Job::QuarantineLegacyFiles,
        ];
        assert!(all.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(validate_jobs(&all).is_ok());
        assert!(validate_jobs(&[Job::QuarantineLegacyFiles, Job::InstallEac]).is_err());
        for job in all {
            assert_eq!(Job::parse(job.as_str()), Some(job));
        }
        assert_eq!(
            Job::QuarantineLegacyFiles.as_str(),
            "quarantine_legacy_files"
        );
    }

    #[test]
    fn an_existing_job_list_serializes_as_before() {
        let dir = tempfile::tempdir().unwrap();
        write_jobs(dir.path(), &[Job::InstallRuntime, Job::InstallEac]).unwrap();
        let written = std::fs::read_to_string(dir.path().join(JOBS_FILE)).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&written).unwrap(),
            serde_json::json!({ "jobs": ["install_runtime", "install_eac"] })
        );
        let result = serde_json::to_value(JobResult::succeeded(Job::InstallEac, false)).unwrap();
        assert_eq!(
            result,
            serde_json::json!({
                "job": "install_eac", "ok": true, "restart_required": false, "message": null
            })
        );
    }

    /// A sandboxed retail folder with one legacy file and the staged request for it.
    fn quarantine_staging(dir: &Path, retail: &Path) -> PathBuf {
        use crate::updater::v2::cleanup::{QuarantineRequest, stage_request};
        std::fs::create_dir_all(retail.join("GeneralsOnlineGameData")).unwrap();
        std::fs::write(retail.join(r"GeneralsOnlineGameData\500_go.big"), "legacy").unwrap();
        std::fs::write(retail.join("game.dat"), "retail").unwrap();
        let staging = job_staging(dir, &[Job::QuarantineLegacyFiles]);
        stage_request(
            &staging,
            &QuarantineRequest {
                game: "zerohour".into(),
                retail: retail.to_path_buf(),
                date: "2026-11-17".into(),
                files: vec![
                    r"GeneralsOnlineGameData\500_go.big".into(),
                    "game.dat".into(),
                ],
            },
        )
        .unwrap();
        staging
    }

    #[test]
    fn the_quarantine_job_moves_only_legacy_files_of_an_allowed_folder() {
        let dir = tempfile::tempdir().unwrap();
        let sandbox = dir.path().join("sandbox");
        let retail = sandbox.join("retail");
        let staging = quarantine_staging(&sandbox, &retail);
        let system = JobSystem::new(&staging);

        let code = run_jobs(&staging, Some(&sandbox), &system);
        // `game.dat` is no legacy file (delete_before_update lists `GeneralsOnlineGameData\`).
        assert_eq!(code, EXIT_FAILED);
        let report = read_jobs_report(&staging).unwrap();
        assert_eq!(report.jobs.len(), 1);
        assert!(!report.jobs[0].ok);
        assert!(
            report.jobs[0]
                .message
                .as_deref()
                .unwrap()
                .contains("game.dat")
        );
        let moved = AppPaths::with_data_dir(&sandbox)
            .quarantine()
            .join(r"2026-11-17\GeneralsOnlineGameData\500_go.big");
        assert_eq!(std::fs::read_to_string(moved).unwrap(), "legacy");
        assert!(!retail.join(r"GeneralsOnlineGameData\500_go.big").exists());
        assert!(retail.join("game.dat").is_file());
        assert!(staging.join("quarantine-result.json").is_file());
    }

    /// The real rename check runs in a `--data-dir` sandbox too: a sandboxed folder in the
    /// user's temp folder is the user's own, so nothing moves.
    #[cfg(windows)]
    #[test]
    fn the_quarantine_job_refuses_a_folder_users_without_administrator_rights_can_rename() {
        let dir = tempfile::tempdir().unwrap();
        let sandbox = dir.path().join("sandbox");
        let retail = sandbox.join("retail");
        let staging = quarantine_staging(&sandbox, &retail);
        for renamable in [Some(true), None] {
            let system = JobSystem {
                renamable,
                ..JobSystem::new(&staging)
            };
            assert_eq!(run_jobs(&staging, Some(&sandbox), &system), EXIT_FAILED);
            let report = read_jobs_report(&staging).unwrap();
            assert!(!report.jobs[0].ok);
            let message = report.jobs[0].message.as_deref().unwrap();
            assert!(message.contains("can be renamed by users"), "{message}");
            assert!(retail.join(r"GeneralsOnlineGameData\500_go.big").is_file());
            assert!(!AppPaths::with_data_dir(&sandbox).quarantine().exists());
        }
    }

    #[test]
    fn the_quarantine_job_refuses_a_folder_outside_the_sandbox() {
        let dir = tempfile::tempdir().unwrap();
        let sandbox = dir.path().join("sandbox");
        let retail = dir.path().join("elsewhere");
        let staging = quarantine_staging(&sandbox, &retail);
        let system = JobSystem::new(&staging);

        assert_eq!(run_jobs(&staging, Some(&sandbox), &system), EXIT_FAILED);
        let report = read_jobs_report(&staging).unwrap();
        assert!(!report.jobs[0].ok);
        assert!(retail.join(r"GeneralsOnlineGameData\500_go.big").is_file());
        assert!(!AppPaths::with_data_dir(&sandbox).quarantine().exists());
    }
}
