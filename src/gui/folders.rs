//! The game and client folders, moved, relinked or changed from the window.

use super::anticheat::spawn_eac_inspect;
use super::home::{apply_home_view, apply_page};
use super::launcher::{launch_open, rerun_client_plugins, spawn_home_refresh};
use super::options_ui;
use super::shared::{Shared, State, set_text};
use genonline_launcher::ui::*;
use genonline_launcher::{
    game::{
        client_folder,
        detect::{self, SystemSources},
    },
    launcher::app_state,
    platform::{log, registry},
    settings, text, tr,
};
use slint::{ComponentHandle, SharedString};
use std::path::PathBuf;

pub(super) fn folders_locked(s: &Shared) -> bool {
    s.page.game_running
        || s.client_move.is_some()
        || s.game_install
            .as_ref()
            .is_some_and(|install| install.running)
}

pub(super) fn apply_folders(ui: &App, s: &Shared) {
    let folders = ui.global::<Folders>();
    let client_dir = |game| set_text(s.paths.client_root(game).to_string_lossy().into_owned());
    folders.set_client_dir(client_dir(app_state::Game::ZeroHour));
    folders.set_client_dir_generals(client_dir(app_state::Game::Generals));
    folders.set_locked(folders_locked(s));
    folders.set_moving(s.client_move.is_some());
}

/// The retail folders the client folder must stay out of: the ones setup and the launcher know.
pub(super) fn retail_folders(s: &Shared) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = [app_state::Game::ZeroHour, app_state::Game::Generals]
        .into_iter()
        .filter_map(|game| s.session.folder(game))
        .collect();
    if let Some(launcher) = &s.launcher {
        folders.push(launcher.game_dir.clone());
        folders.push(launcher.generals_dir.clone());
    }
    folders.retain(|folder| !folder.as_os_str().is_empty());
    folders
}

/// Settings and the setup Games step: "game" and "generals" change a retail folder with the
/// validation of setup, "client" moves the Generals Online client folder of both games, and
/// "client-zerohour" and "client-generals" move the one of that game.
pub(super) fn change_folder(ui: &App, state: &State, kind: &str) {
    let client_game = match kind {
        "client-zerohour" => Some(app_state::Game::ZeroHour),
        "client-generals" => Some(app_state::Game::Generals),
        _ => None,
    };
    let game = match kind {
        "client" | "client-zerohour" | "client-generals" => None,
        "game" => Some(app_state::Game::ZeroHour),
        _ => Some(app_state::Game::Generals),
    };
    let (language, current) = {
        let s = state.borrow();
        if folders_locked(&s) {
            return;
        }
        let current = match game {
            None => Some(
                s.paths
                    .client_root(client_game.unwrap_or_default())
                    .to_path_buf(),
            ),
            Some(game) => s.session.folder(game),
        };
        (s.session.language, current)
    };
    let title = game.map_or_else(
        || text::client_folder_title(language),
        |game| text::locate_title(game, language),
    );
    let mut dialog = rfd::FileDialog::new().set_title(title);
    if let Some(current) = current.filter(|folder| folder.is_dir()) {
        dialog = dialog.set_directory(current);
    }
    let Some(picked) = dialog.pick_folder() else {
        return;
    };
    let raw = picked.to_string_lossy().into_owned();
    ui.global::<Folders>().set_error(SharedString::default());
    match game {
        Some(game) => change_retail_folder(ui, state, game, &raw),
        None => move_client_folder(ui, state, raw, client_game),
    }
}

