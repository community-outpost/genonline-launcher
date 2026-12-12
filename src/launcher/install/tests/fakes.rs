use crate::{
    game::{
        detect::{Candidate, Origin},
        legacy,
        paths::{AppPaths, installed_exe_name},
    },
    launcher::{
        app_state::{AntiCheat, Game, GameSetup, ReadyChoices, Session, Stage},
        install::{AdminSession, Elevation, Event, InstallSystem, Outcome, Plan, run},
        uninstall::EntryStore,
    },
    platform::{
        launcher_install::LauncherInstall,
        registry::Value,
        shortcut::{self, Place, ShortcutWriter},
    },
    settings::config::UpdaterSettings,
    text::i18n::Language,
    updater::{
        Cancel, Progress, UpdateError,
        helper::{Job, JobResult},
        selfupdate::Version,
    },
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// Records every shortcut instead of writing one.
#[derive(Default)]
pub(super) struct FakeShortcuts {
    pub(super) written: Mutex<Vec<Place>>,
    pub(super) targets: Mutex<Vec<PathBuf>>,
    /// When set, shortcuts are real files in this folder (to see what a rollback leaves).
    pub(super) dir: Option<PathBuf>,
    pub(super) fail: Option<Place>,
    pub(super) rewritten: Mutex<Vec<PathBuf>>,
    pub(super) fail_at: Option<PathBuf>,
}

impl ShortcutWriter for FakeShortcuts {
    fn write(&self, place: Place, target: &Path) -> io::Result<PathBuf> {
        assert!(target.ends_with(installed_exe_name()));
        if self.fail == Some(place) {
            return Err(io::Error::other("the shortcut folder is read-only"));
        }
        let link = self
            .path(place)
            .unwrap_or_else(|| PathBuf::from(format!("{place:?}.lnk")));
        if self.dir.is_some() {
            fs::write(&link, target.to_string_lossy().as_bytes()).unwrap();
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

    /// A fake link holds its target as text.
    fn target(&self, link: &Path) -> io::Result<Option<PathBuf>> {
        Ok(Some(PathBuf::from(fs::read_to_string(link)?)))
    }

    fn link_folders(&self) -> Vec<PathBuf> {
        self.dir.iter().cloned().collect()
    }

    fn write_at(&self, link: &Path, target: &Path) -> io::Result<()> {
        assert!(target.ends_with(installed_exe_name()));
        assert!(link.exists(), "only an existing link is rewritten");
        if self.fail_at.as_deref() == Some(link) {
            return Err(io::Error::other("the shortcut is read-only"));
        }
        fs::write(link, target.to_string_lossy().as_bytes())?;
        self.rewritten.lock().unwrap().push(link.to_path_buf());
        Ok(())
    }

    fn write_link(&self, link: &Path, target: &Path) -> io::Result<()> {
        fs::write(link, target.to_string_lossy().as_bytes())
    }
}

/// What the fake machine was asked to do, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Call {
    Elevate(Vec<Job>),
    Stage(Job),
    Run(Job),
    Finish,
    /// The session ended (helper gone, staging removed).
    End,
    FixIni(Game, PathBuf),
}

pub(super) type Answer = Box<dyn Fn(Job, &Cancel) -> Result<JobResult, String> + Send + Sync>;

/// The fake elevator and helper: records every call and answers each job with `answer`.
pub(super) struct FakeSystem {
    pub(super) calls: Mutex<Vec<Call>>,
    pub(super) elevation: Option<Elevation>,
    pub(super) stage_fails: Option<Job>,
    pub(super) cancel_in_stage: Option<Job>,
    pub(super) answer: Answer,
    pub(super) shortcuts: FakeShortcuts,
    pub(super) cancel: Cancel,
    /// The running launcher (a real file in a folder of its own).
    pub(super) exe_dir: tempfile::TempDir,
    /// The Apps & features entry, where `None` is a sandbox.
    pub(super) entry: Option<FakeEntry>,
    pub(super) running: Option<PathBuf>,
    /// The old launchers' folders (none by default).
    pub(super) folders: shortcut::Folders,
    pub(super) registry: FakeRegistry,
    pub(super) ini_fails: Option<String>,
    /// The installed launcher is newer than the running one.
    pub(super) newer_installed: Option<Version>,
    pub(super) launcher_install: LauncherInstall,
}

#[derive(Default)]
pub(super) struct FakeRegistry {
    pub(super) keys: Mutex<Vec<(crate::platform::registry::Hive, String)>>,
}

impl FakeRegistry {
    pub(super) fn has(&self, hive: crate::platform::registry::Hive, key: &str) -> bool {
        self.keys
            .lock()
            .unwrap()
            .iter()
            .any(|(h, k)| *h == hive && k.eq_ignore_ascii_case(key))
    }
}

impl legacy::Registry for FakeRegistry {
    fn exists(
        &self,
        hive: crate::platform::registry::Hive,
        _: crate::platform::registry::View,
        key: &str,
    ) -> bool {
        self.has(hive, key)
    }
    fn read_string(
        &self,
        _: crate::platform::registry::Hive,
        _: crate::platform::registry::View,
        _: &str,
        _: &str,
    ) -> Option<String> {
        None
    }
    fn delete_tree(
        &self,
        hive: crate::platform::registry::Hive,
        _: crate::platform::registry::View,
        key: &str,
    ) -> io::Result<()> {
        self.keys
            .lock()
            .unwrap()
            .retain(|(h, k)| !(*h == hive && k.eq_ignore_ascii_case(key)));
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct FakeEntry {
    pub(super) values: Mutex<Option<Vec<(String, Value)>>>,
}

impl FakeEntry {
    pub(super) fn holding(values: Vec<(String, Value)>) -> Self {
        Self {
            values: Mutex::new(Some(values)),
        }
    }

    pub(super) fn values(&self) -> Option<Vec<(String, Value)>> {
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
    pub(super) fn answering(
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
                fs::write(dir.path().join("genonline_launcher.exe"), b"new launcher").unwrap();
                dir
            },
            entry: Some(FakeEntry::default()),
            running: None,
            folders: shortcut::Folders::default(),
            registry: FakeRegistry::default(),
            ini_fails: None,
            newer_installed: None,
            launcher_install: LauncherInstall::DataRootCopy,
        }
    }

    /// A launcher that runs in place, on a machine whose Apps & features entry stays as it is.
    pub(super) fn in_place(mut self) -> Self {
        self.launcher_install = LauncherInstall::InPlace;
        self
    }

    pub(super) fn running_from(mut self, exe: &Path) -> Self {
        self.running = Some(exe.to_path_buf());
        self
    }

    pub(super) fn with_entry(mut self, entry: Option<FakeEntry>) -> Self {
        self.entry = entry;
        self
    }

    pub(super) fn shortcut_targets(&self) -> Vec<PathBuf> {
        self.shortcuts.targets.lock().unwrap().clone()
    }

    pub(super) fn entry_values(&self) -> Option<Vec<(String, Value)>> {
        self.entry.as_ref().and_then(FakeEntry::values)
    }

    pub(super) fn with_shortcuts(mut self, dir: &Path, fail: Option<Place>) -> Self {
        self.shortcuts.dir = Some(dir.to_path_buf());
        self.shortcuts.fail = fail;
        self
    }

    pub(super) fn accepting() -> Self {
        Self::answering(|job, _| Ok(ok(job)))
    }

    pub(super) fn elevating(elevation: Elevation) -> Self {
        Self {
            elevation: Some(elevation),
            ..Self::accepting()
        }
    }

    pub(super) fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    pub(super) fn record(&self, call: Call) {
        self.calls.lock().unwrap().push(call);
    }

    pub(super) fn asked(&self) -> Vec<Vec<Job>> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::Elevate(jobs) => Some(jobs),
                _ => None,
            })
            .collect()
    }

    pub(super) fn shortcuts_written(&self) -> Vec<Place> {
        self.shortcuts.written.lock().unwrap().clone()
    }
}

