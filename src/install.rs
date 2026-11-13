//! Setup's Install step (S9; LAUNCHER_LIFECYCLE §2.2 steps 5 and 6, §1.1, §4): what happens after
//! the Install click, in this order:
//!
//! 1. Every line of the Ready list that needs administrator rights (the Visual C++ runtime, Easy
//!    Anti-Cheat) becomes one job of ONE elevated helper run, so Windows asks once. What the jobs
//!    need is staged first (verified downloads in a staging folder that is always deleted again).
//!    A declined prompt ends here: nothing was saved, no shortcut was created.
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
    fsutil, log,
    paths::AppPaths,
    settings::json::{GameSettingsFile, LauncherSettingsFile},
    shortcut::{Place, ShortcutWriter},
    updater::{
        Cancel, Progress, UpdateClient, UpdateError,
        helper::{self, Elevator, Job, JobsReport},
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

/// How the elevated part ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdminOutcome {
    /// The helper ran; one result per job.
    Done(JobsReport),
    /// The UAC prompt was declined (error 1223): nothing ran.
    Declined,
    /// Cancelled while staging, before the prompt.
    Cancelled,
    /// Staging or starting the helper failed (the reason, for the log and the failure screen).
    Failed(String),
}

/// The machine, as far as the install touches it; faked in tests.
pub trait InstallSystem: Send + Sync {
    /// Stages what `jobs` need, then runs all of them in one elevated helper (one UAC prompt)
    /// and waits for it. `progress` gets the staging progress (0 to 1).
    fn run_admin_jobs(
        &self,
        jobs: &[Job],
        progress: &(dyn Fn(f32) + Send + Sync),
        cancel: &Cancel,
    ) -> AdminOutcome;
    fn shortcuts(&self) -> &dyn ShortcutWriter;
    /// The executable the shortcuts start (the running launcher).
    fn launcher_exe(&self) -> PathBuf;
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