pub(super) fn change_retail_folder(ui: &App, state: &State, game: app_state::Game, raw: &str) {
    let changed = {
        let mut s = state.borrow_mut();
        let s = &mut *s;
        let language = s.session.language;
        let zero_hour = s
            .launcher
            .as_ref()
            .map(|launcher| launcher.game_dir.clone())
            .unwrap_or_default();
        let saved = app_state::validate_setup_game(game, raw)
            .and_then(|real| match game {
                app_state::Game::Generals => {
                    match app_state::generals_folder_problem(&real, &zero_hour) {
                        Some(problem) => Err(problem),
                        None => Ok(real),
                    }
                }
                app_state::Game::ZeroHour => Ok(real),
            })
            .map_err(|error| text::validation_text(error, language).to_owned())
            .and_then(|real| {
                app_state::save_retail_folder(&s.paths, game, raw, &real)
                    .map(|()| real)
                    .map_err(|error| text::save_failed_text(&error, language))
            });
        let changed = saved.is_ok();
        match saved {
            Ok(real) => {
                log::info(
                    "Game",
                    &format!("The {game:?} folder is now {}", real.display()),
                );
                match game {
                    app_state::Game::ZeroHour => {
                        s.session.game_directory = real.to_string_lossy().into_owned();
                        if let Some(launcher) = s.launcher.as_mut() {
                            launcher.game_dir = real;
                        }
                        ui.set_game_path(set_text(s.session.game_directory.clone()));
                    }
                    app_state::Game::Generals => {
                        s.generals_note = None;
                        s.session.generals.picked = Some(real.clone());
                        if let Some(launcher) = s.launcher.as_mut() {
                            launcher.generals_dir = real;
                        }
                    }
                }
            }
            Err(message) => ui.global::<Folders>().set_error(set_text(message)),
        }
        options_ui::apply_content(ui, s);
        changed
    };
    if changed {
        save_game_folders(&state.borrow());
        game_folder_changed(ui, state);
    } else {
        spawn_home_refresh(ui, state);
    }
}

/// Tells the client the launcher's retail folders through `data.game_folders`. A failure is only
/// logged, because the client still finds a game through `-setCwd` and its own detection.
pub(super) fn save_game_folders(s: &Shared) {
    fn folder(path: &std::path::Path) -> Option<&std::path::Path> {
        Some(path).filter(|path| !path.as_os_str().is_empty())
    }
    let Some(launcher) = &s.launcher else { return };
    if let Err(error) = settings::client::save_game_folders(
        &s.paths.client_json(),
        folder(&launcher.game_dir),
        folder(&launcher.generals_dir),
        s.page.game_running,
    ) {
        log::warning(
            "Settings",
            &format!("Could not write data.game_folders: {error}"),
        );
    }
}

/// Tells the client the root of its user data folders through `data.user_data_folder`. A
/// failure is only logged, because the client then falls back to its own default root.
pub(super) fn save_user_data_folder(s: &Shared) {
    if let Err(error) = settings::client::save_user_data_folder(
        &s.paths.client_json(),
        s.paths.documents_root(),
        s.page.game_running,
    ) {
        log::warning(
            "Settings",
            &format!("Could not write data.user_data_folder: {error}"),
        );
    }
}

/// Detection as the setup Games step runs it, without the saved install path, so it never
/// returns the folder that is stored now.
struct WithoutSaved<'a>(SystemSources<'a>);

impl detect::Sources for WithoutSaved<'_> {
    fn base_dir(&self) -> Option<PathBuf> {
        detect::Sources::base_dir(&self.0)
    }
    fn current_dir(&self) -> Option<PathBuf> {
        detect::Sources::current_dir(&self.0)
    }
    fn saved_install_path(&self) -> Option<String> {
        None
    }
    fn registry_string(
        &self,
        hive: registry::Hive,
        view: registry::View,
        key: &str,
        value: &str,
    ) -> Option<String> {
        detect::Sources::registry_string(&self.0, hive, view, key, value)
    }
    fn program_files_x86(&self) -> Option<PathBuf> {
        detect::Sources::program_files_x86(&self.0)
    }
    fn start_menu_programs(&self) -> Vec<PathBuf> {
        detect::Sources::start_menu_programs(&self.0)
    }
}

/// The first detected folder of `game` that passes the setup validation.
fn detected_folder(s: &Shared, game: app_state::Game) -> Option<PathBuf> {
    let store = s.paths.install_store();
    let sources = WithoutSaved(SystemSources {
        store: store.as_ref(),
    });
    let info = &s.updater.installation_discovery;
    let found = match game {
        app_state::Game::ZeroHour => {
            detect::find_candidates(&sources, &info.validation_file, &info.steam_game_directory)
        }
        app_state::Game::Generals => {
            detect::find_generals_candidates(&sources, &info.steam_game_directory)
        }
    };
    let zero_hour = s
        .launcher
        .as_ref()
        .map(|launcher| launcher.game_dir.clone())
        .unwrap_or_default();
    found
        .into_iter()
        .map(|candidate| candidate.path)
        .find(|path| match game {
            app_state::Game::Generals => {
                app_state::generals_folder_problem(path, &zero_hour).is_none()
            }
            app_state::Game::ZeroHour => {
                app_state::validate_setup_game(game, &path.to_string_lossy()).is_ok()
            }
        })
}

