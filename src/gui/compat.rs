//! Compatibility settings for all users, which only the elevated helper can remove.

use super::{
    play::start_game,
    shared::{Shared, State, set_text},
};
use genonline_launcher::{
    game::compat_flags,
    launcher::install::{self, Elevation},
    platform::log,
    text::{self, CompatRepairError},
    ui::*,
    updater::helper::{Job, RunasElevator},
};
use slint::SharedString;

const AREA: &str = "Compatibility";

fn findings(s: &Shared) -> Vec<(String, Vec<String>)> {
    let Some(launcher) = &s.launcher else {
        return Vec::new();
    };
    compat_flags::all_users_findings(&s.paths, launcher.game, launcher.retail_dir()).unwrap_or_else(
        |error| {
            log::warning(
                AREA,
                &format!("The compatibility settings (all users) could not be read: {error}"),
            );
            Vec::new()
        },
    )
}

/// Cleans the current user's settings and returns whether all-users settings remain, in which
/// case the repair dialog is open. With `then_play` a successful repair starts the game.
pub(super) fn offer_all_users_repair(ui: &App, state: &State, then_play: bool) -> bool {
    let found = {
        let s = state.borrow();
        let Some(launcher) = &s.launcher else {
            return false;
        };
        compat_flags::clean_current_user(&s.paths, launcher.game, launcher.retail_dir());
        findings(&s)
    };
    if found.is_empty() {
        return false;
    }
    let language = state.borrow().session.language;
    log::warning(
        AREA,
        &format!("Compatibility settings for all users remain: {found:?}"),
    );
    state.borrow_mut().compat_then_play = then_play;
    ui.set_compat_detail(set_text(text::all_users_compat_detail(&found, language)));
    ui.set_compat_error(SharedString::default());
    ui.set_compat_busy(false);
    ui.set_compat_prompt(true);
    true
}

/// The dialog's repair: one administrator prompt for the helper's job, then a fresh read.
pub(super) fn repair_all_users(ui: &App, state: &State) {
    let (paths, game, retail, runtime) = {
        let s = state.borrow();
        let Some(launcher) = &s.launcher else { return };
        (
            s.paths.clone(),
            launcher.game,
            launcher.retail_dir().to_path_buf(),
            s.runtime.clone(),
        )
    };
    ui.set_compat_busy(true);
    ui.set_compat_error(SharedString::default());
    let handle = runtime.spawn_blocking(move || {
        let exe = std::env::current_exe()
            .map_err(|error| CompatRepairError::Elevation(Elevation::Failed(error.to_string())))?;
        let report =
            install::run_jobs_elevated(&RunasElevator, &exe, &paths, &[Job::CleanAllUsersCompat])
                .map_err(CompatRepairError::Elevation)?;
        if !report.succeeded() {
            let why = report
                .error
                .or_else(|| report.jobs.iter().find_map(|job| job.message.clone()))
                .unwrap_or_else(|| "the helper reported a failure".to_owned());
            return Err(CompatRepairError::Job(why));
        }
        let remaining = compat_flags::all_users_findings(&paths, game, &retail)
            .map_err(|error| CompatRepairError::Job(error.to_string()))?;
        if remaining.is_empty() {
            Ok(())
        } else {
            Err(CompatRepairError::Remaining(remaining))
        }
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = handle.await.unwrap_or_else(|error| {
            Err(CompatRepairError::Elevation(Elevation::Failed(
                error.to_string(),
            )))
        });
        let Some(ui) = weak.upgrade() else { return };
        ui.set_compat_busy(false);
        match outcome {
            Ok(()) => {
                log::info(
                    AREA,
                    "The compatibility settings for all users were removed",
                );
                ui.set_compat_prompt(false);
                if std::mem::take(&mut state.borrow_mut().compat_then_play) {
                    start_game(&ui, &state);
                }
            }
            Err(error) => {
                let language = state.borrow().session.language;
                let message = text::compat_repair_error_text(&error, language);
                log::warning(
                    AREA,
                    &format!("The all-users repair did not finish: {message}"),
                );
                ui.set_compat_error(set_text(message));
            }
        }
    });
}
