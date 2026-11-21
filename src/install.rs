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
//!    "Fix common problems" (S17) is one of these lines when a chosen game folder needs write
//!    access: one job per game (`grant_generals_folder_access`, `grant_zero_hour_folder_access`),
//!    only for a game whose chosen folder setup's preview expects the helper to open; the job
//!    names the game, never a path.
//! 2. The INI fix (S14), for each game folder whose retail INI check found extra or loose files to
//!    move aside (Generals first): unelevated, after the administrator part made the folder
//!    writable and before the launcher line. It runs the retail check again and moves only what
//!    that fresh check names (`inicheck::retail::fix`). A failed INI fix never fails the install:
//!    its line shows Failed and Finished says so; the launcher's health check can offer it again.
//! 3. The launcher line: the shortcuts chosen on Ready, the anti-cheat choice (`plugins.anticheat`
//!    of settings.json) and, last, the setup itself (`app_state::finish_setup`: launcher.json's
//!    `send_crash_reports`, launcher-ui.json, the Zero Hour folder). The setup counts as finished
//!    only once that save succeeded.
//! 4. The game lines continue in the launcher: its home downloads and installs Generals Online
//!    for the game ("Update and play"), so setup does not duplicate it.
//!
//! An upgrade from an old launcher (S3, S10) only has the launcher line, after the
//! `retire_old_launcher_machine` job when the Inno install's all-users pieces must go (the only
//! prompt). Instead of the shortcut switches it takes over the old launcher's shortcuts
//! ([`Takeover`]); the game folder and the anti-cheat choice stay as the old launcher left them.
//! After the launcher line, fresh install or upgrade, the old Velopack launcher is retired
//! (LAUNCHER_LIFECYCLE §2.3).
//!
//! Cancel stops before the next item. Every side effect goes through [`InstallSystem`], so tests
//! never elevate, run an installer or write the real desktop, Start menu or registry.

use crate::{
    app_state::{self, AntiCheat, Game, ReadyItem, ReadyStep, Session, SetupChoice, Validation},
    config::UpdaterSettings,
    eac::EacLocations,
    fsutil, jobpipe, legacy, log,
    paths::AppPaths,
    selfupdate::Version,
    settings::{
        client,
        json::{GameSettingsFile, LauncherSettingsFile},
    },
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
    /// Nothing setup can do: the INI fix of a folder setup cannot make writable.
    Skipped,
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
    /// The anti-cheat after setup: the one chosen on a fresh install (saved to settings.json),
    /// the one the old launcher recorded on an upgrade (kept as it is; `None` when none was).
    pub anticheat: Option<AntiCheat>,
    /// EOS P2P chosen on the anti-cheat step (always on with Easy Anti-Cheat), saved to
    /// client.json; `None` on an upgrade, which skips that step and leaves the transport alone.
    pub eos_p2p: Option<bool>,
    /// An upgrade from an old launcher (S3, S10): only the launcher is replaced, the old
    /// launcher's shortcuts are pointed at it, nothing happens with the games.
    pub upgrade: bool,
    /// The game folders whose INI files the retail INI fix moves aside (S14), Generals first;
    /// empty when there is nothing to fix, on an upgrade, and for a folder setup cannot make
    /// writable.
    pub ini_fix: Vec<(Game, PathBuf)>,
    /// The games whose folders the helper opens for `Users` (S17), Generals first; empty on an
    /// upgrade.
    pub access: Vec<Game>,
}

impl Plan {
    /// The plan of the Ready step. Fails like `Session::choice` (folders checked again).
    pub fn from_session(session: &Session) -> Result<Self, Validation> {
        let choice = session.choice()?;
        let steps = session.ready_steps();
        let access: Vec<Game> = if session.upgrade {
            Vec::new()
        } else {
            app_state::SETUP_GAMES
                .into_iter()
                .filter(|game| session.fixes.write_access.contains(game))
                .collect()
        };
        let jobs = steps
            .iter()
            .filter(|step| step.admin && !step.done)
            .flat_map(|step| jobs_of(step.item, &access))
            .collect();
        let shortcuts = session.offers_shortcuts();
        Ok(Self {
            steps,
            jobs,
            desktop_shortcut: shortcuts && session.ready.desktop_shortcut,
            start_menu_shortcut: shortcuts && session.ready.start_menu_shortcut,
            choice: choice.clone(),
            anticheat: if session.upgrade {
                session.anticheat
            } else {
                Some(session.anticheat())
            },
            eos_p2p: (!session.upgrade).then(|| session.eos_p2p()),
            upgrade: session.upgrade,
            ini_fix: if session.upgrade {
                Vec::new()
            } else {
                session
                    .fixes
                    .ini
                    .iter()
                    .filter(|fix| !fix.blocked)
                    .filter_map(|fix| {
                        let folder = match fix.game {
                            Game::ZeroHour => choice.game_directory.clone(),
                            Game::Generals => choice.generals_directory.clone(),
                        };
                        folder.map(|folder| (fix.game, folder))
                    })
                    .collect()
            },
            access,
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

/// The administrator jobs of a Ready line; "Fix common problems" has one folder access job per
/// game in `access`.
fn jobs_of(item: ReadyItem, access: &[Game]) -> Vec<Job> {
    match item {
        ReadyItem::Runtime => vec![Job::InstallRuntime],
        ReadyItem::EasyAntiCheat => vec![Job::InstallEac],
        ReadyItem::OldLauncher => vec![Job::RetireOldLauncherMachine],
        ReadyItem::CommonFixes => access
            .iter()
            .map(|&game| Job::folder_access(game))
            .collect(),
        ReadyItem::Launcher | ReadyItem::Game(_) => Vec::new(),
    }
}

/// The old launcher's shortcuts an upgrade points at the new exe (S10, LAUNCHER_LIFECYCLE §2.3),
/// found before anything ran (the administrator job removes the all-users ones).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Takeover {
    /// Shortcuts in the player's own desktop, Start menu and pinned taskbar that start the old
    /// launcher: each is rewritten in place (same name and folder, new target and icon), so a
    /// pinned taskbar icon stays pinned and opens the new launcher.
    pub rewrite: Vec<PathBuf>,
    /// Where the Inno install's all-users shortcut is (desktop, Start menu), which the
    /// `retire_old_launcher_machine` job removes: a per-user shortcut replaces each.
    pub replace: Vec<Place>,
}

/// Looks for the shortcuts an upgrade takes over (read-only). `machine`: the
/// `retire_old_launcher_machine` job runs, so the all-users shortcuts are replaced.
pub fn find_takeover(
    folders: &legacy::Folders,
    shortcuts: &dyn ShortcutWriter,
    machine: bool,
) -> Takeover {
    let mut takeover = Takeover::default();
    for dir in [&folders.desktop, &folders.programs, &folders.taskbar]
        .into_iter()
        .flatten()
    {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    log::warning(
                        AREA,
                        &format!(
                            "Could not look for old shortcuts in {}: {error}",
                            dir.display()
                        ),
                    );
                }
                continue;
            }
        };
        for entry in entries.flatten() {
            let link = entry.path();
            let is_link = link
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
                && entry.file_type().is_ok_and(|kind| kind.is_file());
            if !is_link {
                continue;
            }
            match shortcuts.target(&link) {
                Ok(Some(target)) if legacy::is_old_launcher_target(&target) => {
                    takeover.rewrite.push(link);
                }
                Ok(_) => {}
                // An unreadable link is left as it is.
                Err(error) => log::warning(
                    AREA,
                    &format!("Could not read the shortcut {}: {error}", link.display()),
                ),
            }
        }
    }
    takeover.rewrite.sort();
    if machine {
        for (dir, place) in [
            (&folders.common_desktop, Place::Desktop),
            (&folders.common_programs, Place::StartMenu),
        ] {
            if dir
                .as_ref()
                .is_some_and(|dir| dir.join(legacy::INNO_SHORTCUT).is_file())
            {
                takeover.replace.push(place);
            }
        }
    }
    takeover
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
    /// Where the old launchers' pieces are looked for (`legacy::Folders::sandbox` under
    /// `--data-dir`).
    fn legacy_folders(&self) -> &legacy::Folders;
    /// The registry of the old launchers' uninstall entries (`legacy::NoRegistry` under
    /// `--data-dir`).
    fn legacy_registry(&self) -> &dyn legacy::Registry;
    /// The retail INI fix of `game`'s folder, unelevated: runs the retail check again and moves
    /// aside what that check names (with undo). Returns how many files were moved.
    fn fix_ini(&self, game: Game, folder: &Path) -> Result<usize, String>;
    /// Deletes the Inno install's `GeneralsOnlineZH.exe` from the Zero Hour folder, unelevated
    /// (`legacy::remove_game_folder_launchers`); nothing under `--data-dir`.
    fn remove_old_game_launcher(&self, folder: &Path);
    /// The installed launcher's version when it is newer than this one ([`newer_installed`]):
    /// setup then keeps it (one-launcher S3).
    fn newer_installed_launcher(&self, paths: &AppPaths) -> Option<Version> {
        newer_installed(paths)
    }
}

