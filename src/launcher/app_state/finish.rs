use super::{
    choices::SetupChoice,
    ui_state::{FolderLinks, load_ui_state, save_setup_ui_state},
    validation::{Validation, validate_setup_game},
};
use crate::{
    game::{
        detect::{self, Game},
        paths::AppPaths,
    },
    platform::log,
    settings::{client, config::UpdaterSettings, json::LauncherSettingsFile},
    text::i18n::Language,
};
use std::{
    io,
    path::{Path, PathBuf},
};

/// A malformed launcher.json stops setup before anything is saved, because the crash report choice must not be lost.
pub fn finish_setup(
    paths: &AppPaths,
    updater: &UpdaterSettings,
    choice: &SetupChoice,
) -> io::Result<()> {
    save_send_crash_reports(paths, choice.send_crash_reports)?;
    // A game chosen earlier (setup run again) is kept, unless only Generals is set up.
    let game = choice.start_game().unwrap_or_else(|| {
        load_ui_state(&paths.ui_state())
            .ok()
            .flatten()
            .map_or(Game::default(), |state| state.game)
    });
    save_setup_ui_state(
        &paths.ui_state(),
        choice.language,
        game,
        choice.generals_directory.as_deref(),
        &choice.links,
    )?;
    let Some(game_directory) = &choice.game_directory else {
        return Ok(());
    };
    let saved = detect::persist_if_valid(
        paths.install_store().as_ref(),
        game_directory,
        &updater.installation_discovery.validation_file,
    )?;
    if saved {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The game files are no longer in the selected folder",
        ))
    }
}

/// Writes `send_crash_reports` at the top level of launcher.json, then into settings.client.json, which the game client reads alone.
fn save_send_crash_reports(paths: &AppPaths, on: bool) -> io::Result<()> {
    let path = paths.launcher_json();
    let mut file = LauncherSettingsFile::load_or_create(&path).map_err(io::Error::other)?;
    file.set_send_crash_reports(on);
    file.save(&path).map_err(io::Error::other)?;
    crate::online::crash_report::set_enabled(on);
    save_client_crash_reports(paths, on);
    Ok(())
}

/// Follows the saved link of `game`'s folder before a launch, returning the new real folder when the link leads elsewhere, else `None`.
pub fn relink_folder(
    paths: &AppPaths,
    game: Game,
    current: &Path,
) -> Result<Option<PathBuf>, Validation> {
    let Some(state) = load_ui_state(&paths.ui_state()).ok().flatten() else {
        return Ok(None);
    };
    let Some(link) = state.links.get(game) else {
        return Ok(None);
    };
    let real = validate_setup_game(game, &link.to_string_lossy())?;
    if real == current {
        return Ok(None);
    }
    let saved = match game {
        Game::ZeroHour => paths.install_store().set(&real.to_string_lossy()),
        Game::Generals => save_setup_ui_state(
            &paths.ui_state(),
            state.language,
            state.game,
            Some(&real),
            &state.links,
        ),
    };
    if let Err(error) = saved {
        log::error(
            "Game",
            "Could not save the new target of the game folder link",
            &error,
        );
    }
    Ok(Some(real))
}

/// Saves `real`, the folder [`validate_setup_game`] made of `raw`, from Settings the way setup does, and keeps the link of `raw` to follow at each launch.
pub fn save_retail_folder(paths: &AppPaths, game: Game, raw: &str, real: &Path) -> io::Result<()> {
    let state = load_ui_state(&paths.ui_state()).ok().flatten();
    let (language, rail, mut generals, mut links) = state.map_or_else(
        || {
            (
                Language::default(),
                Game::default(),
                None,
                FolderLinks::default(),
            )
        },
        |state| {
            (
                state.language,
                state.game,
                state.generals_folder,
                state.links,
            )
        },
    );
    let link = detect::entered_link(raw);
    match game {
        Game::ZeroHour => {
            paths.install_store().set(&real.to_string_lossy())?;
            links.zero_hour = link;
        }
        Game::Generals => {
            generals = Some(real.to_path_buf());
            links.generals = link;
        }
    }
    save_setup_ui_state(
        &paths.ui_state(),
        language,
        rail,
        generals.as_deref(),
        &links,
    )
}