    // 1. The administrator part: one helper run, one prompt, before anything else changes.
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
        for (index, _) in &admin {
            events(Event::Line(*index, LineState::Working));
        }
        let before = completed as f32;
        let share = admin.len() as f32;
        // Staging counts for half of the administrator lines; the helper run for the rest.
        let progress = |fraction: f32| {
            events(Event::Fraction(
                (before + share * 0.5 * fraction.clamp(0.0, 1.0)) / total,
            ));
        };
        match system.run_admin_jobs(&plan.jobs, &progress, cancel) {
            AdminOutcome::Declined => {
                log::info(
                    AREA,
                    "Administrator permission was declined; nothing changed",
                );
                return Outcome::Declined;
            }
            AdminOutcome::Cancelled => return Outcome::Cancelled { line: first },
            AdminOutcome::Failed(message) => {
                log::warning(AREA, &format!("The administrator part failed: {message}"));
                for (index, _) in &admin {
                    events(Event::Line(*index, LineState::Failed));
                }
                return Outcome::Failed {
                    line: first,
                    message,
                };
            }
            AdminOutcome::Done(report) => {
                let mut failure = None;
                for (index, job) in &admin {
                    let result = report.jobs.iter().find(|result| result.job == *job);
                    let ok = result.is_some_and(|result| result.ok);
                    restart_required |= result.is_some_and(|result| result.restart_required);
                    events(Event::Line(
                        *index,
                        if ok {
                            LineState::Done
                        } else {
                            LineState::Failed
                        },
                    ));
                    if ok {
                        completed += 1;
                    } else if failure.is_none() {
                        let message = result
                            .and_then(|result| result.message.clone())
                            .or_else(|| report.error.clone())
                            .unwrap_or_else(|| format!("{job:?} did not run"));
                        failure = Some((*index, message));
                    }
                }
                events(Event::Fraction(completed as f32 / total));
                if let Some((line, message)) = failure {
                    log::warning(AREA, &format!("A setup job failed: {message}"));
                    return Outcome::Failed { line, message };
                }
            }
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

/// The launcher line: the chosen shortcuts, the anti-cheat choice and the setup.
///
/// Everything that can be checked is checked before anything is written (`preflight`). Every file
/// the line writes is remembered first and put back byte for byte when a later write fails, so a
/// failed line leaves no shortcut, settings.json or launcher state behind. The install store (the
/// Zero Hour folder) is the very last write of `finish_setup`.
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
    let written = (|| {
        let exe = system.launcher_exe();
        for &place in &places {
            let link = system.shortcuts().write(place, &exe)?;
            log::info(AREA, &format!("Created the shortcut {}", link.display()));
        }
        save_anticheat(paths, plan.anticheat)?;
        app_state::finish_setup(paths, updater, &plan.choice)
    })();
    if written.is_err() {
        snapshot.restore();
    }
    written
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

/// The real machine: stages the jobs' files below `<LocalAppData>\GeneralsOnline\Updates`, starts
/// the helper copy elevated with `--apply-jobs` through `elevator` and waits for it. The staging
/// folder is always removed afterwards.
pub struct SystemInstall {
    pub paths: AppPaths,
    pub settings: UpdaterSettings,
    pub updates: Option<std::sync::Arc<UpdateClient>>,
    pub runtime: tokio::runtime::Handle,
    pub elevator: std::sync::Arc<dyn Elevator>,
    pub current_exe: PathBuf,
    pub shortcuts: Box<dyn ShortcutWriter>,
}

impl SystemInstall {
    /// Stages and runs the jobs; `Err` only for staging problems (cancelled included).
    fn stage_and_run(
        &self,
        staging: &Path,
        jobs: &[Job],
        progress: &(dyn Fn(f32) + Send + Sync),
        cancel: &Cancel,
    ) -> Result<AdminOutcome, UpdateError> {
        let helper_dir = staging.join("helper");
        fs::create_dir_all(&helper_dir)?;
        let helper_exe = helper_dir.join(helper::HELPER_EXE);
        fs::copy(&self.current_exe, &helper_exe)?;
        let downloads = |p: Progress| {
            if let Progress::Downloading { received, total } = p
                && total > 0
            {
                progress(received as f32 / total as f32);
            }
        };
        if jobs.contains(&Job::InstallRuntime) {
            let package =
                RuntimePackage::from_settings(&self.settings.game_runtime.for_this_system())?;
            let http = runtime::http_client().map_err(|e| UpdateError::Download(e.to_string()))?;
            self.runtime
                .block_on(runtime::stage(&http, &package, staging, &downloads, cancel))?;
        }
        // The installed service needs no download; otherwise the setup comes from the verified
        // release package (never from a game folder).
        if jobs.contains(&Job::InstallEac) && EacLocations::service_setup().is_none() {
            let client = self
                .updates
                .as_ref()
                .ok_or_else(|| UpdateError::Download("no HTTP client".into()))?;
            self.runtime.block_on(prepare::download_eac_setup(
                client,
                &self.settings,
                &staging.join(helper::EAC_DIR).join(helper::EAC_SETUP),
                &std::env::temp_dir(),
                cancel,
            ))?;
        }
        cancel.check()?;
        helper::write_jobs(staging, jobs)?;
        progress(1.0);
        let args = helper::apply_jobs_arguments(staging, self.paths.override_root());
        log::info(AREA, "Starting the setup helper (administrator permission)");
        Ok(
            match self
                .elevator
                .launch_and_wait(&helper_exe, &args, &helper_dir)
            {
                Err(error) if error.raw_os_error() == Some(crate::eac::ERROR_CANCELLED) => {
                    AdminOutcome::Declined
                }
                Err(error) => AdminOutcome::Failed(UpdateError::HelperStart(error).to_string()),
                Ok(code) => match helper::read_jobs_report(staging) {
                    Some(report) => match &report.error {
                        Some(error) => AdminOutcome::Failed(error.clone()),
                        None => AdminOutcome::Done(report),
                    },
                    None => AdminOutcome::Failed(format!(
                        "The setup helper exited with code {code} without a result."
                    )),
                },
            },
        )
    }
}

impl InstallSystem for SystemInstall {
    fn run_admin_jobs(
        &self,
        jobs: &[Job],
        progress: &(dyn Fn(f32) + Send + Sync),
        cancel: &Cancel,
    ) -> AdminOutcome {
        let updates_root = prepare::updates_root(self.paths.local_root());
        let staging = updates_root.join(format!("setup-{}", fsutil::unique_token()));
        let outcome = self.stage_and_run(&staging, jobs, progress, cancel);
        prepare::delete_staging(&updates_root, &staging);
        match outcome {
            Ok(outcome) => outcome,
            Err(UpdateError::Cancelled) => AdminOutcome::Cancelled,
            Err(error) => AdminOutcome::Failed(error.to_string()),
        }
    }

    fn shortcuts(&self) -> &dyn ShortcutWriter {
        self.shortcuts.as_ref()
    }

    fn launcher_exe(&self) -> PathBuf {
        self.current_exe.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app_state::{GameSetup, ReadyChoices, Stage},
        detect::{Candidate, Origin},
        i18n::Language,
        updater::helper::JobResult,
    };
    use std::{path::Path, sync::Mutex};

    /// Records every shortcut instead of writing one.
    #[derive(Default)]
    struct FakeShortcuts {
        written: Mutex<Vec<Place>>,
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
            Ok(link)
        }

        fn path(&self, place: Place) -> Option<PathBuf> {
            self.dir
                .as_ref()
                .map(|dir| dir.join(format!("{place:?}.lnk")))
        }
    }

    type Answer = Box<dyn Fn(&[Job], &Cancel) -> AdminOutcome + Send + Sync>;

    /// The fake elevator: records each job list it was asked for and answers with `answer`.
    struct FakeSystem {
        asked: Mutex<Vec<Vec<Job>>>,
        answer: Answer,
        shortcuts: FakeShortcuts,
    }

    impl FakeSystem {
        fn answering(
            answer: impl Fn(&[Job], &Cancel) -> AdminOutcome + Send + Sync + 'static,
        ) -> Self {
            Self {
                asked: Mutex::new(Vec::new()),
                answer: Box::new(answer),
                shortcuts: FakeShortcuts::default(),
            }
        }

        fn with_shortcuts(mut self, dir: &Path, fail: Option<Place>) -> Self {
            self.shortcuts.dir = Some(dir.to_path_buf());
            self.shortcuts.fail = fail;
            self
        }

        /// Every job succeeds.
        fn accepting() -> Self {
            Self::answering(|jobs, _| AdminOutcome::Done(report(jobs, |_| true)))
        }

        fn asked(&self) -> Vec<Vec<Job>> {
            self.asked.lock().unwrap().clone()
        }

        fn shortcuts_written(&self) -> Vec<Place> {
            self.shortcuts.written.lock().unwrap().clone()
        }
    }

    impl InstallSystem for FakeSystem {
        fn run_admin_jobs(
            &self,
            jobs: &[Job],
            progress: &(dyn Fn(f32) + Send + Sync),
            cancel: &Cancel,
        ) -> AdminOutcome {
            self.asked.lock().unwrap().push(jobs.to_vec());
            progress(0.5);
            (self.answer)(jobs, cancel)
        }
        fn shortcuts(&self) -> &dyn ShortcutWriter {
            &self.shortcuts
        }
        fn launcher_exe(&self) -> PathBuf {
            PathBuf::from(r"C:\Users\A\AppData\Local\Generals Online\GenOnlineLauncher.exe")
        }
    }

    fn report(jobs: &[Job], ok: impl Fn(Job) -> bool) -> JobsReport {
        JobsReport {
            jobs: jobs
                .iter()
                .map(|&job| JobResult {
                    job,
                    ok: ok(job),
                    restart_required: false,
                    message: (!ok(job)).then(|| "exit code 1603".to_owned()),
                })
                .collect(),
            error: None,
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
            &Cancel::new(),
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

    #[test]
    fn install_with_admin_lines_asks_once_with_every_job_in_order() {
        let fx = fixture();
        let system = FakeSystem::accepting();
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        assert_eq!(system.asked(), [vec![Job::InstallRuntime, Job::InstallEac]]);
    }

    #[test]
    fn install_without_admin_lines_never_asks() {
        let fx = fixture();
        let system = FakeSystem::accepting();
        let session = ready(&fx, AntiCheat::GeneralsOnline, true);
        assert!(!Plan::from_session(&session).unwrap().needs_admin());
        let (outcome, _) = install(&fx, &session, &system);
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        assert!(system.asked().is_empty());
        // Only the runtime missing: one job.
        let system = FakeSystem::accepting();
        install(&fx, &ready(&fx, AntiCheat::GeneralsOnline, false), &system);
        assert_eq!(system.asked(), [vec![Job::InstallRuntime]]);
    }

    #[test]
    fn a_declined_prompt_changes_nothing_and_try_again_asks_again() {
        let fx = fixture();
        let system = FakeSystem::answering(|_, _| AdminOutcome::Declined);
        let session = ready(&fx, AntiCheat::Easy, true);
        let (outcome, _) = install(&fx, &session, &system);
        assert_eq!(outcome, Outcome::Declined);
        assert!(written(&fx).is_empty(), "{:?}", written(&fx));
        assert!(system.shortcuts_written().is_empty());
        // Try again: the same single prompt again.
        let (outcome, _) = install(&fx, &session, &system);
        assert_eq!(outcome, Outcome::Declined);
        assert_eq!(
            system.asked(),
            [vec![Job::InstallEac], vec![Job::InstallEac]]
        );
        assert!(written(&fx).is_empty());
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
        // Runtime, Easy Anti-Cheat, launcher, Generals, Zero Hour.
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
                (1, LineState::Working),
                (0, LineState::Done),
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
        // The staging progress moved the bar while the administrator part ran.
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::Fraction(f) if *f > 0.0 && *f < 0.5))
        );
    }