/// Options > Folders "Use detected": the detected folder replaces the stored one.
pub(super) fn use_detected_folder(ui: &App, state: &State, kind: &str) {
    let game = match kind {
        "game" => app_state::Game::ZeroHour,
        _ => app_state::Game::Generals,
    };
    let (found, language) = {
        let s = state.borrow();
        if folders_locked(&s) {
            return;
        }
        (detected_folder(&s, game), s.session.language)
    };
    ui.global::<Folders>().set_error(SharedString::default());
    match found {
        Some(folder) => change_retail_folder(ui, state, game, &folder.to_string_lossy()),
        None => {
            log::info("Game", &format!("Detection found no {game:?} folder"));
            ui.global::<Folders>().set_error(set_text(
                text::no_detected_folder_text(game, language).to_owned(),
            ));
        }
    }
}

/// Fills an empty or unusable Generals folder from detection, so a Generals installed after setup
/// is found. The saved folder is checked again each time and kept only while it passes, and
/// Options says why it was not used. Returns whether the folder changed.
pub(super) fn fill_missing_generals(ui: &App, state: &State) -> bool {
    let (found, problem) = {
        let s = state.borrow();
        let Some(launcher) = &s.launcher else {
            return false;
        };
        if !app_state::GENERALS_ENABLED || folders_locked(&s) {
            return false;
        }
        let saved = &launcher.generals_dir;
        let problem = if saved.as_os_str().is_empty() {
            None
        } else {
            match app_state::generals_folder_problem(saved, &launcher.game_dir) {
                None => return false,
                problem => problem,
            }
        };
        (detected_folder(&s, app_state::Game::Generals), problem)
    };
    if let Some(problem) = problem {
        let mut s = state.borrow_mut();
        let language = s.session.language;
        let why = text::validation_text(problem, language);
        log::warning(
            "Game",
            &format!("The saved Generals folder is not used: {why}"),
        );
        s.generals_note = Some(if found.is_some() {
            tr!(
                language,
                "The saved Generals folder was replaced: {why}",
                why
            )
        } else {
            tr!(
                language,
                "The saved Generals folder cannot be used: {why}",
                why
            )
        });
        options_ui::apply_content(ui, &s);
    }
    let Some(folder) = found else {
        return false;
    };
    log::info(
        "Game",
        &format!("Detection found Generals at {}", folder.display()),
    );
    change_retail_folder(
        ui,
        state,
        app_state::Game::Generals,
        &folder.to_string_lossy(),
    );
    true
}

pub(super) fn game_folder_changed(ui: &App, state: &State) {
    spawn_eac_inspect(ui, state);
    spawn_home_refresh(ui, state);
}

/// Follows the link of the rail game's folder before a start and returns whether the start
/// may go on. A start into a new folder waits while its checks run.
pub(super) fn follow_folder_link(ui: &App, state: &State) -> bool {
    let relinked = relink_game_folder(&mut state.borrow_mut());
    match relinked {
        Ok(false) => true,
        Ok(true) => {
            game_folder_changed(ui, state);
            let s = state.borrow();
            let open = launch_open(&s);
            if !open {
                apply_home_view(ui, &s);
            }
            open
        }
        Err(()) => {
            apply_home_view(ui, &state.borrow());
            false
        }
    }
}