/// Writes `send_crash_reports` into settings.client.json, where a failure is only logged because Play writes it again.
pub(super) fn save_client_crash_reports(paths: &AppPaths, on: bool) {
    if let Err(error) = client::save_value(
        &paths.client_json(),
        &["send_crash_reports"],
        on.into(),
        false,
    ) {
        log::warning(
            "Settings",
            &format!("Could not write send_crash_reports: {error}"),
        );
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        game::{detect, detect::Origin, paths::AppPaths},
        launcher::app_state::{
            FolderLinks, GENERALS_ENABLED, Game, Session, SetupChoice, Stage, finish_setup,
            initial_session_for, load_ui_state, move_launcher_json, relink_folder,
            save_retail_folder, save_setup_ui_state, save_ui_state,
            test_support::{
                at_games, candidate, client_json, game, generals, launcher_json, past_anticheat,
                put, sandbox, updater,
            },
            validate_setup_game, without_install,
        },
        settings::json::LauncherSettingsFile,
        text::i18n::Language,
    };
    use std::{
        fs, io,
        path::{Path, PathBuf},
    };

    #[test]
    fn finish_setup_persists_and_the_next_start_opens_the_launcher() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let updater = updater();
        // Nothing saved yet: setup.
        assert_eq!(
            initial_session_for(&paths, &updater, Language::English).stage,
            Stage::Welcome
        );

        let s = Session {
            stage: Stage::Ready,
            game_directory: game.path().to_string_lossy().into(),
            language: Language::German,
            game: Game::default(),
            ..Session::default()
        };
        let choice = s.choice().unwrap();
        finish_setup(&paths, &updater, &choice).unwrap();
        // Finishing twice is fine (the real state is overwritten, not create-only).
        finish_setup(&paths, &updater, &choice).unwrap();

        let reopened = initial_session_for(&paths, &updater, Language::English);
        assert_eq!(reopened.stage, Stage::Launcher);
        assert_eq!(reopened.language, Language::German);
        assert_eq!(reopened.game_directory, game.path().to_string_lossy());
        assert_eq!(
            fs::read_to_string(game.path().join("Generals.exe")).unwrap(),
            "inert test fixture"
        );
        assert_eq!(fs::read_dir(game.path()).unwrap().count(), 2);
    }

    #[test]
    fn a_folder_saved_by_the_old_launcher_still_gets_onboarding_prefilled() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let updater = updater();
        // The old launcher saved a valid folder, but this launcher never ran: no launcher-ui.json.
        paths
            .install_store()
            .set(&game.path().to_string_lossy())
            .unwrap();
        let session = initial_session_for(&paths, &updater, Language::German);
        assert_eq!(session.stage, Stage::Welcome);
        assert_eq!(session.language, Language::German);
        assert_eq!(session.game_directory, game.path().to_string_lossy());
        assert!(!paths.ui_state().exists());

        // Finishing onboarding marks the first run done: the next start opens the launcher.
        let mut s = session;
        s.advance().unwrap();
        s.agreement_accepted = true;
        s.advance().unwrap();
        s.advance().unwrap();
        past_anticheat(&mut s);
        finish_setup(&paths, &updater, &s.choice().unwrap()).unwrap();
        let reopened = initial_session_for(&paths, &updater, Language::English);
        assert_eq!(reopened.stage, Stage::Launcher);
        assert_eq!(reopened.language, Language::German);
    }

    /// one-launcher S2: `launcher-ui.json` without an installed launcher gives setup, with the
    /// saved language and game folders filled in.
    #[test]
    fn saved_settings_without_an_installed_launcher_give_a_prefilled_setup() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let updater = updater();
        let choice = SetupChoice {
            language: Language::German,
            game_directory: Some(game.path().to_path_buf()),
            generals_directory: None,
            send_crash_reports: true,
            links: FolderLinks::default(),
        };
        finish_setup(&paths, &updater, &choice).unwrap();
        let saved = initial_session_for(&paths, &updater, Language::English);
        assert_eq!(saved.stage, Stage::Launcher);

        let session = without_install(saved);
        assert_eq!(session.stage, Stage::Welcome);
        assert_eq!(session.language, Language::German);
        assert_eq!(session.game_directory, game.path().to_string_lossy());
        let mut s = session;
        s.advance().unwrap();
        s.agreement_accepted = true;
        s.advance().unwrap();
        s.advance().unwrap();
        past_anticheat(&mut s);
        assert_eq!(
            s.choice().unwrap().game_directory.as_deref(),
            Some(game.path())
        );
    }

    #[test]
    fn saved_folder_that_lost_its_files_returns_to_setup_with_the_language() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let updater = updater();
        let choice = SetupChoice {
            language: Language::German,
            game_directory: Some(game.path().to_path_buf()),
            generals_directory: None,
            send_crash_reports: true,
            links: FolderLinks::default(),
        };
        finish_setup(&paths, &updater, &choice).unwrap();
        fs::remove_file(game.path().join("W3DZH.big")).unwrap();
        let session = initial_session_for(&paths, &updater, Language::English);
        assert_eq!(session.stage, Stage::Welcome);
        assert_eq!(session.language, Language::German);
    }

    #[test]
    fn finish_setup_saves_send_crash_reports_in_launcher_json() {
        let game = game();
        let (_dir, paths) = sandbox();
        let mut choice = SetupChoice {
            language: Language::English,
            game_directory: Some(game.path().to_path_buf()),
            generals_directory: None,
            send_crash_reports: true,
            links: FolderLinks::default(),
        };
        finish_setup(&paths, &updater(), &choice).unwrap();
        assert_eq!(launcher_json(&paths)["send_crash_reports"], true);
        choice.send_crash_reports = false;
        finish_setup(&paths, &updater(), &choice).unwrap();
        assert_eq!(launcher_json(&paths)["send_crash_reports"], false);
        assert!(
            !LauncherSettingsFile::load_or_create(&paths.launcher_json())
                .unwrap()
                .send_crash_reports()
        );
        assert_eq!(client_json(&paths)["send_crash_reports"], false);
        choice.send_crash_reports = true;
        finish_setup(&paths, &updater(), &choice).unwrap();
        assert_eq!(client_json(&paths)["send_crash_reports"], true);
    }

    #[test]
    fn finish_setup_keeps_every_key_of_a_moved_launcher_json() {
        let game = game();
        let (_dir, paths) = sandbox();
        // The old launcher's file, moved from Documents at startup.
        put(
            &paths.old_launcher_json(),
            r#"{"channel":"test","windowed":true,"future_top":{"a":[1,2]}}"#,
        );
        assert!(move_launcher_json(&paths).unwrap());
        let choice = SetupChoice {
            language: Language::English,
            game_directory: Some(game.path().to_path_buf()),
            generals_directory: None,
            send_crash_reports: false,
            links: FolderLinks::default(),
        };
        finish_setup(&paths, &updater(), &choice).unwrap();
        let saved = launcher_json(&paths);
        assert_eq!(saved["send_crash_reports"], false);
        assert_eq!(saved["channel"], "test");
        assert_eq!(saved["windowed"], true);
        assert_eq!(saved["future_top"], serde_json::json!({"a": [1, 2]}));
    }

    #[test]
    fn a_malformed_launcher_json_stops_setup_and_is_kept() {
        let game = game();
        let (_dir, paths) = sandbox();
        put(&paths.launcher_json(), "{ broken");
        let choice = SetupChoice {
            language: Language::English,
            game_directory: Some(game.path().to_path_buf()),
            generals_directory: None,
            send_crash_reports: false,
            links: FolderLinks::default(),
        };
        // The crash choice cannot be saved: setup does not finish, and nothing else is saved.
        assert!(finish_setup(&paths, &updater(), &choice).is_err());
        assert_eq!(
            fs::read_to_string(paths.launcher_json()).unwrap(),
            "{ broken"
        );
        assert_eq!(paths.install_store().get(), None);
    }

    #[test]
    fn finish_setup_fails_when_files_vanished() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        fs::remove_file(game.path().join("W3DZH.big")).unwrap();
        let choice = SetupChoice {
            language: Language::English,
            game_directory: Some(game.path().to_path_buf()),
            generals_directory: None,
            send_crash_reports: true,
            links: FolderLinks::default(),
        };
        let error = finish_setup(&paths, &updater(), &choice).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(paths.install_store().get(), None);
    }

    #[test]
    fn the_session_opens_on_the_saved_game_and_setup_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        save_ui_state(&paths.ui_state(), Language::English, Game::Generals).unwrap();
        // Without Generals a saved Generals tab opens on Zero Hour.
        let expected = if GENERALS_ENABLED {
            Game::Generals
        } else {
            Game::ZeroHour
        };
        assert_eq!(
            initial_session_for(&paths, &updater(), Language::English).game,
            expected
        );
        let game = tempfile::tempdir().unwrap();
        fs::write(game.path().join("W3DZH.big"), "x").unwrap();
        fs::write(game.path().join("Generals.exe"), "x").unwrap();
        let choice = SetupChoice {
            language: Language::German,
            game_directory: Some(game.path().to_path_buf()),
            generals_directory: None,
            send_crash_reports: true,
            links: FolderLinks::default(),
        };
        finish_setup(&paths, &updater(), &choice).unwrap();
        let state = load_ui_state(&paths.ui_state()).unwrap().unwrap();
        assert_eq!(
            (state.language, state.game),
            (Language::German, Game::Generals)
        );
    }

    /// S3: a game folder reached through a junction is saved as its real folder and followed again at each launch.
    #[cfg(windows)]
    #[test]
    fn a_linked_game_folder_follows_its_link_at_launch() {
        let real = |path: &Path| {
            let full = fs::canonicalize(path).unwrap();
            PathBuf::from(full.to_string_lossy().strip_prefix(r"\\?\").unwrap())
        };
        for game_of_rail in [Game::ZeroHour, Game::Generals] {
            let scratch = tempfile::tempdir().unwrap();
            let paths = AppPaths::with_data_dir(&scratch.path().join("data"));
            let (first, second) = match game_of_rail {
                Game::ZeroHour => (game(), game()),
                Game::Generals => (generals(), generals()),
            };
            let link = scratch.path().join("link");
            if crate::platform::junction::create(&link, first.path()).is_err() {
                return;
            }
            let mut s = at_games();
            s.pick_folder(game_of_rail, &link.to_string_lossy())
                .unwrap();
            s.advance().unwrap();
            past_anticheat(&mut s);
            let choice = s.choice().unwrap();
            let (folder, saved_link) = match game_of_rail {
                Game::ZeroHour => (&choice.game_directory, &choice.links.zero_hour),
                Game::Generals => (&choice.generals_directory, &choice.links.generals),
            };
            assert_eq!(folder.as_deref(), Some(real(first.path()).as_path()));
            assert_eq!(saved_link.as_deref(), Some(link.as_path()));
            finish_setup(&paths, &updater(), &choice).unwrap();
            let current = real(first.path());
            assert_eq!(relink_folder(&paths, game_of_rail, &current), Ok(None));

            fs::remove_dir(&link).unwrap();
            crate::platform::junction::create(&link, second.path()).unwrap();
            let moved = real(second.path());
            assert_eq!(
                relink_folder(&paths, game_of_rail, &current),
                Ok(Some(moved.clone()))
            );
            let stored = match game_of_rail {
                Game::ZeroHour => paths.install_store().get().map(PathBuf::from),
                Game::Generals => {
                    load_ui_state(&paths.ui_state())
                        .unwrap()
                        .unwrap()
                        .generals_folder
                }
            };
            assert_eq!(stored, Some(moved.clone()));
            assert_eq!(relink_folder(&paths, game_of_rail, &moved), Ok(None));

            let validation = match game_of_rail {
                Game::ZeroHour => detect::ZERO_HOUR_VALIDATION_FILE,
                Game::Generals => detect::GENERALS_VALIDATION_FILE,
            };
            fs::remove_file(second.path().join(validation)).unwrap();
            assert!(relink_folder(&paths, game_of_rail, &moved).is_err());
        }
    }

    /// S4: Settings saves a retail folder where setup does, keeps the other game's folder and
    /// follows a link it was entered through at the next launch.
    #[cfg(windows)]
    #[test]
    fn a_retail_folder_changed_in_settings_is_saved_like_setup() {
        for game_of_rail in [Game::ZeroHour, Game::Generals] {
            let scratch = tempfile::tempdir().unwrap();
            let paths = AppPaths::with_data_dir(&scratch.path().join("data"));
            save_setup_ui_state(
                &paths.ui_state(),
                Language::German,
                Game::Generals,
                Some(Path::new(r"C:\Games\Generals")),
                &FolderLinks::default(),
            )
            .unwrap();
            let (first, second) = match game_of_rail {
                Game::ZeroHour => (game(), game()),
                Game::Generals => (generals(), generals()),
            };
            let link = scratch.path().join("link");
            if crate::platform::junction::create(&link, first.path()).is_err() {
                return;
            }
            let raw = link.to_string_lossy().into_owned();
            let real = validate_setup_game(game_of_rail, &raw).unwrap();
            save_retail_folder(&paths, game_of_rail, &raw, &real).unwrap();

            let state = load_ui_state(&paths.ui_state()).unwrap().unwrap();
            assert_eq!(
                (state.language, state.game),
                (Language::German, Game::Generals)
            );
            assert_eq!(state.links.get(game_of_rail), Some(link.as_path()));
            match game_of_rail {
                Game::ZeroHour => {
                    assert_eq!(
                        paths.install_store().get().map(PathBuf::from),
                        Some(real.clone())
                    );
                    assert_eq!(
                        state.generals_folder.as_deref(),
                        Some(Path::new(r"C:\Games\Generals"))
                    );
                }
                Game::Generals => assert_eq!(state.generals_folder, Some(real.clone())),
            }
            assert_eq!(relink_folder(&paths, game_of_rail, &real), Ok(None));
            fs::remove_dir(&link).unwrap();
            crate::platform::junction::create(&link, second.path()).unwrap();
            assert!(matches!(
                relink_folder(&paths, game_of_rail, &real),
                Ok(Some(_))
            ));
        }
    }

    /// S13: a setup with only Generals switched on finishes: it saves Generals and the next start
    /// opens the launcher on the Generals tab.
    #[test]
    fn a_generals_only_setup_finishes_and_opens_on_generals() {
        let gn = generals();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let mut s = at_games();
        s.set_detected(
            Game::Generals,
            &[candidate(gn.path(), Origin::FirstDecade, Game::Generals)],
        );
        s.advance().unwrap();
        past_anticheat(&mut s);
        let choice = s.choice().unwrap();
        assert_eq!(choice.game_directory, None);
        assert_eq!(choice.generals_directory.as_deref(), Some(gn.path()));
        assert_eq!(choice.start_game(), Some(Game::Generals));
        finish_setup(&paths, &updater(), &choice).unwrap();
        let state = load_ui_state(&paths.ui_state()).unwrap().unwrap();
        assert_eq!(state.game, Game::Generals);
        assert_eq!(state.generals_folder.as_deref(), Some(gn.path()));
        // No Zero Hour folder was saved.
        assert_eq!(paths.install_store().get(), None);
        let reopened = initial_session_for(&paths, &updater(), Language::English);
        if GENERALS_ENABLED {
            assert_eq!(reopened.stage, Stage::Launcher);
            assert_eq!(reopened.game, Game::Generals);
            assert_eq!(reopened.folder(Game::Generals).as_deref(), Some(gn.path()));
        } else {
            // Without Generals the saved Generals-only setup is not restored: setup again, on
            // Zero Hour.
            assert_ne!(reopened.stage, Stage::Launcher);
            assert_eq!(reopened.game, Game::ZeroHour);
            assert_eq!(reopened.folder(Game::Generals), None);
        }
        assert!(reopened.game_directory.is_empty());
    }

    #[test]
    fn a_generals_folder_that_lost_its_files_returns_to_setup() {
        let gn = generals();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        save_setup_ui_state(
            &paths.ui_state(),
            Language::German,
            Game::Generals,
            Some(gn.path()),
            &FolderLinks::default(),
        )
        .unwrap();
        fs::remove_file(gn.path().join("INI.big")).unwrap();
        let reopened = initial_session_for(&paths, &updater(), Language::English);
        assert_eq!(reopened.stage, Stage::Welcome);
        assert_eq!(reopened.language, Language::German);
    }

    #[test]
    fn both_games_save_both_folders_and_keep_the_chosen_tab() {
        let (zh, gn) = (game(), generals());
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let mut s = at_games();
        s.set_detected(
            Game::ZeroHour,
            &[candidate(zh.path(), Origin::Steam, Game::ZeroHour)],
        );
        s.set_detected(
            Game::Generals,
            &[candidate(gn.path(), Origin::Steam, Game::Generals)],
        );
        s.advance().unwrap();
        past_anticheat(&mut s);
        let choice = s.choice().unwrap();
        assert_eq!(choice.start_game(), None);
        finish_setup(&paths, &updater(), &choice).unwrap();
        let state = load_ui_state(&paths.ui_state()).unwrap().unwrap();
        assert_eq!(state.game, Game::ZeroHour);
        assert_eq!(state.generals_folder.as_deref(), Some(gn.path()));
        let reopened = initial_session_for(&paths, &updater(), Language::English);
        assert_eq!(reopened.stage, Stage::Launcher);
        assert_eq!(reopened.game, Game::ZeroHour);
        assert_eq!(reopened.game_directory, zh.path().to_string_lossy());
    }
}