    #[test]
    fn cancel_stops_before_the_next_item_and_saves_nothing() {
        let fx = fixture();
        // Cancel is clicked while the administrator part runs: it finishes, nothing after it.
        let system = FakeSystem::answering(|jobs, cancel| {
            cancel.cancel();
            AdminOutcome::Done(report(jobs, |_| true))
        });
        let (outcome, events) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
        assert_eq!(outcome, Outcome::Cancelled { line: 2 });
        assert!(!events.contains(&Event::Line(2, LineState::Working)));
        assert!(written(&fx).is_empty());
        assert!(system.shortcuts_written().is_empty());
        // Cancelled while staging, before the prompt.
        let system = FakeSystem::answering(|_, _| AdminOutcome::Cancelled);
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
        assert_eq!(outcome, Outcome::Cancelled { line: 0 });
        assert!(written(&fx).is_empty());
    }

    #[test]
    fn a_failed_job_names_its_line_and_saves_nothing() {
        let fx = fixture();
        let system = FakeSystem::answering(|jobs, _| {
            AdminOutcome::Done(report(jobs, |job| job != Job::InstallEac))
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
        // The helper could not be staged or started at all.
        let system = FakeSystem::answering(|_, _| AdminOutcome::Failed("no network".into()));
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
        assert_eq!(
            outcome,
            Outcome::Failed {
                line: 0,
                message: "no network".into()
            }
        );
        assert!(written(&fx).is_empty());
    }

    #[test]
    fn a_restart_from_an_installer_reaches_the_finished_screen() {
        let fx = fixture();
        let system = FakeSystem::answering(|jobs, _| {
            let mut report = report(jobs, |_| true);
            report.jobs[0].restart_required = true;
            AdminOutcome::Done(report)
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
}
