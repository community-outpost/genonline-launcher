use super::{
    AREA,
    launcher_line::save_launcher,
    plan::{LineState, Plan, jobs_of},
    progress::{Detail, DownloadRate, Event, Finished, Outcome},
    system::{AdminSession, Elevation, InstallSystem},
    takeover::{Takeover, find_takeover},
};
use crate::{
    game::{legacy, paths::AppPaths},
    launcher::app_state::{self, Game, ReadyItem},
    platform::{log, shortcut::Place},
    settings::config::UpdaterSettings,
    updater::{
        Cancel, Progress, UpdateError,
        helper::{Job, JobResult},
    },
};

use std::{sync::Mutex, time::Instant};

/// Blocks while the downloads, the prompt and the helper run, so it must be called off the UI thread.
pub fn run(
    plan: &Plan,
    paths: &AppPaths,
    updater: &UpdaterSettings,
    system: &dyn InstallSystem,
    cancel: &Cancel,
    events: &(dyn Fn(Event) + Send + Sync),
) -> Outcome {
    // The old launcher's shortcuts are found before the administrator job removes the all-users ones.
    let takeover = if plan.upgrade {
        find_takeover(
            system.legacy_folders(),
            system.shortcuts(),
            plan.jobs.contains(&Job::RetireOldLauncherMachine),
        )
    } else {
        Takeover::default()
    };
    let fixes_line = plan
        .steps
        .iter()
        .position(|step| step.item == ReadyItem::CommonFixes);
    let mut progress = Jobs {
        cancel,
        events,
        total: plan.steps.len().max(1) as f32,
        completed: plan.steps.iter().filter(|step| step.done).count(),
        restart_required: false,
        // "Fix common problems" stays Working after its administrator job while the INI fix is still to run.
        ini_line: fixes_line.filter(|_| !plan.ini_fix.is_empty()),
    };
    events(Event::Fraction(progress.completed as f32 / progress.total));

    // The prompt comes first, before anything is downloaded or changed, and the one helper then serves the
    // jobs of every line. The runtime and Easy Anti-Cheat run last, so a failure of either never blocks the rest.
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
    let (late, early): (Vec<_>, Vec<_>) = admin
        .iter()
        .copied()
        .partition(|&(index, _)| optional(plan.steps[index].item));
    let mut late_failed: Vec<usize> = Vec::new();
    let mut session = None;
    if plan.needs_admin() {
        let first = admin.first().map_or(0, |(index, _)| *index);
        if cancel.is_cancelled() {
            return Outcome::Cancelled { line: first };
        }
        events(Event::Current(first));
        match system.elevate(&plan.jobs) {
            Ok(helper) => session = Some(helper),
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
                if !early.is_empty() {
                    return Outcome::Failed {
                        line: first,
                        message,
                    };
                }
                late_failed.extend(late.iter().map(|&(index, _)| index));
            }
        }
    }
    if let Some(helper) = session.as_mut()
        && !early.is_empty()
    {
        let failures = match progress.run_jobs(&early, helper.as_mut()) {
            Ok(failures) => failures,
            Err(outcome) => return outcome,
        };
        if let Some((line, message)) = failures.into_iter().next() {
            helper.finish();
            log::warning(AREA, &format!("A setup job failed: {message}"));
            return Outcome::Failed { line, message };
        }
    }

    // Without a last line the helper has nothing left to do.
    if late.is_empty()
        && let Some(mut helper) = session.take()
    {
        helper.finish();
    }

    // The INI fix runs unelevated once the folder is writable, and a failure never fails the install.
    let mut ini_fix_failed = false;
    if let Some(line) = fixes_line {
        if cancel.is_cancelled() {
            return Outcome::Cancelled { line };
        }
        if !plan.ini_fix.is_empty() {
            events(Event::Current(line));
            events(Event::Line(line, LineState::Working));
            for (game, folder) in &plan.ini_fix {
                events(Event::Detail(Detail::MovingIni(*game)));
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
                progress.completed += 1;
            }
        } else if !plan.steps[line].admin {
            // A folder setup cannot make writable: its INI fix is skipped.
            events(Event::Line(line, LineState::Skipped));
            progress.completed += 1;
        }
        events(Event::Fraction(progress.completed as f32 / progress.total));
    }

    // The setup itself is saved last, so it only counts as finished when everything before it worked.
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
    let saved = save_launcher(plan, &takeover, paths, updater, system, &|detail| {
        events(Event::Detail(detail))
    });
    if let Err(error) = saved {
        log::error(AREA, "Could not finish the setup", &error);
        events(Event::Line(launcher, LineState::Failed));
        return Outcome::Failed {
            line: launcher,
            message: error.to_string(),
        };
    }
    events(Event::Line(launcher, LineState::Done));
    progress.completed += 1;
    // The old Velopack launcher is retired here, and a failure is retried at the next start instead of being undone.
    legacy::retire_user_installs_in(system.legacy_folders(), system.legacy_registry());
    // The Inno install's launcher in the Zero Hour folder is removed here when the player may write there, because its shortcuts already point at the new launcher.
    if let Some(folder) = &plan.choice.game_directory {
        system.remove_old_game_launcher(folder);
    }

    // The games continue in the launcher, whose home installs Generals Online for them.
    for (index, step) in plan.steps.iter().enumerate() {
        if matches!(step.item, ReadyItem::Game(_)) {
            events(Event::Line(index, LineState::Later));
            progress.completed += 1;
        }
    }
    events(Event::Fraction(progress.completed as f32 / progress.total));
    if let Some(mut helper) = session {
        // Cancel and a gone helper have ended the session already.
        let mut ended = false;
        if !late.is_empty() {
            match progress.run_jobs(&late, helper.as_mut()) {
                Ok(failures) => {
                    for (line, message) in &failures {
                        log::warning(AREA, &format!("An optional setup job failed: {message}"));
                        late_failed.push(*line);
                    }
                }
                Err(Outcome::Cancelled { line }) => {
                    ended = true;
                    for &(index, _) in late.iter().filter(|(index, _)| *index >= line) {
                        events(Event::Line(index, LineState::Skipped));
                        late_failed.push(index);
                    }
                }
                Err(Outcome::Failed { line, .. }) => {
                    ended = true;
                    late_failed.extend(late.iter().map(|&(index, _)| index).filter(|&i| i >= line));
                }
                Err(_) => {}
            }
        }
        if !ended {
            helper.finish();
        }
    }
    let failed = |item| {
        late_failed
            .iter()
            .any(|&index| plan.steps[index].item == item)
    };
    let (runtime_failed, eac_failed) =
        (failed(ReadyItem::Runtime), failed(ReadyItem::EasyAntiCheat));
    events(Event::Fraction(1.0));
    log::info(AREA, "Setup finished");
    Outcome::Finished(Finished {
        // The tab that finish_setup saved: Generals after a Generals-only setup, else the one kept.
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
        restart_required: progress.restart_required,
        zero_hour: plan.choice.game_directory.clone(),
        ini_fix_failed,
        runtime_failed,
        eac_failed,
    })
}