/// Moves the client folder of `game`, of both games without one, off the UI thread, because it
/// copies every installed version.
pub(super) fn move_client_folder(
    ui: &App,
    state: &State,
    raw: String,
    game: Option<app_state::Game>,
) {
    const BOTH: [app_state::Game; 2] = [app_state::Game::ZeroHour, app_state::Game::Generals];
    let (paths, retail, game_running, runtime) = {
        let mut s = state.borrow_mut();
        s.client_move = Some((raw.clone(), game));
        apply_page(ui, &s);
        (
            s.paths.clone(),
            retail_folders(&s),
            s.page.game_running
                || genonline_launcher::game::launch::is_game_running(s.table.as_ref()),
            s.runtime.clone(),
        )
    };
    let handle = runtime.spawn_blocking(move || {
        let retail: Vec<&std::path::Path> = retail.iter().map(PathBuf::as_path).collect();
        // A game that moved stays moved when the next one fails, so its new folder comes back too.
        let mut paths = paths;
        for game in BOTH
            .into_iter()
            .filter(|one| game.is_none_or(|only| only == *one))
        {
            match client_folder::move_to(&paths, game, &raw, &retail, game_running) {
                Ok(moved) => paths = moved,
                Err(error) => return (paths, Some(error)),
            }
        }
        (paths, None)
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let result = handle.await;
        let Some(ui) = weak.upgrade() else { return };
        let mut moved = false;
        {
            let mut s = shared.borrow_mut();
            s.client_move = None;
            let failure = match result {
                Ok((paths, failure)) => {
                    for game in BOTH {
                        let root = paths.client_root(game);
                        if root != s.paths.client_root(game) {
                            log::info(
                                "Layout",
                                &format!("The {game:?} client folder is now {}", root.display()),
                            );
                            s.paths = s.paths.with_client_root(game, root);
                            moved = true;
                        }
                    }
                    failure
                }
                Err(error) => Some(client_folder::MoveError::Failed(std::io::Error::other(
                    error,
                ))),
            };
            if let Some(error) = failure {
                {
                    log::warning(
                        "Layout",
                        &format!("The client folder did not move: {error:?}"),
                    );
                    let message = text::client_folder_error_text(&error, s.session.language);
                    ui.global::<Folders>().set_error(set_text(message));
                }
            }
            apply_page(&ui, &s);
            options_ui::apply_content(&ui, &s);
        }
        if moved {
            follow_with_firewall_rules(&shared.borrow());
        }
        // A plugin repair asked for during the move did not run.
        rerun_client_plugins(&ui, &shared, true);
        spawn_home_refresh(&ui, &shared);
    });
}

/// The client folder moved: when the player allowed the client through Windows Firewall at setup,
/// the rules are added again for the new place (one administrator prompt), since they name the exe
/// paths. Without the rules, or when the prompt is declined, Windows asks once at the next Play.
fn follow_with_firewall_rules(s: &Shared) {
    use genonline_launcher::platform::firewall;
    if s.paths.override_root().is_some() {
        return;
    }
    let paths = s.paths.clone();
    s.runtime.spawn_blocking(move || {
        if !firewall::all_rules_exist(&firewall::Netsh) {
            return;
        }
        let outcome = std::env::current_exe()
            .map_err(|error| error.to_string())
            .and_then(|exe| {
                genonline_launcher::launcher::install::allow_firewall(
                    &genonline_launcher::updater::helper::RunasElevator,
                    &exe,
                    &paths,
                )
                .map_err(|error| format!("{error:?}"))
            });
        match outcome {
            Ok(()) => log::info(
                "Layout",
                "The firewall rules follow the moved client folder",
            ),
            Err(why) => log::warning(
                "Layout",
                &format!("The firewall rules were not added for the moved client folder: {why}"),
            ),
        }
    });
}

/// Follows the link of the rail game's folder before a launch. Returns whether the folder
/// moved to a new target, or `Err` with the home error set when the link no longer leads to the
/// game.
pub(super) fn relink_game_folder(s: &mut Shared) -> Result<bool, ()> {
    if !launch_open(s) {
        return Ok(false);
    }
    let language = s.session.language;
    let Some(launcher) = s.launcher.as_mut() else {
        return Ok(false);
    };
    let game = launcher.game;
    match app_state::relink_folder(&s.paths, game, launcher.retail_dir()) {
        Ok(None) => Ok(false),
        Ok(Some(real)) => {
            log::info(
                "Game",
                &format!("The game folder link now leads to {}", real.display()),
            );
            match game {
                app_state::Game::ZeroHour => {
                    s.session.game_directory = real.to_string_lossy().into_owned();
                    launcher.game_dir = real;
                }
                app_state::Game::Generals => {
                    s.session.generals.picked = Some(real.clone());
                    launcher.generals_dir = real;
                }
            }
            Ok(true)
        }
        Err(error) => {
            log::warning(
                "Game",
                "The game folder link no longer leads to the game: not starting",
            );
            s.home_error = Some(text::HomeError::folder(error, language));
            Err(())
        }
    }
}
