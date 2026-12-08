use super::{
    choices::GENERALS_ENABLED,
    session::{Session, Stage},
    ui_state::load_ui_state,
    validation::validate_setup_game,
};
use crate::{
    game::{
        detect::{self, Game},
        paths::AppPaths,
    },
    platform::{fsutil, log},
    settings::config::UpdaterSettings,
    text::i18n::Language,
};
use std::{fs, io};

/// Without an installed launcher (`role`), setup runs even when `launcher-ui.json` exists.
pub fn initial_session(paths: &AppPaths, updater: &UpdaterSettings, installed: bool) -> Session {
    let session = initial_session_for(paths, updater, Language::system());
    if installed {
        session
    } else {
        without_install(session)
    }
}

/// A start with no installed launcher (one-launcher S2) shows setup pre-filled from the saved state, so a download after an uninstall installs again.
pub fn without_install(session: Session) -> Session {
    Session {
        stage: Stage::default(),
        ..session
    }
}

pub fn initial_session_for(
    paths: &AppPaths,
    updater: &UpdaterSettings,
    first_run_language: Language,
) -> Session {
    // No UI state at all means this launcher never finished onboarding, even when an older
    // launcher already saved the game folder.
    let (language, game, first_run, generals_folder) = match load_ui_state(&paths.ui_state()) {
        Ok(Some(state)) => (state.language, state.game, false, state.generals_folder),
        Ok(None) => (first_run_language, Game::default(), true, None),
        Err(error) => {
            log::warning("Startup", &format!("Ignoring launcher UI state: {error}"));
            (Language::default(), Game::default(), false, None)
        }
    };
    let game = if GENERALS_ENABLED {
        game
    } else {
        Game::ZeroHour
    };
    // The Generals folder setup confirmed, while it still holds Generals.
    let generals = generals_folder
        .filter(|_| GENERALS_ENABLED)
        .filter(|folder| validate_setup_game(Game::Generals, &folder.to_string_lossy()).is_ok());
    let with_generals = |mut session: Session| {
        session.generals.picked = generals.clone();
        session
    };
    let validation_file = &updater.installation_discovery.validation_file;
    if let Some(saved) = paths.install_store().get()
        && let Some(directory) = detect::normalize_directory(&saved)
        && detect::has_game_installation(&directory, validation_file)
    {
        let directory = directory.to_string_lossy().into_owned();
        if first_run {
            // The folder an older launcher saved is pre-filled during onboarding.
            return Session {
                language,
                game,
                game_directory: directory,
                ..Session::default()
            };
        }
        return with_generals(Session {
            game,
            ..Session::launcher(language, directory)
        });
    }
    // A Generals-only setup opens the launcher on the Generals tab.
    if !first_run && generals.is_some() {
        return with_generals(Session {
            game: Game::Generals,
            ..Session::launcher(language, String::new())
        });
    }
    Session {
        language,
        game,
        ..Session::default()
    }
}

/// Copies rather than renames the C# launcher's `launcher.json`, since Documents is often on another volume.
pub fn move_launcher_json(paths: &AppPaths) -> io::Result<bool> {
    let old = paths.old_launcher_json();
    let bytes = match fs::read(&old) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let new = paths.launcher_json();
    let moved = !new.exists();
    if moved {
        fsutil::atomic_write(&new, &bytes)?;
    }
    fs::remove_file(&old)?;
    Ok(moved)
}

/// Returns whether `launcher-ui.json` exists, counting a malformed one too, like [`initial_session_for`].
pub fn setup_completed(paths: &AppPaths) -> bool {
    !matches!(load_ui_state(&paths.ui_state()), Ok(None))
}

/// Retires the old launchers only after setup was completed, because on a first run both wait for Install.
pub fn startup_retirement(paths: &AppPaths, retire: impl FnOnce()) -> bool {
    if !setup_completed(paths) {
        log::info(
            "Startup",
            "First run: the old launchers are retired at Install, not now",
        );
        return false;
    }
    retire();
    match move_launcher_json(paths) {
        Ok(true) => log::info("Startup", "Moved launcher.json to LocalAppData"),
        Ok(false) => {}
        Err(error) => log::error("Startup", "Could not move launcher.json", &error),
    }
    true
}

#[cfg(test)]
mod tests {
    use crate::{
        game::paths::AppPaths,
        launcher::app_state::{
            Game, Stage, initial_session_for, move_launcher_json, save_ui_state,
            startup_retirement,
            test_support::{put, sandbox, updater},
        },
        settings::json::{Channel, LauncherSettingsFile},
        text::i18n::Language,
    };
    use std::fs;

