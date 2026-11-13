//! Setup's Install step (S9; LAUNCHER_LIFECYCLE §2.2 steps 5 and 6, §1.1, §4): what happens after
//! the Install click, in this order:
//!
//! 1. Every line of the Ready list that needs administrator rights (the Visual C++ runtime, Easy
//!    Anti-Cheat) becomes one job of ONE elevated helper (`--serve-jobs`), so Windows asks once.
//!    The prompt comes first, before anything is downloaded: a declined prompt ends here with
//!    nothing downloaded, saved or created. Then, line by line, the job's files are downloaded
//!    and verified into the staging folder (always deleted again) and the job is sent to the
//!    waiting helper over its pipe (`jobpipe`); its result is the line's state. A helper that
//!    exits or a broken pipe fails the remaining administrator lines.
//! 2. The launcher line: the shortcuts chosen on Ready, the anti-cheat choice (`plugins.anticheat`
//!    of settings.json) and, last, the setup itself (`app_state::finish_setup`: launcher.json's
//!    `send_crash_reports`, launcher-ui.json, the Zero Hour folder). The setup counts as finished
//!    only once that save succeeded.
//! 3. The game lines continue in the launcher: its home downloads and installs Generals Online
//!    for the game ("Update and play"), so setup does not duplicate it.
//!
//! Cancel stops before the next item. Every side effect goes through [`InstallSystem`], so tests
//! never elevate, run an installer or write the real desktop, Start menu or registry.

use crate::{
    app_state::{self, AntiCheat, Game, ReadyItem, ReadyStep, Session, SetupChoice, Validation},
    config::UpdaterSettings,
    eac::EacLocations,
    fsutil, jobpipe, log,
    paths::AppPaths,
    settings::json::{GameSettingsFile, LauncherSettingsFile},
    shortcut::{Place, ShortcutWriter},
    uninstall::{self as uninstall_entry, EntryStore},
    updater::{
        Cancel, Progress, UpdateClient, UpdateError,
        helper::{self, ElevatedProcess, Elevator, Job, JobResult},
        prepare,
        runtime::{self, RuntimePackage},
    },
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const AREA: &str = "Setup";

/// The state of one line of the Installing screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineState {
    Waiting,
    Working,
    /// Installed now, or already installed before setup.
    Done,
    Failed,
    /// Continues in the launcher (the game downloads).
    Later,
}

/// What the Install click does, taken from the session when it is clicked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// The Ready list, in install order (the lines of the Installing screen).
    pub steps: Vec<ReadyStep>,
    /// The administrator jobs, in their fixed order; empty when no prompt is needed.
    pub jobs: Vec<Job>,
    pub desktop_shortcut: bool,
    pub start_menu_shortcut: bool,
    pub choice: SetupChoice,
    pub anticheat: AntiCheat,
}

impl Plan {
    /// The plan of the Ready step. Fails like `Session::choice` (folders checked again).
    pub fn from_session(session: &Session) -> Result<Self, Validation> {
        let choice = session.choice()?;
        let steps = session.ready_steps();
        let jobs = steps
            .iter()
            .filter(|step| step.admin && !step.done)
            .filter_map(|step| job_of(step.item))
            .collect();
        let shortcuts = session.offers_shortcuts();
        Ok(Self {
            steps,
            jobs,
            desktop_shortcut: shortcuts && session.ready.desktop_shortcut,
            start_menu_shortcut: shortcuts && session.ready.start_menu_shortcut,
            choice,
            anticheat: session.anticheat(),
        })
    }

    /// Windows asks for administrator permission (once).
    pub fn needs_admin(&self) -> bool {
        !self.jobs.is_empty()
    }

    /// The lines before anything ran: done ones (already installed) and waiting ones.
    pub fn initial_states(&self) -> Vec<LineState> {
        self.steps
            .iter()
            .map(|step| {
                if step.done {
                    LineState::Done
                } else {
                    LineState::Waiting
                }
            })
            .collect()
    }
}

/// The administrator job of a Ready line.
fn job_of(item: ReadyItem) -> Option<Job> {
    match item {
        ReadyItem::Runtime => Some(Job::InstallRuntime),
        ReadyItem::EasyAntiCheat => Some(Job::InstallEac),
        ReadyItem::Launcher | ReadyItem::Game(_) => None,
    }
}

/// Why the elevated helper is not running.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Elevation {
    /// The UAC prompt was declined (error 1223): nothing was downloaded or changed.
    Declined,
    /// The helper could not be started or did not get ready (the reason, for the log and the
    /// failure screen).
    Failed(String),
}

/// The machine, as far as the install touches it; faked in tests.
pub trait InstallSystem: Send + Sync {
    /// Starts the elevated helper (the one UAC prompt) for `jobs`, before anything is
    /// downloaded, and connects to it.
    fn elevate(&self, jobs: &[Job]) -> Result<Box<dyn AdminSession + '_>, Elevation>;
    fn shortcuts(&self) -> &dyn ShortcutWriter;
    /// The running launcher: the launcher line copies it to `AppPaths::installed_exe`, which the
    /// shortcuts and the uninstall entry name (S15).
    fn running_exe(&self) -> PathBuf;
    /// The Apps & features entry; `None` for a `--data-dir` sandbox (`uninstall::entry_store`).
    fn uninstall_entry(&self) -> Option<&dyn EntryStore>;
}

/// The running elevated helper. Dropping it ends the session (and removes the staging folder).
pub trait AdminSession {
    /// Downloads and verifies what `job` needs into its fixed staged place. `progress` gets the
    /// download progress (0 to 1).
    fn stage(
        &mut self,
        job: Job,
        progress: &(dyn Fn(f32) + Send + Sync),
        cancel: &Cancel,
    ) -> Result<(), UpdateError>;
    /// Sends `job` to the helper and waits for its result. `Err` when the helper is gone (it
    /// exited, refused or the pipe broke): no further job can run.
    fn run(&mut self, job: Job) -> Result<JobResult, String>;
    /// Tells the helper that no further job follows.
    fn finish(&mut self);
}

/// What the Installing screen hears while the install runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Line(usize, LineState),
    /// The line being worked on (the item under the progress bar).
    Current(usize),
    /// The overall progress, 0 to 1.
    Fraction(f32),
}

/// The Finished screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finished {
    /// The launcher tab to open (Generals after a Generals-only setup).
    pub start_game: Game,
    /// The Start menu shortcut was created ("Generals Online is in your Start menu.").
    pub start_menu_shortcut: bool,
    pub games: Vec<Game>,
    pub anticheat: AntiCheat,
    /// An installer asked for a Windows restart.
    pub restart_required: bool,
    /// The Zero Hour folder setup saved; `None` when Zero Hour was not set up.
    pub zero_hour: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Finished(Finished),
    /// The administrator prompt was declined; nothing changed.
    Declined,
    /// The line failed; the setup was not saved.
    Failed {
        line: usize,
        message: String,
    },
    /// Cancel was clicked; it stopped before `line`.
    Cancelled {
        line: usize,
    },
}

/// The live state of the Installing screen.
#[derive(Clone, Debug, PartialEq)]
pub struct Tracker {
    pub states: Vec<LineState>,
    pub current: Option<usize>,
    pub fraction: f32,
}

impl Tracker {
    pub fn new(plan: &Plan) -> Self {
        Self {
            states: plan.initial_states(),
            current: None,
            fraction: 0.0,
        }
    }

    pub fn apply(&mut self, event: Event) {
        match event {
            Event::Line(index, state) => {
                if let Some(slot) = self.states.get_mut(index) {
                    *slot = state;
                }
            }
            Event::Current(index) => self.current = Some(index),
            Event::Fraction(value) => self.fraction = value.clamp(0.0, 1.0),
        }
    }
}