fn detail_of(job: Job) -> Detail {
    match job {
        Job::InstallRuntime => Detail::RunningInstaller,
        Job::InstallEac => Detail::InstallingService,
        Job::RetireOldLauncherMachine => Detail::RemovingOldLauncher,
        Job::GrantGeneralsFolderAccess => Detail::OpeningFolder(Game::Generals),
        Job::GrantZeroHourFolderAccess => Detail::OpeningFolder(Game::ZeroHour),
        // Setup never schedules it, because Play and the repair run it on their own.
        Job::CleanAllUsersCompat => Detail::SavingSettings,
        Job::AllowFirewall => Detail::AllowingFirewall,
    }
}

/// The firewall rules, the runtime and Easy Anti-Cheat are installed after everything else, and their failure never fails the setup.
fn optional(item: ReadyItem) -> bool {
    matches!(
        item,
        ReadyItem::Runtime | ReadyItem::EasyAntiCheat | ReadyItem::Firewall
    )
}

/// What the administrator jobs of one install run share.
struct Jobs<'a> {
    cancel: &'a Cancel,
    events: &'a (dyn Fn(Event) + Send + Sync),
    total: f32,
    completed: usize,
    restart_required: bool,
    ini_line: Option<usize>,
}

impl Jobs<'_> {
    /// Downloads and runs `jobs` through the helper and returns the first failure of each failed line.
    /// `Err` ends the jobs early: Cancel (the helper is told `done`) or a helper that is gone, which fails the remaining lines.
    fn run_jobs(
        &mut self,
        jobs: &[(usize, Job)],
        session: &mut dyn AdminSession,
    ) -> Result<Vec<(usize, String)>, Outcome> {
        let events = self.events;
        let mut failures: Vec<(usize, String)> = Vec::new();
        for (position, &(index, job)) in jobs.iter().enumerate() {
            // Cancel tells the helper that no job follows, so nothing after it runs.
            if self.cancel.is_cancelled() {
                session.finish();
                return Err(Outcome::Cancelled { line: index });
            }
            events(Event::Current(index));
            events(Event::Line(index, LineState::Working));
            let before = self.completed as f32;
            let total = self.total;
            let started = Instant::now();
            let rate = Mutex::new(DownloadRate::default());
            // The download counts for half of a line and the helper's run for the rest.
            let download = |progress: Progress| match progress {
                Progress::Downloading {
                    received,
                    total: size,
                } => {
                    let fraction = if size > 0 {
                        (received as f32 / size as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    events(Event::Fraction((before + 0.5 * fraction) / total));
                    let detail = rate
                        .lock()
                        .ok()
                        .and_then(|mut rate| rate.detail(received, size, started.elapsed()));
                    if let Some(detail) = detail {
                        events(Event::Detail(detail));
                    }
                }
                Progress::Verifying => events(Event::Detail(Detail::Verifying)),
                Progress::WaitingForPermission => {}
            };
            let result = match session.stage(job, &download, self.cancel) {
                Err(UpdateError::Cancelled) => {
                    session.finish();
                    return Err(Outcome::Cancelled { line: index });
                }
                // The job is never sent when its files cannot be downloaded or verified.
                Err(error) => JobResult {
                    job,
                    ok: false,
                    restart_required: false,
                    message: Some(error.to_string()),
                    folders: Vec::new(),
                },
                Ok(()) => {
                    events(Event::Fraction((before + 0.5) / total));
                    events(Event::Detail(detail_of(job)));
                    match session.run(job) {
                        Ok(result) => result,
                        Err(message) => {
                            // A gone helper fails this and every later line.
                            log::warning(AREA, &format!("The setup helper stopped: {message}"));
                            for &(later, _) in &jobs[position..] {
                                events(Event::Line(later, LineState::Failed));
                            }
                            return Err(Outcome::Failed {
                                line: index,
                                message,
                            });
                        }
                    }
                }
            };
            self.restart_required |= result.restart_required;
            // A line with several jobs is done after its last one, and a failed job fails it at once.
            let last_of_line = jobs
                .get(position + 1)
                .is_none_or(|&(next, _)| next != index);
            let line_failed = failures.iter().any(|(line, _)| *line == index);
            if !result.ok {
                events(Event::Line(index, LineState::Failed));
            } else if last_of_line && !line_failed && self.ini_line != Some(index) {
                events(Event::Line(index, LineState::Done));
            }
            if result.ok {
                if last_of_line && !line_failed {
                    self.completed += 1;
                }
            } else if !line_failed {
                let message = result
                    .message
                    .unwrap_or_else(|| format!("{job:?} did not run"));
                failures.push((index, message));
            }
            events(Event::Fraction(self.completed as f32 / self.total));
        }
        Ok(failures)
    }
}