pub(super) struct FakeSession<'a>(&'a FakeSystem);

impl AdminSession for FakeSession<'_> {
    fn stage(
        &mut self,
        job: Job,
        progress: &(dyn Fn(Progress) + Send + Sync),
        cancel: &Cancel,
    ) -> Result<(), UpdateError> {
        self.0.record(Call::Stage(job));
        progress(Progress::Downloading {
            received: 512 * 1024,
            total: 1024 * 1024,
        });
        progress(Progress::Verifying);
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
            .unwrap_or_else(|| self.exe_dir.path().join("genonline_launcher.exe"))
    }
    fn launcher_install(&self) -> LauncherInstall {
        self.launcher_install
    }
    fn uninstall_entry(&self) -> Option<&dyn EntryStore> {
        self.entry.as_ref().map(|entry| entry as &dyn EntryStore)
    }
    fn legacy_folders(&self) -> &shortcut::Folders {
        &self.folders
    }
    fn legacy_registry(&self) -> &dyn legacy::Registry {
        &self.registry
    }
    /// The fixture's game folders are temporary, so the real removal runs.
    fn remove_old_game_launcher(&self, folder: &Path) {
        legacy::remove_game_folder_launchers(&[folder.to_path_buf()]);
    }
    fn newer_installed_launcher(&self, _paths: &AppPaths) -> Option<Version> {
        self.newer_installed
    }
    fn fix_ini(&self, game: Game, folder: &Path) -> Result<usize, String> {
        self.record(Call::FixIni(game, folder.to_path_buf()));
        match &self.ini_fails {
            Some(message) => Err(message.clone()),
            None => Ok(2),
        }
    }
}