/// The version of the installed launcher (`AppPaths::installed_exe`, its PE version) when it is
/// newer than the running one; `None` when there is none, it is the same or older, or its version
/// cannot be read. Setup never replaces a newer launcher with this older copy (one-launcher S3).
pub fn newer_installed(paths: &AppPaths) -> Option<Version> {
    let bytes = fs::read(paths.installed_exe()).ok()?;
    let installed = crate::selfupdate::exe_version(&bytes).ok()?;
    (installed > crate::selfupdate::running_version()).then_some(installed)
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
    /// `None` after an upgrade from a launcher that recorded no anti-cheat choice.
    pub anticheat: Option<AntiCheat>,
    /// An installer asked for a Windows restart.
    pub restart_required: bool,
    /// The Zero Hour folder setup saved; `None` when Zero Hour was not set up.
    pub zero_hour: Option<PathBuf>,
    /// The INI fix failed (the install still finished; the launcher can offer it again).
    pub ini_fix_failed: bool,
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
    // The old launcher's shortcuts, found before the administrator job removes the all-users
    // ones (an upgrade only).
    let takeover = if plan.upgrade {
        find_takeover(
            system.legacy_folders(),
            system.shortcuts(),
            plan.jobs.contains(&Job::RetireOldLauncherMachine),
        )
    } else {
        Takeover::default()
    };
    let total = plan.steps.len().max(1) as f32;
    let mut completed = plan.steps.iter().filter(|step| step.done).count();
    let mut restart_required = false;
    // "Fix common problems": its line stays Working after its administrator job while the INI
    // fix is still to run.
    let fixes_line = plan
        .steps
        .iter()
        .position(|step| step.item == ReadyItem::CommonFixes);
    let ini_pending = |index: usize| !plan.ini_fix.is_empty() && fixes_line == Some(index);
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
            .flat_map(|(index, step)| {
                jobs_of(step.item, &plan.access)
                    .into_iter()
                    .map(move |job| (index, job))
            })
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
                    folders: Vec::new(),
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
            // A line with several jobs (two folder access jobs) is done after its last one; a
            // failed job fails it at once.
            let last_of_line = admin
                .get(position + 1)
                .is_none_or(|&(next, _)| next != index);
            let line_failed = failure.as_ref().is_some_and(|(line, _)| *line == index);
            if !result.ok {
                events(Event::Line(index, LineState::Failed));
            } else if last_of_line && !line_failed && !ini_pending(index) {
                events(Event::Line(index, LineState::Done));
            }
            if result.ok {
                if last_of_line && !line_failed {
                    completed += 1;
                }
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

    // 2. The INI fix: unelevated, now that the folder is writable. A failure is shown on its
    // line and on Finished, but never fails the install.
    let mut ini_fix_failed = false;
    if let Some(line) = fixes_line {
        if cancel.is_cancelled() {
            return Outcome::Cancelled { line };
        }
        if !plan.ini_fix.is_empty() {
            events(Event::Current(line));
            events(Event::Line(line, LineState::Working));
            for (game, folder) in &plan.ini_fix {
                match system.fix_ini(*game, folder) {
                    Ok(moved) => log::info(
                        AREA,
                        &format!("INI fix of {game:?}: moved {moved} file(s) aside"),
                    ),
                    Err(message) => {
                        log::warning(AREA, &format!("The INI fix of {game:?} failed: {message}"));
                        ini_fix_failed = true;
                    }
                }
            }
            let state = if ini_fix_failed {
                LineState::Failed
            } else {
                LineState::Done
            };
            events(Event::Line(line, state));
            if !plan.steps[line].admin {
                completed += 1;
            }
        } else if !plan.steps[line].admin {
            // A folder setup cannot make writable: its INI fix is skipped.
            events(Event::Line(line, LineState::Skipped));
            completed += 1;
        }
        events(Event::Fraction(completed as f32 / total));
    }

    // 3. The launcher: shortcuts, the anti-cheat choice, then the setup itself (last, so the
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
    let saved = save_launcher(plan, &takeover, paths, updater, system);
    if let Err(error) = saved {
        log::error(AREA, "Could not finish the setup", &error);
        events(Event::Line(launcher, LineState::Failed));
        return Outcome::Failed {
            line: launcher,
            message: error.to_string(),
        };
    }
    events(Event::Line(launcher, LineState::Done));
    // The old Velopack launcher goes now that the new one is in place (LAUNCHER_LIFECYCLE
    // §2.3); on a first run it was left alone at start-up. Not undone with the line: it only
    // runs after the line succeeded, and a step that fails is retried at the next start.
    legacy::retire_user_installs_in(system.legacy_folders(), system.legacy_registry());
    // So does the Inno install's own launcher in the Zero Hour folder, when the player may write
    // there (Steam libraries); under Program Files the administrator job removed it, else the
    // game update does. Its shortcuts were already pointed at the new launcher.
    if let Some(folder) = &plan.choice.game_directory {
        system.remove_old_game_launcher(folder);
    }

    // 4. The games continue in the launcher (its home installs Generals Online for them).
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
        start_menu_shortcut: plan.start_menu_shortcut
            || takeover.replace.contains(&Place::StartMenu)
            || takeover.rewrite.iter().any(|link| {
                system
                    .legacy_folders()
                    .programs
                    .as_deref()
                    .is_some_and(|programs| link.parent() == Some(programs))
            }),
        games: plan.choice.games(),
        anticheat: plan.anticheat,
        restart_required,
        zero_hour: plan.choice.game_directory.clone(),
        ini_fix_failed,
    })
}