/// Runs the install of `plan`. Blocks (staging downloads, the prompt, the helper), so call it off
/// the UI thread.
pub fn run(
    plan: &Plan,
    paths: &AppPaths,
    updater: &UpdaterSettings,
    system: &dyn InstallSystem,
    cancel: &Cancel,
    events: &(dyn Fn(Event) + Send + Sync),
) -> Outcome {
    let total = plan.steps.len().max(1) as f32;
    let mut completed = plan.steps.iter().filter(|step| step.done).count();
    let mut restart_required = false;
    events(Event::Fraction(completed as f32 / total));

    // 1. The administrator part. The prompt comes first, before anything is downloaded or
    // changed; then each job's files are downloaded and verified and the job is handed to the
    // waiting helper, one line after the other.
    if plan.needs_admin() {
        let admin: Vec<(usize, Job)> = plan
            .steps
            .iter()
            .enumerate()
            .filter(|(_, step)| step.admin && !step.done)
            .filter_map(|(index, step)| job_of(step.item).map(|job| (index, job)))
            .collect();
        let first = admin.first().map_or(0, |(index, _)| *index);
        if cancel.is_cancelled() {
            return Outcome::Cancelled { line: first };
        }
        events(Event::Current(first));
        let mut session = match system.elevate(&plan.jobs) {
            Ok(session) => session,
            Err(Elevation::Declined) => {
                log::info(
                    AREA,
                    "Administrator permission was declined; nothing changed",
                );
                return Outcome::Declined;
            }
            Err(Elevation::Failed(message)) => {
                log::warning(
                    AREA,
                    &format!("The setup helper could not be started: {message}"),
                );
                for (index, _) in &admin {
                    events(Event::Line(*index, LineState::Failed));
                }
                return Outcome::Failed {
                    line: first,
                    message,
                };
            }
        };
        let mut failure = None;
        for (position, &(index, job)) in admin.iter().enumerate() {
            // Cancel: the helper hears that no job follows, and nothing after it runs.
            if cancel.is_cancelled() {
                session.finish();
                return Outcome::Cancelled { line: index };
            }
            events(Event::Current(index));
            events(Event::Line(index, LineState::Working));
            let before = completed as f32;
            // The download counts for half of the line; the helper's run for the rest.
            let progress = |fraction: f32| {
                events(Event::Fraction(
                    (before + 0.5 * fraction.clamp(0.0, 1.0)) / total,
                ));
            };
            let result = match session.stage(job, &progress, cancel) {
                Err(UpdateError::Cancelled) => {
                    session.finish();
                    return Outcome::Cancelled { line: index };
                }
                // Its files could not be downloaded or verified: the job is never sent.
                Err(error) => JobResult {
                    job,
                    ok: false,
                    restart_required: false,
                    message: Some(error.to_string()),
                },
                Ok(()) => match session.run(job) {
                    Ok(result) => result,
                    Err(message) => {
                        // The helper is gone: this and every later administrator line fail, and
                        // nothing for the launcher is written.
                        log::warning(AREA, &format!("The setup helper stopped: {message}"));
                        for &(later, _) in &admin[position..] {
                            events(Event::Line(later, LineState::Failed));
                        }
                        return Outcome::Failed {
                            line: index,
                            message,
                        };
                    }
                },
            };
            restart_required |= result.restart_required;
            events(Event::Line(
                index,
                if result.ok {
                    LineState::Done
                } else {
                    LineState::Failed
                },
            ));
            if result.ok {
                completed += 1;
            } else if failure.is_none() {
                let message = result
                    .message
                    .unwrap_or_else(|| format!("{job:?} did not run"));
                failure = Some((index, message));
            }
            events(Event::Fraction(completed as f32 / total));
        }
        session.finish();
        // Ends the session: the helper exits and the staging folder is removed.
        drop(session);
        if let Some((line, message)) = failure {
            log::warning(AREA, &format!("A setup job failed: {message}"));
            return Outcome::Failed { line, message };
        }
    }

    // 2. The launcher: shortcuts, the anti-cheat choice, then the setup itself (last, so the
    // setup only counts as finished when everything before it worked).
    let launcher = plan
        .steps
        .iter()
        .position(|step| step.item == ReadyItem::Launcher)
        .unwrap_or(0);
    if cancel.is_cancelled() {
        return Outcome::Cancelled { line: launcher };
    }
    events(Event::Current(launcher));
    events(Event::Line(launcher, LineState::Working));
    let saved = save_launcher(plan, paths, updater, system);
    if let Err(error) = saved {
        log::error(AREA, "Could not finish the setup", &error);
        events(Event::Line(launcher, LineState::Failed));
        return Outcome::Failed {
            line: launcher,
            message: error.to_string(),
        };
    }
    events(Event::Line(launcher, LineState::Done));

    // 3. The games continue in the launcher (its home installs Generals Online for them).
    for (index, step) in plan.steps.iter().enumerate() {
        if matches!(step.item, ReadyItem::Game(_)) {
            events(Event::Line(index, LineState::Later));
        }
    }
    events(Event::Fraction(1.0));
    log::info(AREA, "Setup finished");
    Outcome::Finished(Finished {
        // The tab finish_setup saved (Generals after a Generals-only setup, else the one kept).
        start_game: app_state::load_ui_state(&paths.ui_state())
            .ok()
            .flatten()
            .map_or_else(
                || plan.choice.start_game().unwrap_or_default(),
                |state| state.game,
            ),
        start_menu_shortcut: plan.start_menu_shortcut,
        games: plan.choice.games(),
        anticheat: plan.anticheat,
        restart_required,
        zero_hour: plan.choice.game_directory.clone(),
    })
}

/// The launcher line: the installed copy of the launcher and its Apps & features entry (S15),
/// the chosen shortcuts (to the installed copy), the anti-cheat choice and the setup.
///
/// Everything that can be checked is checked before anything is written (`preflight`). Every file
/// the line writes is remembered first and put back byte for byte when a later write fails, so a
/// failed line leaves no installed exe, entry, shortcut, settings.json or launcher state behind
/// (an exe and an entry from before are put back). The install store (the Zero Hour folder) is the
/// very last write of `finish_setup`.
fn save_launcher(
    plan: &Plan,
    paths: &AppPaths,
    updater: &UpdaterSettings,
    system: &dyn InstallSystem,
) -> io::Result<()> {
    preflight(plan, paths)?;
    let places: Vec<Place> = [
        (plan.desktop_shortcut, Place::Desktop),
        (plan.start_menu_shortcut, Place::StartMenu),
    ]
    .into_iter()
    .filter_map(|(on, place)| on.then_some(place))
    .collect();
    let mut files = vec![
        paths.settings_json(),
        paths.launcher_json(),
        paths.ui_state(),
    ];
    files.extend(
        places
            .iter()
            .filter_map(|&place| system.shortcuts().path(place)),
    );
    let snapshot = Snapshot::take(&files)?;
    let entry = system.uninstall_entry();
    let previous_entry = entry.map(|entry| entry.read()).transpose()?.flatten();
    let mut exe = None;
    let mut entry_written = false;
    let written = (|| {
        let installed = exe.insert(install_exe(&system.running_exe(), paths)?);
        match entry {
            Some(entry) => {
                let bytes = fs::metadata(&installed.installed)?.len();
                entry_written = true;
                entry.write(&uninstall_entry::entry_values(paths, bytes))?;
                log::info(AREA, "Wrote the Apps & features entry");
            }
            None => log::info(
                AREA,
                "Sandbox (--data-dir): the Apps & features entry is not written",
            ),
        }
        for &place in &places {
            let link = system.shortcuts().write(place, &installed.installed)?;
            log::info(AREA, &format!("Created the shortcut {}", link.display()));
        }
        save_anticheat(paths, plan.anticheat)?;
        app_state::finish_setup(paths, updater, &plan.choice)
    })();
    match &written {
        Ok(()) => {
            if let Some(exe) = &exe {
                exe.finish();
            }
        }
        Err(_) => {
            snapshot.restore();
            if let Some(entry) = entry.filter(|_| entry_written) {
                let restored = match &previous_entry {
                    Some(values) => entry.write(values),
                    None => entry.delete(),
                };
                if let Err(error) = restored {
                    log::error(AREA, "Could not restore the Apps & features entry", &error);
                }
            }
            if let Some(exe) = &exe {
                exe.undo();
            }
        }
    }
    written
}