pub(super) fn ok(job: Job) -> JobResult {
    JobResult {
        job,
        ok: true,
        restart_required: false,
        message: None,
        folders: Vec::new(),
    }
}

pub(super) fn failed(job: Job) -> JobResult {
    JobResult {
        job,
        ok: false,
        restart_required: false,
        message: Some("exit code 1603".to_owned()),
        folders: Vec::new(),
    }
}

pub(super) struct Fixture {
    pub(super) _dir: tempfile::TempDir,
    pub(super) paths: AppPaths,
    pub(super) zero_hour: PathBuf,
    pub(super) generals: PathBuf,
}

pub(super) fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let zero_hour = dir.path().join("Zero Hour");
    let generals = dir.path().join("Generals");
    fs::create_dir_all(&zero_hour).unwrap();
    fs::create_dir_all(&generals).unwrap();
    fs::write(zero_hour.join("Generals.exe"), "inert test fixture").unwrap();
    fs::write(zero_hour.join("W3DZH.big"), "inert test fixture").unwrap();
    fs::write(generals.join("generals.exe"), "inert test fixture").unwrap();
    for name in crate::game::detect::GENERALS_DATA_FILES {
        fs::write(generals.join(name), "inert test fixture").unwrap();
    }
    let paths = AppPaths::with_data_dir(&dir.path().join("data"));
    Fixture {
        _dir: dir,
        paths,
        zero_hour,
        generals,
    }
}

pub(super) fn found(path: &Path, game: Game) -> GameSetup {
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
pub(super) fn ready(fx: &Fixture, anticheat: AntiCheat, runtime_installed: bool) -> Session {
    Session {
        stage: Stage::Ready,
        language: Language::German,
        game_directory: fx.zero_hour.to_string_lossy().into_owned(),
        generals: found(&fx.generals, Game::Generals),
        zero_hour: found(&fx.zero_hour, Game::ZeroHour),
        anticheat: Some(anticheat),
        ready: ReadyChoices::default(),
        runtime_installed: Some(runtime_installed),
        ..Session::default()
    }
}

pub(super) fn updater() -> UpdaterSettings {
    UpdaterSettings::load_validated().unwrap()
}

pub(super) fn install(
    fx: &Fixture,
    session: &Session,
    system: &FakeSystem,
) -> (Outcome, Vec<Event>) {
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
pub(super) fn written(fx: &Fixture) -> Vec<String> {
    let mut names = Vec::new();
    for path in [fx.paths.ui_state(), fx.paths.launcher_json()] {
        if path.exists() {
            names.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
    if fx.paths.install_store().get().is_some() {
        names.push("install store".into());
    }
    names
}