/// The launcher line: the installed copy of the launcher and its Apps & features entry (S15),
/// the old launcher's `launcher.json` moved over, the chosen shortcuts (to the installed copy),
/// an upgrade's taken-over shortcuts (S10), the anti-cheat choice (not on an upgrade) and the
/// setup.
///
/// Everything that can be checked is checked before anything is written (`preflight`). Every file
/// the line writes is remembered first and put back byte for byte when a later write fails, so a
/// failed line leaves no installed exe, entry, shortcut, settings.json or launcher state behind
/// (an exe and an entry from before are put back). The install store (the Zero Hour folder) is the
/// very last write of `finish_setup`.
fn save_launcher(
    plan: &Plan,
    takeover: &Takeover,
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
        paths.client_json(),
        // A damaged client.json is moved here (S7); a rollback moves it back.
        client::backup_path(&paths.client_json()),
        paths.launcher_json(),
        paths.old_launcher_json(),
        paths.ui_state(),
    ];
    files.extend(
        places
            .iter()
            .chain(&takeover.replace)
            .filter_map(|&place| system.shortcuts().path(place)),
    );
    files.extend(takeover.rewrite.iter().cloned());
    let snapshot = Snapshot::take(&files)?;
    let entry = system.uninstall_entry();
    let previous_entry = entry.map(|entry| entry.read()).transpose()?.flatten();
    let mut exe = None;
    let mut entry_written = false;
    // Setup never downgrades (S3): a newer installed launcher stays, and the entry keeps its
    // version (or gets that launcher's version when there is no entry yet).
    let kept = system.newer_installed_launcher(paths);
    let written = (|| {
        let installed = exe.insert(match kept {
            Some(version) => {
                log::info(
                    AREA,
                    &format!(
                        "The installed launcher {} is newer than this one: it is kept",
                        version.short()
                    ),
                );
                InstalledExe::kept(paths)
            }
            None => install_exe(&system.running_exe(), paths)?,
        });
        match entry {
            Some(entry) => {
                let bytes = fs::metadata(&installed.installed)?.len();
                let mut values = uninstall_entry::entry_values(paths, bytes);
                if let Some(version) = kept {
                    let previous = previous_entry.as_ref().and_then(|values| {
                        values
                            .iter()
                            .find(|(name, _)| name == "DisplayVersion")
                            .map(|(_, value)| value.clone())
                    });
                    let value = previous.unwrap_or(crate::registry::Value::String(version.short()));
                    for (name, slot) in &mut values {
                        if name == "DisplayVersion" {
                            *slot = value.clone();
                        }
                    }
                }
                entry_written = true;
                entry.write(&values)?;
                log::info(AREA, "Wrote the Apps & features entry");
            }
            None => log::info(
                AREA,
                "Sandbox (--data-dir): the Apps & features entry is not written",
            ),
        }
        // The old launcher's launcher.json (Documents) moves now, not at start-up (§2.3).
        if app_state::move_launcher_json(paths)? {
            log::info(AREA, "Moved launcher.json to LocalAppData");
        }
        // The anti-cheat for the legacy client (settings.json) and the renamed one (client.json),
        // with EOS P2P (not on an upgrade, which leaves the transport as it is).
        if let Some(anticheat) = plan.anticheat {
            save_anticheat(paths, anticheat)?;
        }
        save_client_json(
            &paths.client_json(),
            plan.anticheat.map(AntiCheat::provider),
            plan.eos_p2p,
        );
        for &place in &places {
            let link = system.shortcuts().write(place, &installed.installed)?;
            log::info(AREA, &format!("Created the shortcut {}", link.display()));
        }
        // An upgrade keeps the old launcher's shortcuts, pointed at the new exe (S10).
        for link in &takeover.rewrite {
            system.shortcuts().write_at(link, &installed.installed)?;
            log::info(
                AREA,
                &format!(
                    "Pointed the old shortcut {} at the launcher",
                    link.display()
                ),
            );
        }
        for &place in &takeover.replace {
            let link = system.shortcuts().write(place, &installed.installed)?;
            log::info(
                AREA,
                &format!(
                    "Replaced the old all-users shortcut with {}",
                    link.display()
                ),
            );
        }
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
pub(crate) struct InstalledExe {
    installed: PathBuf,
    replaced: PathBuf,
    /// The running exe was copied (it is not the installed one).
    copied: bool,
    /// An installed copy from before was renamed to `.old`.
    moved_old: bool,
}

impl InstalledExe {
    /// The installed exe stays as it is (a newer launcher setup does not replace, S3).
    fn kept(paths: &AppPaths) -> Self {
        Self {
            installed: paths.installed_exe(),
            replaced: paths.replaced_exe(),
            copied: false,
            moved_old: false,
        }
    }

    /// After the whole line succeeded: the replaced copy is no longer needed (when it is still
    /// running it stays until the next start, LAUNCHER_LIFECYCLE §6).
    pub(crate) fn finish(&self) {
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
    pub(crate) fn undo(&self) {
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
    matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// Copies the running launcher to `<data root>\genonline_launcher.exe` through a temporary file
/// and a rename (S15, LAUNCHER_LIFECYCLE §2.1 step 3). An installed copy from before is renamed to
/// `genonline_launcher.exe.old` first, the way self-update replaces it (§6; Windows allows renaming
/// a running exe). Nothing is copied when the running exe already is the installed one.
pub(crate) fn install_exe(running: &Path, paths: &AppPaths) -> io::Result<InstalledExe> {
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

/// The anti-cheat and EOS P2P for the renamed client (client.json), when the plan has them. A
/// client.json problem never fails the install (S7): a damaged file is kept as client.json.bak
/// and replaced, a newer game's file is left alone, and a failed write is only logged.
fn save_client_json(path: &Path, provider: Option<&str>, eos_p2p: Option<bool>) {
    if provider.is_none() && eos_p2p.is_none() {
        return;
    }
    match client::prepare_for_edit(path) {
        Ok(client::ClientJsonState::Ready) => {}
        Ok(client::ClientJsonState::BackedUp(backup)) => log::info(
            AREA,
            &format!(
                "client.json could not be read; kept it as {} and wrote a new one",
                backup.display()
            ),
        ),
        Ok(client::ClientJsonState::Newer) => {
            log::info(
                AREA,
                "client.json belongs to a newer game version; left it unchanged",
            );
            return;
        }
        Err(error) => {
            log::error(
                AREA,
                "Could not check client.json; left it unchanged",
                &error,
            );
            return;
        }
    }
    if let Some(provider) = provider
        && let Err(error) = client::save_client_anticheat(path, provider)
    {
        log::error(AREA, "Could not save the anti-cheat to client.json", &error);
    }
    if let Some(on) = eos_p2p
        && let Err(error) = client::save_eos_p2p(path, on)
    {
        log::error(AREA, "Could not save EOS P2P to client.json", &error);
    }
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
    /// `legacy::Folders::system()`, or `legacy::Folders::sandbox` in a sandbox.
    pub legacy_folders: legacy::Folders,
    /// `legacy::SystemRegistry`, or `legacy::NoRegistry` in a sandbox.
    pub legacy_registry: Box<dyn legacy::Registry + Send + Sync>,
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

    fn legacy_folders(&self) -> &legacy::Folders {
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
            Job::GrantGeneralsFolderAccess
            | Job::GrantZeroHourFolderAccess
            | Job::InstallEac
            | Job::RetireOldLauncherMachine => {}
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
        /// Every link rewritten in place.
        rewritten: Mutex<Vec<PathBuf>>,
        /// This link fails to be rewritten.
        fail_at: Option<PathBuf>,
    }

    impl ShortcutWriter for FakeShortcuts {
        fn write(&self, place: Place, target: &Path) -> io::Result<PathBuf> {
            assert!(target.ends_with("genonline_launcher.exe"));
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
            assert!(target.ends_with("genonline_launcher.exe"));
            assert!(link.exists(), "only an existing link is rewritten");
            if self.fail_at.as_deref() == Some(link) {
                return Err(io::Error::other("the shortcut is read-only"));
            }
            fs::write(link, target.to_string_lossy().as_bytes())?;
            self.rewritten.lock().unwrap().push(link.to_path_buf());
            Ok(())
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
        /// The INI fix of this folder (unelevated).
        FixIni(Game, PathBuf),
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
        /// The old launchers' folders (none by default).
        folders: legacy::Folders,
        registry: FakeRegistry,
        /// The INI fix fails with this message.
        ini_fails: Option<String>,
        /// The installed launcher is newer than the running one (S3).
        newer_installed: Option<Version>,
    }

    /// The old launchers' uninstall entries in memory.
    #[derive(Default)]
    struct FakeRegistry {
        keys: Mutex<Vec<(crate::registry::Hive, String)>>,
    }

    impl FakeRegistry {
        fn has(&self, hive: crate::registry::Hive, key: &str) -> bool {
            self.keys
                .lock()
                .unwrap()
                .iter()
                .any(|(h, k)| *h == hive && k.eq_ignore_ascii_case(key))
        }
    }

    impl legacy::Registry for FakeRegistry {
        fn exists(&self, hive: crate::registry::Hive, _: crate::registry::View, key: &str) -> bool {
            self.has(hive, key)
        }
        fn read_string(
            &self,
            _: crate::registry::Hive,
            _: crate::registry::View,
            _: &str,
            _: &str,
        ) -> Option<String> {
            None
        }
        fn delete_tree(
            &self,
            hive: crate::registry::Hive,
            _: crate::registry::View,
            key: &str,
        ) -> io::Result<()> {
            self.keys
                .lock()
                .unwrap()
                .retain(|(h, k)| !(*h == hive && k.eq_ignore_ascii_case(key)));
            Ok(())
        }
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
                    fs::write(dir.path().join("genonline_launcher.exe"), b"new launcher").unwrap();
                    dir
                },
                entry: Some(FakeEntry::default()),
                running: None,
                folders: legacy::Folders::default(),
                registry: FakeRegistry::default(),
                ini_fails: None,
                newer_installed: None,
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
                .unwrap_or_else(|| self.exe_dir.path().join("genonline_launcher.exe"))
        }
        fn uninstall_entry(&self) -> Option<&dyn EntryStore> {
            self.entry.as_ref().map(|entry| entry as &dyn EntryStore)
        }
        fn legacy_folders(&self) -> &legacy::Folders {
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

    fn ok(job: Job) -> JobResult {
        JobResult {
            job,
            ok: true,
            restart_required: false,
            message: None,
            folders: Vec::new(),
        }
    }

    fn failed(job: Job) -> JobResult {
        JobResult {
            job,
            ok: false,
            restart_required: false,
            message: Some("exit code 1603".to_owned()),
            folders: Vec::new(),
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
                anticheat: Some(AntiCheat::Easy),
                restart_required: false,
                zero_hour: Some(fx.zero_hour.clone()),
                ini_fix_failed: false,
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
        if app_state::GENERALS_ENABLED {
            assert_eq!(reopened.stage, Stage::Launcher);
            assert_eq!(reopened.game, Game::Generals);
        } else {
            // Without Generals the Generals-only install is not restored: setup again.
            assert_ne!(reopened.stage, Stage::Launcher);
            assert_eq!(reopened.game, Game::ZeroHour);
        }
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
            [
                "genonline_launcher.exe",
                "settings.client.json",
                "settings.launcher.json"
            ]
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

    /// one-launcher S3: setup never downgrades. A newer installed launcher is kept (nothing is
    /// copied, no `.old`), the shortcuts name it and the entry carries its version.
    #[test]
    fn a_newer_installed_launcher_is_kept() {
        let fx = fixture();
        fs::create_dir_all(fx.paths.local_root()).unwrap();
        fs::write(fx.paths.installed_exe(), b"newer launcher").unwrap();
        let mut system = FakeSystem::accepting();
        system.newer_installed = Some(Version([9, 0, 1, 0]));
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        assert_eq!(
            fs::read(fx.paths.installed_exe()).unwrap(),
            b"newer launcher"
        );
        assert!(!fx.paths.replaced_exe().exists());
        assert_eq!(
            system.shortcut_targets(),
            [fx.paths.installed_exe(), fx.paths.installed_exe()]
        );
        let values = system.entry_values().unwrap();
        assert!(
            values.contains(&(
                "DisplayVersion".to_owned(),
                Value::String("9.0.1".to_owned())
            )),
            "{values:?}"
        );
        assert!(values.contains(&(
            "DisplayIcon".to_owned(),
            Value::String(fx.paths.installed_exe().to_string_lossy().into_owned())
        )));
    }

    /// S3: an existing entry keeps its version when the newer installed launcher is kept.
    #[test]
    fn a_kept_launcher_leaves_the_entry_version_unchanged() {
        let fx = fixture();
        fs::create_dir_all(fx.paths.local_root()).unwrap();
        fs::write(fx.paths.installed_exe(), b"newer launcher").unwrap();
        let before = vec![(
            "DisplayVersion".to_owned(),
            Value::String("9.0.1".to_owned()),
        )];
        let mut system =
            FakeSystem::accepting().with_entry(Some(FakeEntry::holding(before.clone())));
        system.newer_installed = Some(Version([9, 0, 2, 0]));
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        let values = system.entry_values().unwrap();
        assert!(values.contains(&before[0]), "{values:?}");
        assert_eq!(
            fs::read(fx.paths.installed_exe()).unwrap(),
            b"newer launcher"
        );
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
        assert_eq!(data_root_files(&fx), ["genonline_launcher.exe"]);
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
                Path::new(r"C:\Downloads\genonline_launcher.exe"),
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

    // --- The upgrade from an old launcher (T6: S3, S10) ---------------------------------------

    const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";

    /// The old launchers' folders below the fixture (never the real machine).
    fn old_machine(fx: &Fixture) -> legacy::Folders {
        let folders = legacy::Folders::sandbox(&fx.zero_hour.parent().unwrap().join("machine"));
        for dir in [
            &folders.local_app_data,
            &folders.desktop,
            &folders.programs,
            &folders.taskbar,
            &folders.common_desktop,
            &folders.common_programs,
        ] {
            fs::create_dir_all(dir.as_ref().unwrap()).unwrap();
        }
        folders
    }

    impl FakeSystem {
        fn with_old_machine(mut self, folders: legacy::Folders) -> Self {
            self.folders = folders;
            self
        }

        fn with_key(self, hive: crate::registry::Hive, key: &str) -> Self {
            self.registry
                .keys
                .lock()
                .unwrap()
                .push((hive, key.to_owned()));
            self
        }

        fn rewritten(&self) -> Vec<PathBuf> {
            self.shortcuts.rewritten.lock().unwrap().clone()
        }
    }

    /// The upgrade's Ready step: the old launcher's Zero Hour folder and its anti-cheat choice.
    fn upgrade(fx: &Fixture, machine: bool, anticheat: Option<AntiCheat>) -> Session {
        Session {
            stage: Stage::Ready,
            language: Language::German,
            game_directory: fx.zero_hour.to_string_lossy().into_owned(),
            zero_hour: found(&fx.zero_hour, Game::ZeroHour),
            anticheat,
            upgrade: true,
            retire_machine: machine,
            ..Session::default()
        }
    }

    /// A fake shell link (it holds its target as text).
    fn old_link(path: &Path, target: &Path) {
        fs::write(path, target.to_string_lossy().as_bytes()).unwrap();
    }

    fn files_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// LAUNCHER_LIFECYCLE 2.3: Install removes the Inno install's `GeneralsOnlineZH.exe` from the
    /// writable Zero Hour folder once the new launcher is in place; the game files stay.
    #[test]
    fn an_upgrade_removes_the_old_launcher_from_the_zero_hour_folder() {
        let fx = fixture();
        let old = fx.zero_hour.join(legacy::GAME_FOLDER_LAUNCHER);
        fs::write(&old, b"old launcher").unwrap();
        let game_files = files_in(&fx.zero_hour);

        let (outcome, _) = install(&fx, &upgrade(&fx, false, None), &FakeSystem::accepting());

        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        assert!(!old.exists());
        let mut left = game_files;
        left.retain(|name| name != legacy::GAME_FOLDER_LAUNCHER);
        assert_eq!(files_in(&fx.zero_hour), left);
    }

    /// S3: an upgrade only replaces the launcher: no game, runtime or Easy Anti-Cheat line or job,
    /// and Windows asks only when the Inno install's all-users pieces must go.
    #[test]
    fn an_upgrade_installs_only_the_launcher_and_asks_only_for_the_inno_pieces() {
        let fx = fixture();
        let session = upgrade(&fx, false, Some(AntiCheat::Easy));
        let plan = Plan::from_session(&session).unwrap();
        assert!(plan.upgrade);
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.steps[0].item, ReadyItem::Launcher);
        assert!(plan.jobs.is_empty());
        assert!(!plan.needs_admin());
        let system = FakeSystem::accepting();
        let (outcome, events) = install(&fx, &session, &system);
        let Outcome::Finished(finished) = outcome else {
            panic!("{outcome:?}")
        };
        assert!(system.calls().is_empty());
        assert!(!events.contains(&Event::Line(0, LineState::Later)));
        assert_eq!(finished.games, [Game::ZeroHour]);

        // The Inno install: one prompt, for its all-users pieces only.
        let session = upgrade(&fx, true, Some(AntiCheat::Easy));
        let plan = Plan::from_session(&session).unwrap();
        let items: Vec<ReadyItem> = plan.steps.iter().map(|step| step.item).collect();
        assert_eq!(items, [ReadyItem::OldLauncher, ReadyItem::Launcher]);
        assert_eq!(plan.jobs, [Job::RetireOldLauncherMachine]);
        let system = FakeSystem::accepting();
        let (outcome, _) = install(&fx, &session, &system);
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        assert_eq!(
            system.calls(),
            [
                Call::Elevate(vec![Job::RetireOldLauncherMachine]),
                Call::Stage(Job::RetireOldLauncherMachine),
                Call::Run(Job::RetireOldLauncherMachine),
                Call::Finish,
                Call::End,
            ]
        );
    }

    /// S10: the old launcher's shortcuts in the player's own desktop, Start menu and pinned
    /// taskbar are rewritten in place (same path, the new target), so a pinned icon stays pinned;
    /// an unrelated shortcut stays as it is; nothing is created where the old launcher left no
    /// shortcut.
    #[test]
    fn an_upgrade_rewrites_the_old_launchers_own_shortcuts_in_place() {
        let fx = fixture();
        let folders = old_machine(&fx);
        let desktop = folders.desktop.clone().unwrap();
        let programs = folders.programs.clone().unwrap();
        let taskbar = folders.taskbar.clone().unwrap();
        let velopack = folders
            .local_app_data
            .as_ref()
            .unwrap()
            .join(legacy::VELOPACK_ID)
            .join("GeneralsOnline.exe");
        old_link(&desktop.join("GeneralsOnline.lnk"), &velopack);
        old_link(
            &programs.join("Zero Hour Online.lnk"),
            &fx.zero_hour.join("GeneralsOnlineZH.exe"),
        );
        // The pin the Inno install's launcher left on the taskbar (seen on a real upgrade).
        old_link(
            &taskbar.join("GeneralsOnline.lnk"),
            &fx.zero_hour.join("GeneralsOnlineZH.exe"),
        );
        let steam = desktop.join("Steam.lnk");
        old_link(&steam, Path::new(r"C:\Program Files (x86)\Steam\steam.exe"));
        let unrelated = fs::read(&steam).unwrap();
        let edge = taskbar.join("Microsoft Edge.lnk");
        old_link(
            &edge,
            Path::new(r"C:\Program Files (x86)\Microsoft\Edge\msedge.exe"),
        );
        let links = tempfile::tempdir().unwrap();
        let system = FakeSystem::accepting()
            .with_shortcuts(links.path(), None)
            .with_old_machine(folders);

        let (outcome, _) = install(&fx, &upgrade(&fx, false, None), &system);

        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        let installed = fx.paths.installed_exe();
        let mut rewritten = system.rewritten();
        rewritten.sort();
        assert_eq!(
            rewritten,
            [
                desktop.join("GeneralsOnline.lnk"),
                programs.join("Zero Hour Online.lnk"),
                taskbar.join("GeneralsOnline.lnk"),
            ]
        );
        for link in &rewritten {
            assert_eq!(
                fs::read_to_string(link).unwrap(),
                installed.to_string_lossy(),
                "{}",
                link.display()
            );
        }
        // Same names, nothing added; the unrelated shortcut is untouched.
        assert_eq!(files_in(&desktop), ["GeneralsOnline.lnk", "Steam.lnk"]);
        assert_eq!(files_in(&programs), ["Zero Hour Online.lnk"]);
        assert_eq!(
            files_in(&taskbar),
            ["GeneralsOnline.lnk", "Microsoft Edge.lnk"]
        );
        assert_eq!(fs::read(&steam).unwrap(), unrelated);
        assert_eq!(
            fs::read_to_string(&edge).unwrap(),
            r"C:\Program Files (x86)\Microsoft\Edge\msedge.exe"
        );
        // No shortcut is created where none existed.
        assert!(system.shortcuts_written().is_empty());
        assert!(files_in(links.path()).is_empty());
    }

    #[test]
    fn an_upgrade_without_old_shortcuts_creates_none() {
        let fx = fixture();
        let folders = old_machine(&fx);
        let (desktop, programs) = (
            folders.desktop.clone().unwrap(),
            folders.programs.clone().unwrap(),
        );
        let links = tempfile::tempdir().unwrap();
        let system = FakeSystem::accepting()
            .with_shortcuts(links.path(), None)
            .with_old_machine(folders);
        let (outcome, _) = install(&fx, &upgrade(&fx, false, None), &system);
        let Outcome::Finished(finished) = outcome else {
            panic!("{outcome:?}")
        };
        assert!(system.shortcuts_written().is_empty());
        assert!(system.rewritten().is_empty());
        assert!(files_in(&desktop).is_empty());
        assert!(files_in(&programs).is_empty());
        assert!(files_in(links.path()).is_empty());
        assert!(!finished.start_menu_shortcut);
    }

    /// S10: the Inno install's all-users shortcuts become per-user shortcuts in the same places;
    /// the job removes the all-users ones. Without that job they are left alone.
    #[test]
    fn an_all_users_shortcut_becomes_a_per_user_one() {
        let fx = fixture();
        let folders = old_machine(&fx);
        let old = fx.zero_hour.join("GeneralsOnlineZH.exe");
        for dir in [&folders.common_desktop, &folders.common_programs] {
            old_link(&dir.as_ref().unwrap().join(legacy::INNO_SHORTCUT), &old);
        }
        let links = tempfile::tempdir().unwrap();
        let system = FakeSystem::accepting()
            .with_shortcuts(links.path(), None)
            .with_old_machine(folders.clone());
        let (outcome, _) = install(&fx, &upgrade(&fx, true, None), &system);
        let Outcome::Finished(finished) = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(
            system.shortcuts_written(),
            [Place::Desktop, Place::StartMenu]
        );
        assert!(
            system
                .shortcut_targets()
                .iter()
                .all(|target| *target == fx.paths.installed_exe())
        );
        // "Generals Online is in your Start menu."
        assert!(finished.start_menu_shortcut);
        assert!(system.rewritten().is_empty());

        // No Inno entry, no job: the all-users shortcuts are not replaced.
        let fx = fixture();
        let folders = old_machine(&fx);
        old_link(
            &folders
                .common_programs
                .as_ref()
                .unwrap()
                .join(legacy::INNO_SHORTCUT),
            &old,
        );
        let links = tempfile::tempdir().unwrap();
        let system = FakeSystem::accepting()
            .with_shortcuts(links.path(), None)
            .with_old_machine(folders);
        install(&fx, &upgrade(&fx, false, None), &system);
        assert!(system.shortcuts_written().is_empty());
    }

    /// The old C# launcher's launcher.json, exactly as its Options page wrote it
    /// (`SaveWindowedToLauncherJson`: System.Text.Json, indented): windowed mode and the
    /// windowed resolution carry over to the new launcher.
    #[test]
    fn an_upgrade_keeps_the_old_launchers_windowed_mode() {
        let fx = fixture();
        fs::create_dir_all(fx.paths.old_launcher_json().parent().unwrap()).unwrap();
        fs::write(
            fx.paths.old_launcher_json(),
            "{\r\n  \"prefer_experiemental_client\": true,\r\n  \"windowed\": true,\r\n  \"windowed_width\": 1600,\r\n  \"windowed_height\": 900\r\n}",
        )
        .unwrap();
        let (outcome, _) = install(&fx, &upgrade(&fx, false, None), &FakeSystem::accepting());
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        let launcher = LauncherSettingsFile::load_or_create(&fx.paths.launcher_json()).unwrap();
        assert!(
            launcher.windowed,
            "{}",
            fs::read_to_string(fx.paths.launcher_json()).unwrap()
        );
        assert_eq!(
            (launcher.resolution_width, launcher.resolution_height),
            (1600, 900)
        );
    }

    /// S3: the game folder and the anti-cheat choice carry over: the Zero Hour folder is saved
    /// again, settings.json stays byte for byte, and the old launcher.json moves at Install.
    #[test]
    fn an_upgrade_carries_over_the_game_folder_and_the_anticheat_choice() {
        let fx = fixture();
        save_anticheat(&fx.paths, AntiCheat::GeneralsOnline).unwrap();
        let settings = fs::read(fx.paths.settings_json()).unwrap();
        fs::create_dir_all(fx.paths.old_launcher_json().parent().unwrap()).unwrap();
        fs::write(fx.paths.old_launcher_json(), r#"{"channel":"test"}"#).unwrap();
        let system = FakeSystem::accepting();
        let (outcome, _) = install(
            &fx,
            &upgrade(&fx, false, Some(AntiCheat::GeneralsOnline)),
            &system,
        );
        let Outcome::Finished(finished) = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(fs::read(fx.paths.settings_json()).unwrap(), settings);
        assert_eq!(finished.anticheat, Some(AntiCheat::GeneralsOnline));
        assert_eq!(finished.zero_hour.as_deref(), Some(fx.zero_hour.as_path()));
        assert_eq!(
            fx.paths.install_store().get().as_deref(),
            Some(fx.zero_hour.to_string_lossy().as_ref())
        );
        assert!(!fx.paths.old_launcher_json().exists());
        let launcher = LauncherSettingsFile::load_or_create(&fx.paths.launcher_json()).unwrap();
        assert_eq!(launcher.channel(), crate::settings::json::Channel::Test);
        assert!(fx.paths.ui_state().exists());

        // An old launcher that recorded no choice: none is written, the launcher asks later.
        let fx = fixture();
        let (outcome, _) = install(&fx, &upgrade(&fx, false, None), &FakeSystem::accepting());
        let Outcome::Finished(finished) = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(finished.anticheat, None);
        assert!(!fx.paths.settings_json().exists());
    }

    /// client.json `plugins` after an install, as JSON.
    fn client_plugins(fx: &Fixture) -> serde_json::Value {
        let bytes = fs::read(fx.paths.client_json()).unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["plugins"].clone()
    }

    /// EOS P2P (S1, S3): the install writes the anti-cheat and the transport into client.json,
    /// the switch for Generals Online Anti-Cheat, always on for Easy Anti-Cheat.
    #[test]
    fn the_install_writes_the_anticheat_and_eos_p2p_into_client_json() {
        for (anticheat, switch, client_anticheat, transport) in [
            (
                AntiCheat::GeneralsOnline,
                true,
                "",
                serde_json::json!(["genonline_eos"]),
            ),
            (AntiCheat::GeneralsOnline, false, "", serde_json::json!([])),
            (
                AntiCheat::Easy,
                false,
                "genonline_eos",
                serde_json::json!(["genonline_eos"]),
            ),
        ] {
            let fx = fixture();
            let mut session = ready(&fx, anticheat, true);
            session.eos_p2p = switch;
            let (outcome, _) = install(&fx, &session, &FakeSystem::accepting());
            assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
            let plugins = client_plugins(&fx);
            assert_eq!(
                plugins["anticheat"],
                if client_anticheat.is_empty() {
                    serde_json::json!([])
                } else {
                    serde_json::json!([client_anticheat])
                },
                "{anticheat:?} {switch}"
            );
            assert_eq!(plugins["transport"], transport, "{anticheat:?} {switch}");
            // settings.json still carries the choice for the legacy client.
            let settings = GameSettingsFile::try_load(&fx.paths.settings_json())
                .unwrap()
                .unwrap();
            assert_eq!(settings.plugins.anticheat, anticheat.provider());
        }
    }

    /// The launcher line is all or nothing: client.json is part of it.
    #[test]
    fn a_failing_install_leaves_no_client_json() {
        let fx = fixture();
        let links = tempfile::tempdir().unwrap();
        let system = FakeSystem::accepting().with_shortcuts(links.path(), Some(Place::StartMenu));
        let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::GeneralsOnline, true), &system);
        assert!(matches!(outcome, Outcome::Failed { .. }), "{outcome:?}");
        assert!(!fx.paths.client_json().exists());
    }

    /// Puts `text` in client.json before an install.
    fn client_json_before(fx: &Fixture, text: &str) -> PathBuf {
        let path = fx.paths.client_json();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    /// S7: a damaged client.json never fails the install: it is kept as client.json.bak and a
    /// fresh one gets the choices.
    #[test]
    fn a_damaged_client_json_is_backed_up_and_the_install_finishes() {
        let fx = fixture();
        let path = client_json_before(&fx, r#"{"plugins":{"transport":"genonline_eos"}}"#);
        let mut session = ready(&fx, AntiCheat::GeneralsOnline, true);
        session.eos_p2p = false;
        let (outcome, _) = install(&fx, &session, &FakeSystem::accepting());
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        let plugins = client_plugins(&fx);
        assert_eq!(plugins["anticheat"], serde_json::json!([]));
        assert_eq!(plugins["transport"], serde_json::json!([]));
        assert_eq!(
            fs::read_to_string(client::backup_path(&path)).unwrap(),
            r#"{"plugins":{"transport":"genonline_eos"}}"#
        );
    }

    /// S7: a client.json of a newer game is left alone; the install finishes and settings.json
    /// still gets the choice.
    #[test]
    fn a_newer_client_json_is_left_alone_and_the_install_finishes() {
        let fx = fixture();
        let text = r#"{"schema_version": 2, "plugins": {"transport": []}}"#;
        let path = client_json_before(&fx, text);
        let (outcome, _) = install(
            &fx,
            &ready(&fx, AntiCheat::GeneralsOnline, true),
            &FakeSystem::accepting(),
        );
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert!(!client::backup_path(&path).exists());
        let settings = GameSettingsFile::try_load(&fx.paths.settings_json())
            .unwrap()
            .unwrap();
        assert_eq!(
            settings.plugins.anticheat,
            AntiCheat::GeneralsOnline.provider()
        );
    }

    /// S7 and the all-or-nothing launcher line: a rollback after the backup puts the damaged
    /// client.json back and leaves no backup (or the older backup it had).
    #[test]
    fn a_failing_install_restores_a_damaged_client_json() {
        for older_backup in [None, Some("older backup")] {
            let fx = fixture();
            let path = client_json_before(&fx, "{damaged");
            let backup = client::backup_path(&path);
            if let Some(text) = older_backup {
                fs::write(&backup, text).unwrap();
            }
            let links = tempfile::tempdir().unwrap();
            let system =
                FakeSystem::accepting().with_shortcuts(links.path(), Some(Place::StartMenu));
            let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::GeneralsOnline, true), &system);
            assert!(matches!(outcome, Outcome::Failed { .. }), "{outcome:?}");
            assert_eq!(fs::read_to_string(&path).unwrap(), "{damaged");
            assert_eq!(
                fs::read_to_string(&backup).ok().as_deref(),
                older_backup,
                "{older_backup:?}"
            );
        }
    }

    /// An upgrade skips the anti-cheat step: client.json gets the carried-over anti-cheat, and
    /// its transport stays as the client left it.
    #[test]
    fn an_upgrade_writes_only_the_anticheat_into_client_json() {
        let fx = fixture();
        save_anticheat(&fx.paths, AntiCheat::GeneralsOnline).unwrap();
        fs::create_dir_all(fx.paths.local_root()).unwrap();
        fs::write(
            fx.paths.client_json(),
            r#"{"schema_version": 1, "plugins": {"transport": []}}"#,
        )
        .unwrap();
        let (outcome, _) = install(
            &fx,
            &upgrade(&fx, false, Some(AntiCheat::GeneralsOnline)),
            &FakeSystem::accepting(),
        );
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        let plugins = client_plugins(&fx);
        assert_eq!(plugins["anticheat"], serde_json::json!([]));
        assert_eq!(plugins["transport"], serde_json::json!([]));

        // No recorded choice: client.json is not created.
        let fx = fixture();
        let (outcome, _) = install(&fx, &upgrade(&fx, false, None), &FakeSystem::accepting());
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        assert!(!fx.paths.client_json().exists());
    }

    /// S10 and the all-or-nothing launcher line: a later write that fails puts the old launcher's
    /// shortcuts back byte for byte (and its launcher.json), and the old launcher is not retired.
    #[test]
    fn a_failing_upgrade_restores_the_old_shortcuts_byte_for_byte() {
        let fx = fixture();
        let folders = old_machine(&fx);
        let desktop_link = folders.desktop.as_ref().unwrap().join("GeneralsOnline.lnk");
        let velopack = folders
            .local_app_data
            .as_ref()
            .unwrap()
            .join(legacy::VELOPACK_ID);
        fs::create_dir_all(&velopack).unwrap();
        fs::write(velopack.join("Update.exe"), b"velopack").unwrap();
        old_link(&desktop_link, &velopack.join("GeneralsOnline.exe"));
        old_link(
            &folders
                .common_programs
                .as_ref()
                .unwrap()
                .join(legacy::INNO_SHORTCUT),
            &fx.zero_hour.join("GeneralsOnlineZH.exe"),
        );
        let before = fs::read(&desktop_link).unwrap();
        fs::create_dir_all(fx.paths.old_launcher_json().parent().unwrap()).unwrap();
        fs::write(fx.paths.old_launcher_json(), r#"{"channel":"test"}"#).unwrap();
        let links = tempfile::tempdir().unwrap();
        // The per-user Start menu shortcut that replaces the all-users one fails to write.
        let system = FakeSystem::accepting()
            .with_shortcuts(links.path(), Some(Place::StartMenu))
            .with_old_machine(folders)
            .with_key(
                crate::registry::Hive::CurrentUser,
                &format!(r"{UNINSTALL}\{}", legacy::VELOPACK_ID),
            );

        let (outcome, _) = install(&fx, &upgrade(&fx, true, None), &system);

        assert!(matches!(outcome, Outcome::Failed { .. }), "{outcome:?}");
        assert_eq!(system.rewritten(), std::slice::from_ref(&desktop_link));
        assert_eq!(fs::read(&desktop_link).unwrap(), before);
        assert_eq!(
            fs::read_to_string(fx.paths.old_launcher_json()).unwrap(),
            r#"{"channel":"test"}"#
        );
        assert!(!fx.paths.launcher_json().exists());
        assert!(!fx.paths.installed_exe().exists());
        // The old launcher stays until an Install succeeds.
        assert!(velopack.join("Update.exe").exists());
        assert!(system.registry.has(
            crate::registry::Hive::CurrentUser,
            &format!(r"{UNINSTALL}\{}", legacy::VELOPACK_ID)
        ));
    }

    /// LAUNCHER_LIFECYCLE §2.3: the Velopack launcher (folder, entry) goes at Install, after the
    /// launcher line, for an upgrade and a fresh install alike.
    #[test]
    fn the_old_velopack_launcher_is_retired_at_install() {
        for fresh in [false, true] {
            let fx = fixture();
            let folders = old_machine(&fx);
            let velopack = folders
                .local_app_data
                .as_ref()
                .unwrap()
                .join(legacy::VELOPACK_ID);
            fs::create_dir_all(&velopack).unwrap();
            fs::write(velopack.join("Update.exe"), b"velopack").unwrap();
            let key = format!(r"{UNINSTALL}\{}", legacy::VELOPACK_ID);
            let system = FakeSystem::accepting()
                .with_old_machine(folders)
                .with_key(crate::registry::Hive::CurrentUser, &key);
            let session = if fresh {
                ready(&fx, AntiCheat::GeneralsOnline, true)
            } else {
                upgrade(&fx, false, None)
            };
            let (outcome, _) = install(&fx, &session, &system);
            assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
            assert!(!velopack.exists(), "fresh {fresh}");
            assert!(
                !system
                    .registry
                    .has(crate::registry::Hive::CurrentUser, &key)
            );
        }
    }

    /// The previous behaviour of a fresh install: the chosen shortcuts are created, an old
    /// launcher's shortcut is not taken over, and the anti-cheat choice is saved.
    #[test]
    fn a_fresh_install_creates_its_shortcuts_and_takes_over_nothing() {
        let fx = fixture();
        let folders = old_machine(&fx);
        let old = folders.desktop.as_ref().unwrap().join("Old.lnk");
        old_link(&old, &fx.zero_hour.join("GeneralsOnlineZH.exe"));
        let before = fs::read(&old).unwrap();
        let links = tempfile::tempdir().unwrap();
        let system = FakeSystem::accepting()
            .with_shortcuts(links.path(), None)
            .with_old_machine(folders);
        let session = ready(&fx, AntiCheat::GeneralsOnline, true);
        let plan = Plan::from_session(&session).unwrap();
        assert!(!plan.upgrade);
        assert_eq!(plan.anticheat, Some(AntiCheat::GeneralsOnline));
        let (outcome, _) = install(&fx, &session, &system);
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        assert_eq!(
            system.shortcuts_written(),
            [Place::Desktop, Place::StartMenu]
        );
        assert!(system.rewritten().is_empty());
        assert_eq!(fs::read(&old).unwrap(), before);
        let saved = GameSettingsFile::try_load(&fx.paths.settings_json())
            .unwrap()
            .unwrap();
        assert_eq!(
            saved.plugins.anticheat,
            AntiCheat::GeneralsOnline.provider()
        );
    }

    /// The Ready step with the fixes setup found for the Zero Hour folder: write access (Admin)
    /// when `access`, the INI fix when `ini`, and the folder blocked when `blocked`.
    fn ready_with_fixes(fx: &Fixture, access: bool, ini: bool, blocked: bool) -> Session {
        let mut session = ready(fx, AntiCheat::GeneralsOnline, true);
        session.fixes = app_state::CommonFixes {
            write_access: if access { vec![Game::ZeroHour] } else { vec![] },
            ini: if ini {
                vec![app_state::IniFix {
                    game: Game::ZeroHour,
                    files: vec![fx.zero_hour.join("990_Decals.big")],
                    blocked,
                }]
            } else {
                vec![]
            },
            ..app_state::CommonFixes::default()
        };
        session
    }

    /// S14: the retail INI fix of both games: each runs unelevated after the administrator part,
    /// Generals first, on the chosen folders; the line is done after both.
    #[test]
    fn the_ini_fix_runs_for_each_game_it_was_found_for() {
        let fx = fixture();
        let system = FakeSystem::accepting();
        let mut session = ready_with_fixes(&fx, false, true, false);
        session.fixes.ini.insert(
            0,
            app_state::IniFix {
                game: Game::Generals,
                files: vec![fx.generals.join("!Mod.big")],
                blocked: false,
            },
        );
        let plan = Plan::from_session(&session).unwrap();
        assert_eq!(
            plan.ini_fix,
            [
                (Game::Generals, fx.generals.clone()),
                (Game::ZeroHour, fx.zero_hour.clone())
            ]
        );
        let (outcome, events) = install(&fx, &session, &system);
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        assert_eq!(
            system.calls(),
            [
                Call::FixIni(Game::Generals, fx.generals.clone()),
                Call::FixIni(Game::ZeroHour, fx.zero_hour.clone())
            ]
        );
        assert_eq!(line_states(&plan, &events)[1], LineState::Done);
        // A blocked game is left out; the other one still runs.
        session.fixes.ini[1].blocked = true;
        let plan = Plan::from_session(&session).unwrap();
        assert_eq!(plan.ini_fix, [(Game::Generals, fx.generals.clone())]);
    }

    /// S3 / S14: an upgrade runs no INI fix and lists no fix row, even with fixes found.
    #[test]
    fn an_upgrade_runs_no_ini_fix() {
        let fx = fixture();
        let system = FakeSystem::accepting();
        let mut session = upgrade(&fx, false, Some(AntiCheat::GeneralsOnline));
        session.fixes = ready_with_fixes(&fx, false, true, false).fixes;
        session.fixes.changed_archives = vec![fx.zero_hour.join("INIZH.big")];
        let plan = Plan::from_session(&session).unwrap();
        assert!(plan.ini_fix.is_empty());
        assert!(!plan.steps.iter().any(|s| s.item == ReadyItem::CommonFixes));
        install(&fx, &session, &system);
        assert!(!system.calls().iter().any(|c| matches!(c, Call::FixIni(..))));
    }

    fn line_states(plan: &Plan, events: &[Event]) -> Vec<LineState> {
        let mut tracker = Tracker::new(plan);
        for &event in events {
            tracker.apply(event);
        }
        tracker.states
    }

    /// S17 + S14: the folder access job is the one prompt (no path), then the INI fix runs
    /// unelevated, after the administrator part and before the launcher line; its line is done.
    #[test]
    fn write_access_then_the_ini_fix_run_before_the_launcher_line() {
        let fx = fixture();
        let system = FakeSystem::accepting();
        let session = ready_with_fixes(&fx, true, true, false);
        let plan = Plan::from_session(&session).unwrap();
        assert_eq!(plan.jobs, [Job::GrantZeroHourFolderAccess]);
        assert_eq!(plan.ini_fix, [(Game::ZeroHour, fx.zero_hour.clone())]);
        let (outcome, events) = install(&fx, &session, &system);
        let Outcome::Finished(finished) = outcome else {
            panic!("{outcome:?}");
        };
        assert!(!finished.ini_fix_failed);
        assert_eq!(
            system.calls(),
            [
                Call::Elevate(vec![Job::GrantZeroHourFolderAccess]),
                Call::Stage(Job::GrantZeroHourFolderAccess),
                Call::Run(Job::GrantZeroHourFolderAccess),
                Call::Finish,
                Call::End,
                Call::FixIni(Game::ZeroHour, fx.zero_hour.clone()),
            ]
        );
        // The fix line stays Working between its job and the INI fix, then Done.
        let fix_line = plan
            .steps
            .iter()
            .position(|s| s.item == ReadyItem::CommonFixes)
            .unwrap();
        assert_eq!(fix_line, 1);
        let fix_events: Vec<LineState> = events
            .iter()
            .filter_map(|e| match e {
                Event::Line(i, state) if *i == fix_line => Some(*state),
                _ => None,
            })
            .collect();
        assert_eq!(
            fix_events,
            [LineState::Working, LineState::Working, LineState::Done]
        );
        assert_eq!(
            line_states(&plan, &events),
            [
                LineState::Done,
                LineState::Done,
                LineState::Done,
                LineState::Later,
                LineState::Later
            ]
        );
        assert!(written(&fx).contains(&"install store".to_owned()));
    }

    /// The INI fix alone (a writable folder): no prompt, the fix runs before the launcher line.
    #[test]
    fn the_ini_fix_alone_needs_no_prompt() {
        let fx = fixture();
        let system = FakeSystem::accepting();
        let session = ready_with_fixes(&fx, false, true, false);
        let plan = Plan::from_session(&session).unwrap();
        assert!(!plan.needs_admin());
        let (outcome, events) = install(&fx, &session, &system);
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        assert_eq!(
            system.calls(),
            [Call::FixIni(Game::ZeroHour, fx.zero_hour.clone())]
        );
        assert_eq!(line_states(&plan, &events)[1], LineState::Done);
    }

    /// L32: a failed INI fix does not fail the install: the setup is saved, the line shows
    /// Failed and Finished says so.
    #[test]
    fn a_failed_ini_fix_leaves_the_install_finished() {
        let fx = fixture();
        let mut system = FakeSystem::accepting();
        system.ini_fails = Some("990_Decals.big: access denied".into());
        let session = ready_with_fixes(&fx, true, true, false);
        let plan = Plan::from_session(&session).unwrap();
        let (outcome, events) = install(&fx, &session, &system);
        let Outcome::Finished(finished) = outcome else {
            panic!("{outcome:?}");
        };
        assert!(finished.ini_fix_failed);
        let states = line_states(&plan, &events);
        assert_eq!(states[1], LineState::Failed);
        assert_eq!(states[2], LineState::Done);
        assert!(written(&fx).contains(&"install store".to_owned()));
    }

    /// B1 for the new job: a failed folder access job fails the install; the INI fix does not
    /// run and nothing is written for the launcher.
    #[test]
    fn a_failed_folder_access_job_writes_nothing_and_skips_the_ini_fix() {
        let fx = fixture();
        let system = FakeSystem::answering(|job, _| Ok(failed(job)));
        let session = ready_with_fixes(&fx, true, true, false);
        let (outcome, _) = install(&fx, &session, &system);
        assert!(
            matches!(outcome, Outcome::Failed { line: 1, .. }),
            "{outcome:?}"
        );
        assert!(!system.calls().iter().any(|c| matches!(c, Call::FixIni(..))));
        assert!(written(&fx).is_empty(), "{:?}", written(&fx));
    }

    /// A folder setup cannot make writable: no prompt, no INI fix, the line is Skipped.
    #[test]
    fn a_folder_setup_cannot_fix_is_skipped() {
        let fx = fixture();
        let system = FakeSystem::accepting();
        let session = ready_with_fixes(&fx, false, true, true);
        let plan = Plan::from_session(&session).unwrap();
        assert!(plan.ini_fix.is_empty());
        assert!(!plan.needs_admin());
        let (outcome, events) = install(&fx, &session, &system);
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        assert!(system.calls().is_empty());
        assert_eq!(line_states(&plan, &events)[1], LineState::Skipped);
    }

    /// B2: the jobs name exactly the games whose chosen folder setup expects the helper to open,
    /// Generals first; both run on the one fix line, which is done after the last.
    #[test]
    fn one_folder_access_job_per_selected_game() {
        let fx = fixture();
        let system = FakeSystem::accepting();
        let mut session = ready_with_fixes(&fx, true, false, false);
        session.fixes.write_access = vec![Game::ZeroHour, Game::Generals];
        let plan = Plan::from_session(&session).unwrap();
        assert_eq!(
            plan.jobs,
            [
                Job::GrantGeneralsFolderAccess,
                Job::GrantZeroHourFolderAccess
            ]
        );
        let (outcome, events) = install(&fx, &session, &system);
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        let fix_events: Vec<LineState> = events
            .iter()
            .filter_map(|e| match e {
                Event::Line(1, state) => Some(*state),
                _ => None,
            })
            .collect();
        assert_eq!(
            fix_events,
            [LineState::Working, LineState::Working, LineState::Done]
        );
        // Only Zero Hour selected: the Generals job is never asked for.
        let session = ready_with_fixes(&fx, true, false, false);
        let plan = Plan::from_session(&session).unwrap();
        assert_eq!(plan.jobs, [Job::GrantZeroHourFolderAccess]);
    }

    /// Without fixes, a fresh install's plan and lines are as before: no fix line, no INI fix.
    #[test]
    fn without_fixes_the_plan_is_unchanged() {
        let fx = fixture();
        let session = ready(&fx, AntiCheat::Easy, false);
        let plan = Plan::from_session(&session).unwrap();
        assert_eq!(plan.jobs, [Job::InstallRuntime, Job::InstallEac]);
        assert!(plan.ini_fix.is_empty());
        assert!(!plan.steps.iter().any(|s| s.item == ReadyItem::CommonFixes));
    }
}