/// What [`install_exe`] changed, to finish or undo it.
struct InstalledExe {
    installed: PathBuf,
    replaced: PathBuf,
    /// The running exe was copied (it is not the installed one).
    copied: bool,
    /// An installed copy from before was renamed to `.old`.
    moved_old: bool,
}

impl InstalledExe {
    /// After the whole line succeeded: the replaced copy is no longer needed (when it is still
    /// running it stays until the next start, LAUNCHER_LIFECYCLE §6).
    fn finish(&self) {
        if self.moved_old
            && let Err(error) = fs::remove_file(&self.replaced)
        {
            log::info(
                AREA,
                &format!(
                    "{} stays until the next start: {error}",
                    self.replaced.display()
                ),
            );
        }
    }

    /// After a later write failed: the copy goes and the copy from before comes back.
    fn undo(&self) {
        if self.copied
            && let Err(error) = fs::remove_file(&self.installed)
        {
            log::error(AREA, "Could not remove the installed launcher", &error);
        }
        if self.moved_old
            && let Err(error) = fs::rename(&self.replaced, &self.installed)
        {
            log::error(AREA, "Could not restore the installed launcher", &error);
        }
    }
}

/// Whether two paths name the same existing file.
fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Copies the running launcher to `<data root>\GenOnlineLauncher.exe` through a temporary file
/// and a rename (S15, LAUNCHER_LIFECYCLE §2.1 step 3). An installed copy from before is renamed to
/// `GenOnlineLauncher.exe.old` first, the way self-update replaces it (§6; Windows allows renaming
/// a running exe). Nothing is copied when the running exe already is the installed one.
fn install_exe(running: &Path, paths: &AppPaths) -> io::Result<InstalledExe> {
    let installed = paths.installed_exe();
    let replaced = paths.replaced_exe();
    let mut done = InstalledExe {
        installed: installed.clone(),
        replaced: replaced.clone(),
        copied: false,
        moved_old: false,
    };
    if same_file(running, &installed) {
        log::info(AREA, "The launcher already runs from its installed place");
        return Ok(done);
    }
    fs::create_dir_all(paths.local_root())?;
    let mut temporary = installed.as_os_str().to_owned();
    temporary.push(format!(".{}.tmp", fsutil::unique_token()));
    let temporary = PathBuf::from(temporary);
    let result = (|| {
        fs::copy(running, &temporary)?;
        if installed.exists() {
            match fs::remove_file(&replaced) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            fs::rename(&installed, &replaced)?;
            done.moved_old = true;
        }
        if let Err(error) = fs::rename(&temporary, &installed) {
            if done.moved_old {
                fs::rename(&replaced, &installed)?;
                done.moved_old = false;
            }
            return Err(error);
        }
        done.copied = true;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    log::info(
        AREA,
        &format!("Installed the launcher as {}", installed.display()),
    );
    Ok(done)
}

/// How "Open Generals Online" on Finished continues (LAUNCHER_LIFECYCLE §2.1 step 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opening {
    /// This process switches to the launcher home (it is the installed copy, or the installed
    /// copy could not be started).
    InProcess,
    /// The installed copy was started; this downloaded copy exits.
    Started,
}

/// Starts the installed copy, unelevated and with the same `--data-dir`, when `running_exe` is
/// not that copy (a downloaded launcher ran setup). A start that fails is logged and the home
/// opens in this process instead.
pub fn open_installed(
    paths: &AppPaths,
    running_exe: &Path,
    platform: &dyn crate::unelevated::Platform,
) -> Opening {
    let installed = paths.installed_exe();
    if !installed.is_file() || same_file(running_exe, &installed) {
        return Opening::InProcess;
    }
    let mut args = Vec::new();
    if let Some(root) = paths.override_root() {
        args.push("--data-dir".into());
        args.push(root.as_os_str().to_owned());
    }
    let request = crate::unelevated::Request {
        program: installed,
        args,
        working_dir: Some(paths.local_root().to_path_buf()),
    };
    match crate::unelevated::launch_unelevated(platform, &request) {
        Ok(_) => {
            log::info(
                AREA,
                "Started the installed launcher; the downloaded copy closes",
            );
            Opening::Started
        }
        Err(error) => {
            log::error(AREA, "Could not start the installed launcher", &error);
            Opening::InProcess
        }
    }
}

/// The checks of the launcher line that need no write: launcher.json and settings.json can be
/// read (and, when they exist, opened for writing) and the chosen folders still hold their games.
fn preflight(plan: &Plan, paths: &AppPaths) -> io::Result<()> {
    let launcher_json = paths.launcher_json();
    match fs::read(&launcher_json) {
        Ok(bytes) => {
            LauncherSettingsFile::parse(&String::from_utf8_lossy(&bytes))
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
            fs::OpenOptions::new().write(true).open(&launcher_json)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let settings_json = paths.settings_json();
    if GameSettingsFile::try_load(&settings_json)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?
        .is_some()
    {
        fs::OpenOptions::new().write(true).open(&settings_json)?;
    }
    let gone = |_| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "The game files are no longer in the selected folder",
        )
    };
    if let Some(folder) = &plan.choice.game_directory {
        app_state::validate_game(&folder.to_string_lossy()).map_err(gone)?;
    }
    if let Some(folder) = &plan.choice.generals_directory {
        app_state::validate_setup_game(Game::Generals, &folder.to_string_lossy()).map_err(gone)?;
    }
    Ok(())
}

/// The bytes of some files (or that they did not exist), to put back after a failed step.
struct Snapshot(Vec<(PathBuf, Option<Vec<u8>>)>);

impl Snapshot {
    fn take(files: &[PathBuf]) -> io::Result<Self> {
        let mut saved = Vec::new();
        for path in files {
            let bytes = match fs::read(path) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            saved.push((path.clone(), bytes));
        }
        Ok(Self(saved))
    }

    fn restore(&self) {
        for (path, bytes) in &self.0 {
            let restored = match bytes {
                Some(bytes) => fsutil::atomic_write(path, bytes),
                None => match fs::remove_file(path) {
                    Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                    _ => Ok(()),
                },
            };
            if let Err(error) = restored {
                log::error(
                    AREA,
                    &format!("Could not restore {}", path.display()),
                    &error,
                );
            }
        }
    }
}

/// Writes the anti-cheat choice into settings.json (`plugins.anticheat`), keeping every other
/// value. A settings.json that cannot be read fails (`preflight` checks it first).
pub fn save_anticheat(paths: &AppPaths, anticheat: AntiCheat) -> io::Result<()> {
    let path = paths.settings_json();
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    GameSettingsFile::update(&path, |settings| {
        settings.plugins.anticheat = anticheat.provider().to_owned();
    })
    .map_err(|error| io::Error::other(error.to_string()))
}

/// The real machine. `elevate` copies the launcher into a fresh staging folder below
/// `<LocalAppData>\GeneralsOnline\Updates`, starts that copy elevated with `--serve-jobs` through
/// `elevator` (the one UAC prompt) and connects to its pipe; each job's files are then downloaded
/// and verified into the staging folder before the job is sent. The staging folder is removed
/// when the session ends.
pub struct SystemInstall {
    pub paths: AppPaths,
    pub settings: UpdaterSettings,
    pub updates: Option<std::sync::Arc<UpdateClient>>,
    pub runtime: tokio::runtime::Handle,
    pub elevator: std::sync::Arc<dyn Elevator>,
    pub current_exe: PathBuf,
    pub shortcuts: Box<dyn ShortcutWriter>,
    /// `uninstall::entry_store(&paths)`: `None` in a sandbox.
    pub uninstall_entry: Option<Box<dyn EntryStore>>,
}

impl SystemInstall {
    /// Copies the helper, starts it elevated and connects to its pipe.
    fn start_helper(
        &self,
        staging: &Path,
        jobs: &[Job],
    ) -> Result<(Box<dyn ElevatedProcess>, jobpipe::Client), Elevation> {
        let failed = |error: &dyn std::fmt::Display| Elevation::Failed(error.to_string());
        let helper_dir = staging.join("helper");
        fs::create_dir_all(&helper_dir).map_err(|e| failed(&e))?;
        let helper_exe = helper_dir.join(helper::HELPER_EXE);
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
            Err(error) if error.raw_os_error() == Some(crate::eac::ERROR_CANCELLED) => {
                return Err(Elevation::Declined);
            }
            Err(error) => return Err(failed(&UpdateError::HelperStart(error))),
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
        let updates_root = prepare::updates_root(self.paths.local_root());
        let staging = updates_root.join(format!("setup-{}", fsutil::unique_token()));
        match self.start_helper(&staging, jobs) {
            Ok((process, client)) => Ok(Box::new(SystemSession {
                system: self,
                updates_root,
                staging,
                process,
                client: Some(client),
            })),
            Err(error) => {
                prepare::delete_staging(&updates_root, &staging);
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

    fn uninstall_entry(&self) -> Option<&dyn EntryStore> {
        self.uninstall_entry.as_deref()
    }
}

/// The running `--serve-jobs` helper of [`SystemInstall`].
struct SystemSession<'a> {
    system: &'a SystemInstall,
    updates_root: PathBuf,
    staging: PathBuf,
    process: Box<dyn ElevatedProcess>,
    /// `None` once the session ended (done sent, or the pipe broke).
    client: Option<jobpipe::Client>,
}

impl AdminSession for SystemSession<'_> {
    fn stage(
        &mut self,
        job: Job,
        progress: &(dyn Fn(f32) + Send + Sync),
        cancel: &Cancel,
    ) -> Result<(), UpdateError> {
        let system = self.system;
        let downloads = |p: Progress| {
            if let Progress::Downloading { received, total } = p
                && total > 0
            {
                progress(received as f32 / total as f32);
            }
        };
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
                    &downloads,
                    cancel,
                ))?;
            }
            // The installed service needs no download; otherwise the setup comes from the
            // verified release package (never from a game folder).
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
                    cancel,
                ))?;
            }
            Job::InstallEac | Job::RetireOldLauncherMachine => {}
        }
        cancel.check()?;
        progress(1.0);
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
        // The helper exits on `done` or the closed pipe; its copy is in the staging folder.
        match self.process.wait(Some(std::time::Duration::from_secs(30))) {
            Some(code) => log::info(AREA, &format!("The setup helper exited with code {code}")),
            None => log::warning(AREA, "The setup helper is still running"),
        }
        prepare::delete_staging(&self.updates_root, &self.staging);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app_state::{GameSetup, ReadyChoices, Stage},
        detect::{Candidate, Origin},
        i18n::Language,
        registry::Value,
    };
    use std::{path::Path, sync::Mutex};

    /// Records every shortcut instead of writing one.
    #[derive(Default)]
    struct FakeShortcuts {
        written: Mutex<Vec<Place>>,
        /// The target of every shortcut written.
        targets: Mutex<Vec<PathBuf>>,
        /// When set, shortcuts are real files in this folder (to see what a rollback leaves).
        dir: Option<PathBuf>,
        /// This place fails to write.
        fail: Option<Place>,
    }

    impl ShortcutWriter for FakeShortcuts {
        fn write(&self, place: Place, target: &Path) -> io::Result<PathBuf> {
            assert!(target.ends_with("GenOnlineLauncher.exe"));
            if self.fail == Some(place) {
                return Err(io::Error::other("the shortcut folder is read-only"));
            }
            let link = self
                .path(place)
                .unwrap_or_else(|| PathBuf::from(format!("{place:?}.lnk")));
            if self.dir.is_some() {
                fs::write(&link, b"new link").unwrap();
            }
            self.written.lock().unwrap().push(place);
            self.targets.lock().unwrap().push(target.to_path_buf());
            Ok(link)
        }

        fn path(&self, place: Place) -> Option<PathBuf> {
            self.dir
                .as_ref()
                .map(|dir| dir.join(format!("{place:?}.lnk")))
        }
    }

    /// What the fake machine was asked to do, in order.
    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Call {
        /// The UAC prompt (for these jobs).
        Elevate(Vec<Job>),
        /// A job's download and verification.
        Stage(Job),
        /// A job sent to the helper.
        Run(Job),
        /// `done` sent to the helper.
        Finish,
        /// The session ended (helper gone, staging removed).
        End,
    }

    type Answer = Box<dyn Fn(Job, &Cancel) -> Result<JobResult, String> + Send + Sync>;

    /// The fake elevator and helper: records every call and answers each job with `answer`.
    struct FakeSystem {
        calls: Mutex<Vec<Call>>,
        /// `elevate` fails with this.
        elevation: Option<Elevation>,
        /// This job's download fails.
        stage_fails: Option<Job>,
        /// Cancel is clicked while this job downloads.
        cancel_in_stage: Option<Job>,
        answer: Answer,
        shortcuts: FakeShortcuts,
        cancel: Cancel,
        /// The running launcher (a real file in a folder of its own).
        exe_dir: tempfile::TempDir,
        /// The Apps & features entry; `None` is a sandbox.
        entry: Option<FakeEntry>,
        /// Overrides the running exe.
        running: Option<PathBuf>,
    }

    /// The uninstall entry in memory.
    #[derive(Default)]
    struct FakeEntry {
        values: Mutex<Option<Vec<(String, Value)>>>,
    }

    impl FakeEntry {
        fn holding(values: Vec<(String, Value)>) -> Self {
            Self {
                values: Mutex::new(Some(values)),
            }
        }

        fn values(&self) -> Option<Vec<(String, Value)>> {
            self.values.lock().unwrap().clone()
        }
    }

    impl EntryStore for FakeEntry {
        fn read(&self) -> io::Result<Option<Vec<(String, Value)>>> {
            Ok(self.values())
        }
        fn write(&self, values: &[(String, Value)]) -> io::Result<()> {
            *self.values.lock().unwrap() = Some(values.to_vec());
            Ok(())
        }
        fn delete(&self) -> io::Result<()> {
            *self.values.lock().unwrap() = None;
            Ok(())
        }
    }

    impl FakeSystem {
        fn answering(
            answer: impl Fn(Job, &Cancel) -> Result<JobResult, String> + Send + Sync + 'static,
        ) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                elevation: None,
                stage_fails: None,
                cancel_in_stage: None,
                answer: Box::new(answer),
                shortcuts: FakeShortcuts::default(),
                cancel: Cancel::new(),
                exe_dir: {
                    let dir = tempfile::tempdir().unwrap();
                    fs::write(dir.path().join("GenOnlineLauncher.exe"), b"new launcher").unwrap();
                    dir
                },
                entry: Some(FakeEntry::default()),
                running: None,
            }
        }

        /// The launcher runs from `exe` instead of its own folder.
        fn running_from(mut self, exe: &Path) -> Self {
            self.running = Some(exe.to_path_buf());
            self
        }

        fn with_entry(mut self, entry: Option<FakeEntry>) -> Self {
            self.entry = entry;
            self
        }

        fn shortcut_targets(&self) -> Vec<PathBuf> {
            self.shortcuts.targets.lock().unwrap().clone()
        }

        fn entry_values(&self) -> Option<Vec<(String, Value)>> {
            self.entry.as_ref().and_then(FakeEntry::values)
        }

        fn with_shortcuts(mut self, dir: &Path, fail: Option<Place>) -> Self {
            self.shortcuts.dir = Some(dir.to_path_buf());
            self.shortcuts.fail = fail;
            self
        }

        /// Every job succeeds.
        fn accepting() -> Self {
            Self::answering(|job, _| Ok(ok(job)))
        }

        fn elevating(elevation: Elevation) -> Self {
            Self {
                elevation: Some(elevation),
                ..Self::accepting()
            }
        }

        fn calls(&self) -> Vec<Call> {
            self.calls.lock().unwrap().clone()
        }

        fn record(&self, call: Call) {
            self.calls.lock().unwrap().push(call);
        }

        /// The job lists the prompt was shown for.
        fn asked(&self) -> Vec<Vec<Job>> {
            self.calls()
                .into_iter()
                .filter_map(|call| match call {
                    Call::Elevate(jobs) => Some(jobs),
                    _ => None,
                })
                .collect()
        }

        fn shortcuts_written(&self) -> Vec<Place> {
            self.shortcuts.written.lock().unwrap().clone()
        }
    }

    struct FakeSession<'a>(&'a FakeSystem);

    impl AdminSession for FakeSession<'_> {
        fn stage(
            &mut self,
            job: Job,
            progress: &(dyn Fn(f32) + Send + Sync),
            cancel: &Cancel,
        ) -> Result<(), UpdateError> {
            self.0.record(Call::Stage(job));
            progress(0.5);
            if self.0.cancel_in_stage == Some(job) {
                cancel.cancel();
                return Err(UpdateError::Cancelled);
            }
            if self.0.stage_fails == Some(job) {
                return Err(UpdateError::Download("no network".into()));
            }
            Ok(())
        }
        fn run(&mut self, job: Job) -> Result<JobResult, String> {
            self.0.record(Call::Run(job));
            (self.0.answer)(job, &self.0.cancel)
        }
        fn finish(&mut self) {
            self.0.record(Call::Finish);
        }
    }

    impl Drop for FakeSession<'_> {
        fn drop(&mut self) {
            self.0.record(Call::End);
        }
    }

    impl InstallSystem for FakeSystem {
        fn elevate(&self, jobs: &[Job]) -> Result<Box<dyn AdminSession + '_>, Elevation> {
            self.record(Call::Elevate(jobs.to_vec()));
            match &self.elevation {
                Some(elevation) => Err(elevation.clone()),
                None => Ok(Box::new(FakeSession(self))),
            }
        }
        fn shortcuts(&self) -> &dyn ShortcutWriter {
            &self.shortcuts
        }
        fn running_exe(&self) -> PathBuf {
            self.running
                .clone()
                .unwrap_or_else(|| self.exe_dir.path().join("GenOnlineLauncher.exe"))
        }
        fn uninstall_entry(&self) -> Option<&dyn EntryStore> {
            self.entry.as_ref().map(|entry| entry as &dyn EntryStore)
        }
    }

    fn ok(job: Job) -> JobResult {
        JobResult {
            job,
            ok: true,
            restart_required: false,
            message: None,
        }
    }

    fn failed(job: Job) -> JobResult {
        JobResult {
            job,
            ok: false,
            restart_required: false,
            message: Some("exit code 1603".to_owned()),
        }
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        paths: AppPaths,
        zero_hour: PathBuf,
        generals: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let zero_hour = dir.path().join("Zero Hour");
        let generals = dir.path().join("Generals");
        fs::create_dir_all(&zero_hour).unwrap();
        fs::create_dir_all(&generals).unwrap();
        fs::write(zero_hour.join("Generals.exe"), "inert test fixture").unwrap();
        fs::write(zero_hour.join("W3DZH.big"), "inert test fixture").unwrap();
        fs::write(generals.join("generals.exe"), "inert test fixture").unwrap();
        fs::write(generals.join("INI.big"), "inert test fixture").unwrap();
        let paths = AppPaths::with_data_dir(&dir.path().join("data"));
        Fixture {
            _dir: dir,
            paths,
            zero_hour,
            generals,
        }
    }

    fn found(path: &Path, game: Game) -> GameSetup {
        GameSetup {
            found: Some(Candidate {
                path: path.to_path_buf(),
                origin: Origin::Steam,
                game,
            }),
            ..GameSetup::default()
        }
    }

    /// The Ready step of a fresh install with both games found.
    fn ready(fx: &Fixture, anticheat: AntiCheat, runtime_installed: bool) -> Session {
        Session {
            stage: Stage::Ready,
            language: Language::German,
            game_directory: fx.zero_hour.to_string_lossy().into_owned(),
            generals: found(&fx.generals, Game::Generals),
            zero_hour: found(&fx.zero_hour, Game::ZeroHour),
            anticheat: Some(anticheat),
            eac_terms_accepted: true,
            ready: ReadyChoices::default(),
            runtime_installed,
            ..Session::default()
        }
    }

    fn updater() -> UpdaterSettings {
        UpdaterSettings::load_validated().unwrap()
    }

    fn install(fx: &Fixture, session: &Session, system: &FakeSystem) -> (Outcome, Vec<Event>) {
        let plan = Plan::from_session(session).unwrap();
        let events = Mutex::new(Vec::new());
        let outcome = run(
            &plan,
            &fx.paths,
            &updater(),
            system,
            &system.cancel,
            &|event| events.lock().unwrap().push(event),
        );
        (outcome, events.into_inner().unwrap())
    }

    /// Every file setup may write, by name (empty when none exists).
    fn written(fx: &Fixture) -> Vec<String> {
        let mut names = Vec::new();
        for path in [
            fx.paths.ui_state(),
            fx.paths.launcher_json(),
            fx.paths.settings_json(),
        ] {
            if path.exists() {
                names.push(path.file_name().unwrap().to_string_lossy().into_owned());
            }
        }
        if fx.paths.install_store().get().is_some() {
            names.push("install store".into());
        }
        names
    }

    /// S9 (prompt first): the one prompt comes before any download; then each job is sent only
    /// once its files were downloaded and verified, in the fixed order.
    #[test]
    fn the_prompt_comes_before_any_download_and_each_job_follows_its_files() {
        let fx = fixture();
        let system = FakeSystem::accepting();
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        assert_eq!(
            system.calls(),
            [
                Call::Elevate(vec![Job::InstallRuntime, Job::InstallEac]),
                Call::Stage(Job::InstallRuntime),
                Call::Run(Job::InstallRuntime),
                Call::Stage(Job::InstallEac),
                Call::Run(Job::InstallEac),
                Call::Finish,
                Call::End,
            ]
        );
    }

    #[test]
    fn install_without_admin_lines_never_asks() {
        let fx = fixture();
        let system = FakeSystem::accepting();
        let session = ready(&fx, AntiCheat::GeneralsOnline, true);
        assert!(!Plan::from_session(&session).unwrap().needs_admin());
        let (outcome, _) = install(&fx, &session, &system);
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        assert!(system.calls().is_empty());
        // Only the runtime missing: one job.
        let system = FakeSystem::accepting();
        install(&fx, &ready(&fx, AntiCheat::GeneralsOnline, false), &system);
        assert_eq!(system.asked(), [vec![Job::InstallRuntime]]);
    }

    /// A declined prompt downloads nothing and changes nothing; Try again asks again.
    #[test]
    fn a_declined_prompt_downloads_and_changes_nothing_and_try_again_asks_again() {
        let fx = fixture();
        let system = FakeSystem::elevating(Elevation::Declined);
        let session = ready(&fx, AntiCheat::Easy, false);
        let (outcome, _) = install(&fx, &session, &system);
        assert_eq!(outcome, Outcome::Declined);
        assert!(written(&fx).is_empty(), "{:?}", written(&fx));
        assert!(system.shortcuts_written().is_empty());
        // Try again: the same single prompt again, still before any download.
        let (outcome, _) = install(&fx, &session, &system);
        assert_eq!(outcome, Outcome::Declined);
        let both = vec![Job::InstallRuntime, Job::InstallEac];
        assert_eq!(
            system.calls(),
            [Call::Elevate(both.clone()), Call::Elevate(both)]
        );
        assert!(written(&fx).is_empty());
    }

    #[test]
    fn a_helper_that_cannot_start_fails_every_admin_line_and_writes_nothing() {
        let fx = fixture();
        let system = FakeSystem::elevating(Elevation::Failed("no pipe".into()));
        let (outcome, events) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
        assert_eq!(
            outcome,
            Outcome::Failed {
                line: 0,
                message: "no pipe".into()
            }
        );
        assert!(events.contains(&Event::Line(0, LineState::Failed)));
        assert!(events.contains(&Event::Line(1, LineState::Failed)));
        assert_eq!(system.calls().len(), 1);
        assert!(written(&fx).is_empty());
        assert!(system.shortcuts_written().is_empty());
    }

    /// A job whose files could not be downloaded or verified is never sent; the others still run.
    #[test]
    fn a_job_whose_download_fails_is_never_sent() {
        let fx = fixture();
        let system = FakeSystem {
            stage_fails: Some(Job::InstallRuntime),
            ..FakeSystem::accepting()
        };
        let (outcome, events) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
        assert!(
            matches!(&outcome, Outcome::Failed { line: 0, message } if message.contains("no network")),
            "{outcome:?}"
        );
        assert!(!system.calls().contains(&Call::Run(Job::InstallRuntime)));
        assert!(system.calls().contains(&Call::Run(Job::InstallEac)));
        assert!(events.contains(&Event::Line(1, LineState::Done)));
        assert!(written(&fx).is_empty());
    }

    /// The helper died or the pipe broke: the remaining administrator lines fail, nothing more is
    /// downloaded or sent, and nothing for the launcher is written.
    #[test]
    fn a_broken_pipe_fails_the_remaining_admin_lines_and_writes_nothing() {
        let fx = fixture();
        let system = FakeSystem::answering(|_, _| Err("The pipe is being closed.".into()));
        let (outcome, events) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
        assert_eq!(
            outcome,
            Outcome::Failed {
                line: 0,
                message: "The pipe is being closed.".into()
            }
        );
        assert_eq!(
            system.calls(),
            [
                Call::Elevate(vec![Job::InstallRuntime, Job::InstallEac]),
                Call::Stage(Job::InstallRuntime),
                Call::Run(Job::InstallRuntime),
                Call::End,
            ]
        );
        assert!(events.contains(&Event::Line(0, LineState::Failed)));
        assert!(events.contains(&Event::Line(1, LineState::Failed)));
        assert!(!events.contains(&Event::Line(2, LineState::Working)));
        assert!(written(&fx).is_empty());
        assert!(system.shortcuts_written().is_empty());
    }

    #[test]
    fn success_saves_the_setup_and_creates_the_chosen_shortcuts() {
        let fx = fixture();
        let system = FakeSystem::accepting();
        let mut session = ready(&fx, AntiCheat::Easy, false);
        session.ready.send_crash_reports = false;
        let (outcome, _) = install(&fx, &session, &system);
        let Outcome::Finished(finished) = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(
            finished,
            Finished {
                start_game: Game::ZeroHour,
                start_menu_shortcut: true,
                games: vec![Game::Generals, Game::ZeroHour],
                anticheat: AntiCheat::Easy,
                restart_required: false,
                zero_hour: Some(fx.zero_hour.clone()),
            }
        );
        assert_eq!(
            system.shortcuts_written(),
            [Place::Desktop, Place::StartMenu]
        );
        // launcher.json carries the crash report choice; the profile is saved.
        let launcher: serde_json::Value =
            serde_json::from_slice(&fs::read(fx.paths.launcher_json()).unwrap()).unwrap();
        assert_eq!(launcher["send_crash_reports"], false);
        let state = app_state::load_ui_state(&fx.paths.ui_state())
            .unwrap()
            .unwrap();
        assert_eq!(state.language, Language::German);
        assert_eq!(
            state.generals_folder.as_deref(),
            Some(fx.generals.as_path())
        );
        assert_eq!(
            fx.paths.install_store().get().as_deref(),
            Some(fx.zero_hour.to_string_lossy().as_ref())
        );
        let settings = GameSettingsFile::try_load(&fx.paths.settings_json())
            .unwrap()
            .unwrap();
        assert!(settings.is_easy_anticheat());
    }

    #[test]
    fn switched_off_shortcuts_are_not_created_and_the_lead_follows() {
        let fx = fixture();
        let system = FakeSystem::accepting();
        let mut session = ready(&fx, AntiCheat::GeneralsOnline, true);
        session.ready.desktop_shortcut = false;
        session.ready.start_menu_shortcut = false;
        let (outcome, _) = install(&fx, &session, &system);
        let Outcome::Finished(finished) = outcome else {
            panic!("{outcome:?}");
        };
        assert!(!finished.start_menu_shortcut);
        assert!(system.shortcuts_written().is_empty());
        // An upgrade keeps the old launcher's shortcuts: none are offered or created.
        let system = FakeSystem::accepting();
        let mut session = ready(&fx, AntiCheat::GeneralsOnline, true);
        session.upgrade = true;
        install(&fx, &session, &system);
        assert!(system.shortcuts_written().is_empty());
    }

    #[test]
    fn a_generals_only_setup_finishes_on_the_generals_tab() {
        let fx = fixture();
        let system = FakeSystem::accepting();
        let mut session = ready(&fx, AntiCheat::GeneralsOnline, true);
        session.zero_hour.skipped = true;
        let (outcome, _) = install(&fx, &session, &system);
        let Outcome::Finished(finished) = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(finished.start_game, Game::Generals);
        assert_eq!(finished.games, [Game::Generals]);
        let state = app_state::load_ui_state(&fx.paths.ui_state())
            .unwrap()
            .unwrap();
        assert_eq!(state.game, Game::Generals);
        assert_eq!(fx.paths.install_store().get(), None);
    }

    #[test]
    fn every_line_reports_its_state_and_the_games_continue_in_the_launcher() {
        let fx = fixture();
        let system = FakeSystem::accepting();
        let session = ready(&fx, AntiCheat::Easy, false);
        let plan = Plan::from_session(&session).unwrap();
        let (_, events) = install(&fx, &session, &system);
        let mut tracker = Tracker::new(&plan);
        assert!(tracker.states.iter().all(|s| *s == LineState::Waiting));
        // Runtime, Easy Anti-Cheat, launcher, Generals, Zero Hour: one line after the other.
        let lines: Vec<(usize, LineState)> = events
            .iter()
            .filter_map(|event| match *event {
                Event::Line(index, state) => Some((index, state)),
                _ => None,
            })
            .collect();
        assert_eq!(
            lines,
            [
                (0, LineState::Working),
                (0, LineState::Done),
                (1, LineState::Working),
                (1, LineState::Done),
                (2, LineState::Working),
                (2, LineState::Done),
                (3, LineState::Later),
                (4, LineState::Later),
            ]
        );
        for event in &events {
            tracker.apply(*event);
        }
        assert_eq!(tracker.fraction, 1.0);
        assert_eq!(tracker.current, Some(2));
        // The download progress moved the bar while the first line ran.
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::Fraction(f) if *f > 0.0 && *f < 0.2))
        );
    }

    /// Cancel tells the helper `done` and stops before the next item; nothing is saved.
    #[test]
    fn cancel_sends_done_and_stops_before_the_next_item() {
        let fx = fixture();
        // Clicked while the helper runs the runtime: it finishes, Easy Anti-Cheat never starts.
        let system = FakeSystem::answering(|job, cancel| {
            cancel.cancel();
            Ok(ok(job))
        });
        let (outcome, events) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
        assert_eq!(outcome, Outcome::Cancelled { line: 1 });
        assert_eq!(
            system.calls(),
            [
                Call::Elevate(vec![Job::InstallRuntime, Job::InstallEac]),
                Call::Stage(Job::InstallRuntime),
                Call::Run(Job::InstallRuntime),
                Call::Finish,
                Call::End,
            ]
        );
        assert!(!events.contains(&Event::Line(1, LineState::Working)));
        assert!(written(&fx).is_empty());
        assert!(system.shortcuts_written().is_empty());
        // Clicked while Easy Anti-Cheat downloads: it is never sent.
        let system = FakeSystem {
            cancel_in_stage: Some(Job::InstallEac),
            ..FakeSystem::accepting()
        };
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
        assert_eq!(outcome, Outcome::Cancelled { line: 1 });
        assert_eq!(
            &system.calls()[3..],
            [Call::Stage(Job::InstallEac), Call::Finish, Call::End]
        );
        assert!(written(&fx).is_empty());
        // Clicked before anything started: no prompt at all.
        let system = FakeSystem::accepting();
        system.cancel.cancel();
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
        assert_eq!(outcome, Outcome::Cancelled { line: 0 });
        assert!(system.calls().is_empty());
    }

    #[test]
    fn a_failed_job_names_its_line_and_saves_nothing() {
        let fx = fixture();
        let system = FakeSystem::answering(|job, _| {
            Ok(if job == Job::InstallEac {
                failed(job)
            } else {
                ok(job)
            })
        });
        let (outcome, events) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
        assert_eq!(
            outcome,
            Outcome::Failed {
                line: 1,
                message: "exit code 1603".into()
            }
        );
        assert!(events.contains(&Event::Line(0, LineState::Done)));
        assert!(events.contains(&Event::Line(1, LineState::Failed)));
        assert!(written(&fx).is_empty());
        // One job failing never stops the others (as --apply-jobs).
        let system = FakeSystem::answering(|job, _| {
            Ok(if job == Job::InstallRuntime {
                failed(job)
            } else {
                ok(job)
            })
        });
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
        assert!(matches!(outcome, Outcome::Failed { line: 0, .. }));
        assert!(system.calls().contains(&Call::Run(Job::InstallEac)));
        assert!(written(&fx).is_empty());
    }

    #[test]
    fn a_restart_from_an_installer_reaches_the_finished_screen() {
        let fx = fixture();
        let system = FakeSystem::answering(|job, _| {
            Ok(JobResult {
                restart_required: true,
                ..ok(job)
            })
        });
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
        let Outcome::Finished(finished) = outcome else {
            panic!("{outcome:?}");
        };
        assert!(finished.restart_required);
    }

    #[test]
    fn an_unreadable_settings_json_fails_setup_cleanly_and_is_kept() {
        let fx = fixture();
        fs::create_dir_all(fx.paths.settings_json().parent().unwrap()).unwrap();
        fs::write(fx.paths.settings_json(), "{ not json").unwrap();
        let system = FakeSystem::accepting();
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
        assert!(
            matches!(outcome, Outcome::Failed { line: 2, .. }),
            "{outcome:?}"
        );
        assert_eq!(
            fs::read_to_string(fx.paths.settings_json()).unwrap(),
            "{ not json"
        );
        assert!(system.shortcuts_written().is_empty());
        assert!(!fx.paths.ui_state().exists());
        assert!(!fx.paths.launcher_json().exists());
    }

    /// B1: launcher.json is malformed and both shortcut switches are on.
    #[test]
    fn a_broken_launcher_json_fails_before_anything_is_written() {
        let fx = fixture();
        fs::create_dir_all(fx.paths.launcher_json().parent().unwrap()).unwrap();
        fs::write(fx.paths.launcher_json(), "{ broken").unwrap();
        let system = FakeSystem::accepting();
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::GeneralsOnline, true), &system);
        assert!(
            matches!(outcome, Outcome::Failed { line: 1, .. }),
            "{outcome:?}"
        );
        assert!(system.shortcuts_written().is_empty());
        assert!(!fx.paths.settings_json().exists());
        assert!(!fx.paths.ui_state().exists());
        assert_eq!(
            fs::read_to_string(fx.paths.launcher_json()).unwrap(),
            "{ broken"
        );
        assert_eq!(fx.paths.install_store().get(), None);
    }

    /// A step that fails after others wrote puts every file back byte for byte.
    #[test]
    fn a_failing_shortcut_rolls_back_every_file_it_touched() {
        let fx = fixture();
        let links = tempfile::tempdir().unwrap();
        // A desktop shortcut from before setup, and an existing settings.json.
        fs::write(links.path().join("Desktop.lnk"), b"old link").unwrap();
        fs::create_dir_all(fx.paths.settings_json().parent().unwrap()).unwrap();
        fs::write(
            fx.paths.settings_json(),
            "{\"plugins\":{\"anticheat\":\"\"}}",
        )
        .unwrap();
        let system = FakeSystem::accepting().with_shortcuts(links.path(), Some(Place::StartMenu));
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
        assert!(matches!(outcome, Outcome::Failed { .. }), "{outcome:?}");
        assert_eq!(
            fs::read(links.path().join("Desktop.lnk")).unwrap(),
            b"old link"
        );
        assert!(!links.path().join("StartMenu.lnk").exists());
        assert_eq!(
            fs::read_to_string(fx.paths.settings_json()).unwrap(),
            "{\"plugins\":{\"anticheat\":\"\"}}"
        );
        assert!(!fx.paths.ui_state().exists());
        assert!(!fx.paths.launcher_json().exists());
        assert_eq!(fx.paths.install_store().get(), None);
        // A new shortcut written before the failure is removed again.
        fs::remove_file(links.path().join("Desktop.lnk")).unwrap();
        install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
        assert!(!links.path().join("Desktop.lnk").exists());
    }

    /// B2: both games found, Zero Hour switched off: Zero Hour is never saved or opened.
    #[test]
    fn a_switched_off_zero_hour_is_never_saved_or_opened() {
        let fx = fixture();
        let system = FakeSystem::accepting();
        let mut session = ready(&fx, AntiCheat::GeneralsOnline, true);
        session.zero_hour.skipped = true;
        let (outcome, _) = install(&fx, &session, &system);
        let Outcome::Finished(finished) = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(finished.zero_hour, None);
        // "Open Generals Online".
        session.open_launcher(finished.start_game, finished.zero_hour.as_deref());
        assert_eq!(session.stage, Stage::Launcher);
        assert_eq!(session.game, Game::Generals);
        assert!(session.game_directory.is_empty());
        assert_eq!(fx.paths.install_store().get(), None);
        let reopened = app_state::initial_session_for(&fx.paths, &updater(), Language::English);
        assert_eq!(reopened.stage, Stage::Launcher);
        assert_eq!(reopened.game, Game::Generals);
        assert!(reopened.game_directory.is_empty());
        // With Zero Hour on, it opens with its folder.
        let mut session = ready(&fx, AntiCheat::GeneralsOnline, true);
        let (outcome, _) = install(&fx, &session, &FakeSystem::accepting());
        let Outcome::Finished(finished) = outcome else {
            panic!("{outcome:?}");
        };
        session.open_launcher(finished.start_game, finished.zero_hour.as_deref());
        assert_eq!(session.game_directory, fx.zero_hour.to_string_lossy());
    }

    /// The files directly in the data root (to see that no temporary copy is left behind).
    fn data_root_files(fx: &Fixture) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(fx.paths.local_root())
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    /// S15: Install copies the running launcher into the data root and both shortcuts start that
    /// installed copy, not the downloaded one.
    #[test]
    fn install_copies_the_launcher_and_the_shortcuts_start_the_installed_copy() {
        let fx = fixture();
        let system = FakeSystem::accepting();
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        let installed = fx.paths.installed_exe();
        assert_eq!(fs::read(&installed).unwrap(), b"new launcher");
        assert_eq!(system.shortcut_targets(), [installed.clone(), installed]);
        assert!(!fx.paths.replaced_exe().exists());
        assert_eq!(
            data_root_files(&fx),
            ["GenOnlineLauncher.exe", "launcher-ui.json", "launcher.json"]
        );
    }

    /// S15 (LAUNCHER_LIFECYCLE §6): an older installed copy is renamed to `.old` and replaced; the
    /// `.old` goes once the line succeeded.
    #[test]
    fn an_older_installed_copy_is_replaced() {
        let fx = fixture();
        fs::create_dir_all(fx.paths.local_root()).unwrap();
        fs::write(fx.paths.installed_exe(), b"old launcher").unwrap();
        fs::write(fx.paths.replaced_exe(), b"older launcher").unwrap();
        let system = FakeSystem::accepting();
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        assert_eq!(fs::read(fx.paths.installed_exe()).unwrap(), b"new launcher");
        assert!(!fx.paths.replaced_exe().exists());
    }

    /// S15: the installed copy running setup again is not copied over itself.
    #[test]
    fn the_installed_copy_is_not_copied_over_itself() {
        let fx = fixture();
        fs::create_dir_all(fx.paths.local_root()).unwrap();
        fs::write(fx.paths.installed_exe(), b"installed launcher").unwrap();
        let system = FakeSystem::accepting().running_from(&fx.paths.installed_exe());
        // Held open without delete sharing: any rename or replacement of it would fail.
        #[cfg(windows)]
        let _held = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .read(true)
                .share_mode(1) // FILE_SHARE_READ
                .open(fx.paths.installed_exe())
                .unwrap()
        };
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        assert_eq!(
            fs::read(fx.paths.installed_exe()).unwrap(),
            b"installed launcher"
        );
        assert!(!fx.paths.replaced_exe().exists());
        assert_eq!(
            system.shortcut_targets(),
            [fx.paths.installed_exe(), fx.paths.installed_exe()]
        );
    }

    /// S15: the Apps & features entry names the installed copy.
    #[test]
    fn the_uninstall_entry_names_the_installed_copy() {
        let fx = fixture();
        let system = FakeSystem::accepting();
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        let exe = fx.paths.installed_exe().to_string_lossy().into_owned();
        let text = |name: &str, value: &str| (name.to_owned(), Value::String(value.to_owned()));
        assert_eq!(
            system.entry_values().unwrap(),
            vec![
                text("DisplayName", "Generals Online"),
                text("DisplayVersion", env!("CARGO_PKG_VERSION")),
                text("Publisher", "Generals Online"),
                text("DisplayIcon", &exe),
                text("InstallLocation", &fx.paths.local_root().to_string_lossy()),
                // "new launcher" is 12 bytes: one KB, rounded up.
                ("EstimatedSize".to_owned(), Value::Dword(1)),
                text("UninstallString", &format!("\"{exe}\" --uninstall")),
                text(
                    "QuietUninstallString",
                    &format!("\"{exe}\" --uninstall --silent")
                ),
                ("NoModify".to_owned(), Value::Dword(1)),
                ("NoRepair".to_owned(), Value::Dword(1)),
            ]
        );
    }

    /// S15 (L27): a `--data-dir` sandbox has no entry store, and its install writes no entry.
    #[test]
    fn a_sandbox_writes_no_uninstall_entry() {
        struct Folders(PathBuf);
        impl crate::paths::FolderProvider for Folders {
            fn documents(&self) -> Option<PathBuf> {
                Some(self.0.join("Documents"))
            }
            fn local_app_data(&self) -> Option<PathBuf> {
                Some(self.0.join("Local"))
            }
        }
        let fx = fixture();
        assert!(uninstall_entry::entry_store(&fx.paths).is_none());
        // Only built, never used: the real store writes the real registry.
        let real = AppPaths::from_folders(&Folders(fx.paths.local_root().to_path_buf()));
        assert!(uninstall_entry::entry_store(&real).is_some());
        let system = FakeSystem::accepting().with_entry(None);
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        assert_eq!(fs::read(fx.paths.installed_exe()).unwrap(), b"new launcher");
    }

    /// S15: a later write that fails leaves no installed copy and no entry behind.
    #[test]
    fn a_failing_shortcut_removes_the_new_copy_and_entry() {
        let fx = fixture();
        let links = tempfile::tempdir().unwrap();
        let system = FakeSystem::accepting().with_shortcuts(links.path(), Some(Place::StartMenu));
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
        assert!(matches!(outcome, Outcome::Failed { .. }), "{outcome:?}");
        assert_eq!(system.entry_values(), None);
        assert!(!fx.paths.installed_exe().exists());
        assert!(!fx.paths.replaced_exe().exists());
        assert!(
            data_root_files(&fx).is_empty(),
            "{:?}",
            data_root_files(&fx)
        );
        assert_eq!(fx.paths.install_store().get(), None);
    }

    /// S15: after a failed later write, the installed copy and the entry from before are back.
    #[test]
    fn a_failing_shortcut_restores_the_previous_copy_and_entry() {
        let fx = fixture();
        fs::create_dir_all(fx.paths.local_root()).unwrap();
        fs::write(fx.paths.installed_exe(), b"old launcher").unwrap();
        let before = vec![
            (
                "DisplayName".to_owned(),
                Value::String("Generals Online".into()),
            ),
            ("DisplayVersion".to_owned(), Value::String("1.0.0".into())),
        ];
        let links = tempfile::tempdir().unwrap();
        let system = FakeSystem::accepting()
            .with_shortcuts(links.path(), Some(Place::StartMenu))
            .with_entry(Some(FakeEntry::holding(before.clone())));
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
        assert!(matches!(outcome, Outcome::Failed { .. }), "{outcome:?}");
        assert_eq!(system.entry_values(), Some(before));
        assert_eq!(fs::read(fx.paths.installed_exe()).unwrap(), b"old launcher");
        assert!(!fx.paths.replaced_exe().exists());
        assert_eq!(data_root_files(&fx), ["GenOnlineLauncher.exe"]);
    }

    /// Records what would be started instead of starting it.
    #[derive(Default)]
    struct FakePlatform {
        started: Mutex<Vec<crate::unelevated::Request>>,
        fails: bool,
    }

    impl crate::unelevated::Platform for FakePlatform {
        fn is_elevated(&self) -> bool {
            false
        }
        fn spawn_plain(&self, request: &crate::unelevated::Request) -> io::Result<()> {
            if self.fails {
                return Err(io::Error::other("no such file"));
            }
            self.started.lock().unwrap().push(request.clone());
            Ok(())
        }
        fn spawn_as_shell_user(
            &self,
            _request: &crate::unelevated::Request,
        ) -> Result<(), crate::unelevated::ShellError> {
            unreachable!("not elevated")
        }
        fn warn(&self, _message: &str) {}
    }

    /// LAUNCHER_LIFECYCLE §2.1 step 4: Finished in a downloaded copy starts the installed copy
    /// (unelevated, with the same `--data-dir`) and the downloaded copy closes.
    #[test]
    fn finished_in_a_downloaded_copy_starts_the_installed_copy() {
        let fx = fixture();
        let system = FakeSystem::accepting();
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        let platform = FakePlatform::default();
        let opening = open_installed(&fx.paths, &system.running_exe(), &platform);
        assert_eq!(opening, Opening::Started);
        assert_eq!(
            *platform.started.lock().unwrap(),
            [crate::unelevated::Request {
                program: fx.paths.installed_exe(),
                args: vec![
                    "--data-dir".into(),
                    fx.paths.override_root().unwrap().as_os_str().to_owned(),
                ],
                working_dir: Some(fx.paths.local_root().to_path_buf()),
            }]
        );
        // A copy that cannot be started: the home opens in this process.
        let failing = FakePlatform {
            fails: true,
            ..FakePlatform::default()
        };
        assert_eq!(
            open_installed(&fx.paths, &system.running_exe(), &failing),
            Opening::InProcess
        );
    }

    /// The previous behaviour: the installed copy itself (or no installed copy at all) switches to
    /// the launcher home in this process and starts nothing.
    #[test]
    fn finished_in_the_installed_copy_opens_the_home_in_this_process() {
        let fx = fixture();
        let platform = FakePlatform::default();
        assert_eq!(
            open_installed(
                &fx.paths,
                Path::new(r"C:\Downloads\GenOnlineLauncher.exe"),
                &platform
            ),
            Opening::InProcess
        );
        fs::create_dir_all(fx.paths.local_root()).unwrap();
        fs::write(fx.paths.installed_exe(), b"installed launcher").unwrap();
        assert_eq!(
            open_installed(&fx.paths, &fx.paths.installed_exe(), &platform),
            Opening::InProcess
        );
        assert!(platform.started.lock().unwrap().is_empty());
    }
}