    #[test]
    fn launcher_json_moves_from_documents_once() {
        let (_dir, paths) = sandbox();
        let old = r#"{"prefer_experiemental_client":false,"windowed_width":1280,"future":1}"#;
        put(&paths.old_launcher_json(), old);
        assert!(move_launcher_json(&paths).unwrap());
        assert!(!paths.old_launcher_json().exists());
        // Carried over byte for byte, so loading reads the old launcher's keys.
        assert_eq!(fs::read_to_string(paths.launcher_json()).unwrap(), old);
        let loaded = LauncherSettingsFile::load_or_create(&paths.launcher_json()).unwrap();
        assert_eq!(loaded.channel(), Channel::Test);
        assert_eq!(loaded.resolution_width, 1280);
        // Nothing left to move.
        assert!(!move_launcher_json(&paths).unwrap());
    }

    #[test]
    fn the_local_launcher_json_wins_and_the_documents_copy_goes() {
        let (_dir, paths) = sandbox();
        put(&paths.launcher_json(), r#"{"channel":"live"}"#);
        put(&paths.old_launcher_json(), r#"{"channel":"test"}"#);
        assert!(!move_launcher_json(&paths).unwrap());
        assert!(!paths.old_launcher_json().exists());
        assert_eq!(
            fs::read_to_string(paths.launcher_json()).unwrap(),
            r#"{"channel":"live"}"#
        );
    }

    #[test]
    fn a_malformed_documents_launcher_json_is_moved_unchanged() {
        let (_dir, paths) = sandbox();
        put(&paths.old_launcher_json(), "{ not json");
        assert!(move_launcher_json(&paths).unwrap());
        assert_eq!(
            fs::read_to_string(paths.launcher_json()).unwrap(),
            "{ not json"
        );
        // And a load still never overwrites it.
        assert!(LauncherSettingsFile::load_or_create(&paths.launcher_json()).is_err());
        assert_eq!(
            fs::read_to_string(paths.launcher_json()).unwrap(),
            "{ not json"
        );
    }

    #[test]
    fn no_launcher_json_anywhere_moves_nothing() {
        let (_dir, paths) = sandbox();
        assert!(!move_launcher_json(&paths).unwrap());
        assert!(!paths.launcher_json().exists());
    }

    #[test]
    fn a_saved_folder_that_is_not_a_game_is_not_prefilled() {
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let empty = tempfile::tempdir().unwrap();
        paths
            .install_store()
            .set(&empty.path().to_string_lossy())
            .unwrap();
        let session = initial_session_for(&paths, &updater(), Language::English);
        assert_eq!(session.stage, Stage::Welcome);
        assert_eq!(session.game_directory, "");
    }

    #[test]
    fn the_first_run_uses_the_given_system_language_and_a_saved_choice_wins() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        for language in Language::ALL {
            assert_eq!(
                initial_session_for(&paths, &updater(), language).language,
                language
            );
        }
        save_ui_state(&paths.ui_state(), Language::Russian, Game::ZeroHour).unwrap();
        assert_eq!(
            initial_session_for(&paths, &updater(), Language::Arabic).language,
            Language::Russian
        );
    }

    #[test]
    fn startup_retirement_waits_for_install_on_a_first_run() {
        let (_dir, paths) = sandbox();
        put(&paths.old_launcher_json(), r#"{"channel":"test"}"#);
        let retired = std::cell::Cell::new(false);
        assert!(!startup_retirement(&paths, || retired.set(true)));
        assert!(!retired.get());
        assert!(paths.old_launcher_json().exists());
        assert!(!paths.launcher_json().exists());
    }

    #[test]
    fn startup_retirement_still_runs_after_setup() {
        let (_dir, paths) = sandbox();
        save_ui_state(&paths.ui_state(), Language::English, Game::ZeroHour).unwrap();
        put(&paths.old_launcher_json(), r#"{"channel":"test"}"#);
        let retired = std::cell::Cell::new(false);
        assert!(startup_retirement(&paths, || retired.set(true)));
        assert!(retired.get());
        assert!(!paths.old_launcher_json().exists());
        // The merged file already holds the UI state, so the old one is only dropped.
        assert!(
            fs::read_to_string(paths.launcher_json())
                .unwrap()
                .contains("\"ui\"")
        );
    }
}
