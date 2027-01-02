//! The tasks running in the launcher, recorded for the launcher that replaces it.

use super::folders::move_client_folder;
use super::setup::spawn_game_install;
use super::shared::{GameInstall, Shared, State};
use genonline_launcher::ui::*;
use genonline_launcher::{
    game::resume::{self, Task},
    platform::log,
    tr,
};
use slint::{ModelRc, SharedString, VecModel};

/// Shows background work that Play did not start, such as the Easy Anti-Cheat setup of Options.
pub(super) fn apply_tasks(ui: &App, shared: &Shared) {
    let language = shared.session.language;
    let mut rows = Vec::new();
    if shared.eac_busy {
        rows.push(TaskRow {
            icon: "shield".into(),
            title: tr!(language, "Easy Anti-Cheat install").into(),
            state: tr!(language, "Running").into(),
            detail: SharedString::new(),
            progress: -1.0,
            cancellable: false,
        });
    }
    if rows.is_empty() {
        ui.set_tasks_open(false);
    }
    ui.set_tasks_progress(if rows.is_empty() { -1.0 } else { 0.25 });
    ui.set_tasks(ModelRc::new(VecModel::from(rows)));
}

/// The client install and the client folder move that run now, as the next launcher resumes them.
pub(crate) fn running_tasks(
    install: Option<&GameInstall>,
    client_move: Option<&(String, Option<genonline_launcher::game::detect::Game>)>,
) -> Vec<Task> {
    let install = install
        .filter(|install| install.running && install.mod_check.is_none())
        .map(|install| Task::ClientInstall { game: install.game });
    let folder_move = client_move.map(|(folder, game)| Task::ClientFolderMove {
        folder: folder.clone(),
        game: *game,
    });
    install.into_iter().chain(folder_move).collect()
}

/// Records the running tasks right before the launcher closes for its self-update, so the
/// update never waits for them and the next launcher runs them again.
pub(crate) fn record_running_tasks(s: &Shared) {
    let tasks = running_tasks(s.game_install.as_ref(), s.client_move.as_ref());
    match resume::record(&s.paths.resume_journal(), &tasks) {
        Ok(()) if !tasks.is_empty() => {
            log::info(
                "Startup",
                &format!("Recorded {tasks:?} for the next launcher"),
            );
        }
        Ok(()) => {}
        Err(error) => log::error("Startup", "Could not record the running tasks", &error),
    }
}

/// Runs the tasks that a self-update stopped, and an install continues from the files it left.
pub(super) fn resume_tasks(ui: &App, state: &State) {
    let tasks = resume::take(&state.borrow().paths.resume_journal());
    for task in tasks {
        log::info(
            "Startup",
            &format!("Resuming {task:?} after the launcher update"),
        );
        match task {
            Task::ClientFolderMove { folder, game } => move_client_folder(ui, state, folder, game),
            Task::ClientInstall { game } => {
                let rail = state
                    .borrow()
                    .launcher
                    .as_ref()
                    .map(|launcher| launcher.game);
                // shortcut: only the game on the rail resumes, which is the one the install ran for
                // unless the player switched games and updated the launcher in the same session.
                if rail == Some(game) {
                    spawn_game_install(ui, state);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use genonline_launcher::{launcher::app_state, updater::Cancel};

    /// A running client install and a client folder move are recorded for the launcher
    /// that replaces this one, a failed install that no longer runs is not.
    #[test]
    fn the_running_install_and_folder_move_are_recorded_for_the_next_launcher() {
        let install = |running| GameInstall {
            game: app_state::Game::Generals,
            mod_check: None,
            running,
            done: 0,
            total: 0,
            cancel: Cancel::new(),
            failure: None,
        };
        assert_eq!(
            running_tasks(
                Some(&install(true)),
                Some(&(r"D:\genonline".to_owned(), Some(app_state::Game::Generals)))
            ),
            [
                Task::ClientInstall {
                    game: app_state::Game::Generals
                },
                Task::ClientFolderMove {
                    folder: r"D:\genonline".to_owned(),
                    game: Some(app_state::Game::Generals),
                },
            ]
        );
        assert!(running_tasks(Some(&install(false)), None).is_empty());
        assert!(running_tasks(None, None).is_empty());
    }
}
