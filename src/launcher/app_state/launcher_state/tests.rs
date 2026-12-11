use super::*;
use crate::{
    anticheat::restart,
    game::{
        launch::{LaunchError, LaunchPlan},
        paths::AppPaths,
        profiles,
    },
    launcher::app_state::{
        Game, LauncherState,
        test_support::{client_json, game},
    },
    settings::json::{Channel, LauncherSettingsFile},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[test]
fn loading_the_launcher_leaves_no_generalsonlinedata_folder() {
    let game = game();
    let scratch = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(scratch.path());
    LauncherState::load(&paths, game.path().to_path_buf(), &[]);
    // The old client's folder: the cleanup removes it, and the launcher must not bring it back.
    assert!(!paths.game_data_dir().exists());
}

#[test]
fn the_documents_patch_asks_for_a_repair_only_without_a_new_client() {
    let game = game();
    let scratch = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(scratch.path());
    let mut state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
    state.delivery = true;
    state.game = Game::ZeroHour;
    // Live without a new client: the switch decides.
    assert!(state.documents_patch_checked(true));
    assert!(!state.documents_patch_checked(false));
    // The new client loads the patch from its own data packs, so the Documents file never counts.
    state.set_use_test_client(&paths, true).unwrap();
    assert!(!state.documents_patch_checked(true));
    state.set_use_test_client(&paths, false).unwrap();
    state.new_on_live = vec![Game::ZeroHour];
    assert!(!state.documents_patch_checked(true));
}

#[test]
fn launcher_state_creates_files_and_resolves_options() {
    let game = game();
    let scratch = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(scratch.path());
    fs::create_dir_all(paths.documents_data()).unwrap();
    fs::write(paths.options_ini(), "Resolution = 1600 900\r\n").unwrap();
    let state = LauncherState::load(&paths, game.path().to_path_buf(), &["-win".into()]);
    assert!(paths.launcher_json().is_file());
    assert_eq!((state.options.width, state.options.height), (1600, 900));
    assert!(state.options.windowed);
    assert!(!state.use_test_client());
}

#[test]
fn channel_choice_persists_only_the_channel_flag() {
    let game = game();
    let scratch = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(scratch.path());
    fs::create_dir_all(paths.local_root()).unwrap();
    fs::write(
            paths.launcher_json(),
            r#"{"prefer_experiemental_client":true,"windowed":true,"resolution_width":1280,"resolution_height":720,"future":{"a":1}}"#,
        )
        .unwrap();
    let mut state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
    state.set_use_test_client(&paths, true).unwrap();
    assert!(state.use_test_client());
    let saved =
        LauncherSettingsFile::parse(&fs::read_to_string(paths.launcher_json()).unwrap()).unwrap();
    assert_eq!(saved.channel, Some(Channel::Test));
    assert!(
        !fs::read_to_string(paths.launcher_json())
            .unwrap()
            .contains("prefer_experiemental_client")
    );
    assert!(saved.windowed);
    assert_eq!(saved.resolution_width, 1280);
    assert_eq!(saved.extra["future"]["a"], 1);
    // A fresh load sees the saved channel.
    assert!(LauncherState::load(&paths, game.path().to_path_buf(), &[]).use_test_client());
    state.set_use_test_client(&paths, false).unwrap();
    assert!(!state.use_test_client());
}

#[test]
fn malformed_launcher_json_is_not_overwritten_by_load() {
    let game = game();
    let scratch = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(scratch.path());
    fs::create_dir_all(paths.local_root()).unwrap();
    fs::write(paths.launcher_json(), "{ broken").unwrap();
    let mut state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
    assert_eq!(
        fs::read_to_string(paths.launcher_json()).unwrap(),
        "{ broken"
    );
    assert!(state.set_use_test_client(&paths, true).is_err());
    assert_eq!(
        fs::read_to_string(paths.launcher_json()).unwrap(),
        "{ broken"
    );
}

fn resolution_args(plan: &LaunchPlan) -> (String, String) {
    let value = |flag: &str| {
        let index = plan.args.iter().position(|a| a == flag).unwrap();
        plan.args[index + 1].to_string_lossy().into_owned()
    };
    (value("-xres"), value("-yres"))
}

#[test]
fn a_launch_after_options_ini_changed_passes_the_new_resolution() {
    let game = game();
    let scratch = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(scratch.path());
    let client = paths.local_root().join("zerohour").join("live");
    fs::create_dir_all(&client).unwrap();
    fs::write(client.join(Game::ZeroHour.client_exe()), "inert").unwrap();
    fs::create_dir_all(paths.documents_data()).unwrap();
    fs::write(paths.options_ini(), "Resolution = 1600 900\r\n").unwrap();
    let mut state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
    fs::write(paths.options_ini(), "Resolution = 1920 1080\r\n").unwrap();
    state.reread_options(&paths, &[]);
    let plan = state.plan_route(&paths, &[], false, true).unwrap();
    assert_eq!(resolution_args(&plan), ("1920".into(), "1080".into()));
    assert_eq!((state.options.width, state.options.height), (1920, 1080));
}

#[test]
fn the_generals_selection_launches_with_the_generals_options_ini() {
    let game = game();
    let scratch = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(scratch.path());
    let generals = paths.for_game(Game::Generals);
    fs::create_dir_all(paths.documents_data()).unwrap();
    fs::create_dir_all(generals.documents_data()).unwrap();
    fs::write(paths.options_ini(), "Resolution = 1600 900\r\n").unwrap();
    fs::write(generals.options_ini(), "Resolution = 1280 720\r\n").unwrap();
    let mut state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
    state.game = Game::Generals;
    state.reread_options(&paths, &[]);
    assert_eq!((state.options.width, state.options.height), (1280, 720));
}

#[test]
fn play_starts_the_client_of_the_game_folder_when_one_is_installed() {
    let game = game();
    let scratch = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(scratch.path());
    let client = paths.local_root().join("zerohour").join("live");
    fs::create_dir_all(&client).unwrap();
    fs::write(client.join(Game::ZeroHour.client_exe()), "inert").unwrap();
    let state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
    let plan = state.plan_route(&paths, &[], false, true).unwrap();
    assert_eq!(plan.exe_name, Game::ZeroHour.client_exe());
    assert_eq!(plan.exe_path, client.join(Game::ZeroHour.client_exe()));
    assert_eq!(plan.working_dir, game.path());
    assert!(plan.args.iter().any(|a| a == game.path().as_os_str()));
    assert!(!plan.args.iter().any(|a| a == "-packs"));
}

/// The Troubleshooting repairs act on the client Play runs, and a game with no client
/// for its channel has nothing to repair.
#[test]
fn the_troubleshooting_target_is_the_client_play_runs_for_each_game_and_channel() {
    let zero_hour = game();
    let generals = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(scratch.path());
    let mut state = LauncherState::load(&paths, zero_hour.path().to_path_buf(), &[]);
    state.generals_dir = generals.path().to_path_buf();
    state.delivery = true;
    let install = |game: Game, channel: &str| {
        let folder = paths.local_root().join(game.machine_name()).join(channel);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(game.client_exe()), "inert").unwrap();
        folder
    };

    // Live without a pointer: neither game plays anything and nothing is repaired.
    assert_eq!(state.new_client_folder(&paths), None);
    assert_eq!(
        state.play_client_exe(&paths),
        zero_hour.path().join(Game::ZeroHour.client_exe())
    );
    assert_eq!(state.play_client_release(&paths), None);
    state.game = Game::Generals;
    assert_eq!(state.new_client_folder(&paths), None);
    assert_eq!(
        state.play_client_exe(&paths),
        generals.path().join(Game::Generals.client_exe())
    );

    // Test without a new client: nothing to repair for either game.
    state.set_use_test_client(&paths, true).unwrap();
    assert_eq!(state.new_client_folder(&paths), None);
    state.game = Game::ZeroHour;
    assert_eq!(state.new_client_folder(&paths), None);

    // Test with new clients: each game repairs its own client folder.
    let zh_test = install(Game::ZeroHour, "test");
    let generals_test = install(Game::Generals, "test");
    assert_eq!(state.new_client_folder(&paths), Some(zh_test.clone()));
    assert_eq!(
        state.play_client_exe(&paths),
        zh_test.join(Game::ZeroHour.client_exe())
    );
    state.game = Game::Generals;
    assert_eq!(state.new_client_folder(&paths), Some(generals_test));
    // The release comes from the install record of the channel.
    let mut record = crate::game::versions::State::default();
    record.set(
        Channel::Test,
        crate::delivery::format::Marker {
            release: "2026.11.3".into(),
            sequence: 4,
        },
    );
    record
        .write(&crate::game::layout::install_state_file(
            &paths,
            Game::Generals,
        ))
        .unwrap();
    assert_eq!(
        state.play_client_release(&paths).as_deref(),
        Some("2026.11.3")
    );

    // Live on the new feed: the live client folder, and none before it is installed.
    state.set_use_test_client(&paths, false).unwrap();
    state.new_on_live = vec![Game::ZeroHour, Game::Generals];
    assert_eq!(state.new_client_folder(&paths), None);
    let generals_live = install(Game::Generals, "live");
    assert_eq!(state.new_client_folder(&paths), Some(generals_live));
    state.game = Game::ZeroHour;
    assert_eq!(state.new_client_folder(&paths), None);

    // Without delivery a client found in the game folder is the one that plays.
    state.delivery = false;
    state.new_on_live.clear();
    let zh_live = install(Game::ZeroHour, "live");
    assert_eq!(state.new_client_folder(&paths), Some(zh_live.clone()));
    fs::remove_file(zh_live.join(Game::ZeroHour.client_exe())).unwrap();
    assert_eq!(state.new_client_folder(&paths), None);
}

#[test]
fn with_delivery_a_channel_plays_only_the_client_its_pointer_publishes() {
    let zero_hour = game();
    let generals = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(scratch.path());
    let mut state = LauncherState::load(&paths, zero_hour.path().to_path_buf(), &[]);
    state.generals_dir = generals.path().to_path_buf();
    state.delivery = true;
    assert!(state.offers_channel());

    // Live without a pointer: nothing plays and nothing is offered to install.
    assert!(!state.client_installed(&paths));
    assert!(!state.can_install_client(&paths));
    assert!(state.nothing_offered(&paths));
    // A new client left in the game folder from the test channel does not run on live.
    let client = paths.local_root().join("zerohour").join("test");
    fs::create_dir_all(&client).unwrap();
    fs::write(client.join(Game::ZeroHour.client_exe()), "inert").unwrap();
    assert!(matches!(
        state.plan_route(&paths, &[], false, true),
        Err(LaunchError::ExecutableMissing(_))
    ));
    assert_eq!(state.anticheat_folder(&paths), zero_hour.path());
    assert!(!state.new_client_allowed());
    // Generals has no live pointer either, and the test channel offers it.
    state.game = Game::Generals;
    assert!(!state.client_installed(&paths));
    assert!(!state.can_install_client(&paths));
    assert!(state.nothing_offered(&paths));
    assert!(!state.live_offered() && state.test_channel_offered());
    // A published live pointer makes it offered.
    state.new_on_live = vec![Game::Generals];
    assert!(state.live_offered() && !state.nothing_offered(&paths));
    state.new_on_live.clear();

    // Test: the new client runs, and a game without one offers the install.
    state.set_use_test_client(&paths, true).unwrap();
    assert!(!state.client_installed(&paths));
    assert!(state.can_install_client(&paths));
    assert!(!state.nothing_offered(&paths));
    state.game = Game::ZeroHour;
    assert!(!state.live_offered());
    assert!(state.client_installed(&paths));
    assert!(!state.can_install_client(&paths));
    assert_eq!(
        state.plan_route(&paths, &[], false, true).unwrap().exe_name,
        Game::ZeroHour.client_exe()
    );
    // On test the new client's game folder is the one whose Easy Anti-Cheat counts.
    assert_eq!(state.anticheat_folder(&paths), client);
    // An installed new client on the test channel can be updated, on live it cannot.
    assert!(state.can_update_client(&paths));
    state.set_use_test_client(&paths, false).unwrap();
    assert!(!state.can_update_client(&paths));
    // Once a live pointer is published for the game, live follows the new feed like test.
    state.new_on_live = vec![Game::ZeroHour];
    // The live folder has no client yet: the home offers the install, not the update.
    assert!(state.follows_new_client() && !state.can_update_client(&paths));
    assert!(state.can_install_client(&paths));
    let live = paths.local_root().join("zerohour").join("live");
    fs::create_dir_all(&live).unwrap();
    fs::write(live.join(Game::ZeroHour.client_exe()), "inert").unwrap();
    assert!(state.can_update_client(&paths) && !state.can_install_client(&paths));
    assert_eq!(
        state.plan_route(&paths, &[], false, true).unwrap().exe_name,
        Game::ZeroHour.client_exe()
    );
    state.game = Game::Generals;
    assert!(!state.follows_new_client(), "Generals has no live pointer");
    state.game = Game::ZeroHour;
    state.new_on_live.clear();
    state.set_use_test_client(&paths, true).unwrap();
    fs::remove_file(client.join(Game::ZeroHour.client_exe())).unwrap();
    assert!(!state.can_update_client(&paths));
    assert!(!state.client_installed(&paths));
    assert!(state.can_install_client(&paths));
    // Without a retail folder the new client has no -setCwd, so no install is offered.
    state.game = Game::Generals;
    state.generals_dir = PathBuf::new();
    assert!(!state.can_install_client(&paths));
    // The home asks for the Generals folder, and once it is known offers the install.
    assert!(state.needs_generals_folder());
    state.generals_dir = generals.path().to_path_buf();
    assert!(!state.needs_generals_folder() && state.can_install_client(&paths));
}

#[test]
fn play_writes_the_environment_of_the_selected_client() {
    let game = game();
    let scratch = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(scratch.path());
    let client = paths.local_root().join("zerohour").join("live");
    fs::create_dir_all(&client).unwrap();
    fs::write(client.join(Game::ZeroHour.client_exe()), "inert").unwrap();
    let state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
    state.write_client_settings(&paths);
    let text = fs::read_to_string(paths.client_json()).unwrap();
    assert!(text.contains("\"environment\": \"live\""), "{text}");
    assert_eq!(client_json(&paths)["send_crash_reports"], true);
    let mut state = state;
    state.launcher.set_send_crash_reports(false);
    state.write_client_settings(&paths);
    assert_eq!(client_json(&paths)["send_crash_reports"], false);

    // Without an installed client nothing is written.
    let other = tempfile::tempdir().unwrap();
    let none = AppPaths::with_data_dir(other.path());
    state.write_client_settings(&none);
    assert!(!none.client_json().exists());
}

#[test]
fn generals_plays_its_own_client_and_never_the_zero_hour_pipeline() {
    let zero_hour = game();
    let generals = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(scratch.path());
    let mut state = LauncherState::load(&paths, zero_hour.path().to_path_buf(), &[]);
    state.game = Game::Generals;
    state.generals_dir = generals.path().to_path_buf();
    assert_eq!(state.retail_dir(), generals.path());
    assert_eq!(state.game_dir, zero_hour.path());
    assert!(matches!(
        state.plan_route(&paths, &[], false, true),
        Err(LaunchError::ExecutableMissing(name)) if name == Game::Generals.client_exe()
    ));

    let client = paths.local_root().join("generals").join("live");
    fs::create_dir_all(&client).unwrap();
    fs::write(client.join(Game::Generals.client_exe()), "inert").unwrap();
    let plan = state.plan_route(&paths, &[], false, true).unwrap();
    assert_eq!(plan.exe_name, Game::Generals.client_exe());
    assert_eq!(plan.working_dir, generals.path());
}

#[test]
fn a_game_without_its_client_cannot_be_played() {
    let zero_hour = game();
    let scratch = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(scratch.path());
    let mut state = LauncherState::load(&paths, zero_hour.path().to_path_buf(), &[]);
    assert!(!state.client_installed(&paths));
    state.game = Game::Generals;
    assert!(!state.client_installed(&paths));
    let client = paths.local_root().join("generals").join("live");
    fs::create_dir_all(&client).unwrap();
    fs::write(client.join(Game::Generals.client_exe()), "inert").unwrap();
    state.generals_dir = scratch.path().join("retail");
    assert!(state.client_installed(&paths));
}

#[test]
fn the_baseline_version_may_carry_a_name_and_an_extension() {
    for value in [
        "2026.11.0",
        "genonline_zerohour@2026.11.0",
        "x@2026.11.0.gpk",
    ] {
        assert_eq!(baseline_version(value), "2026.11.0", "{value}");
    }
}

#[test]
fn play_without_the_game_executable_reports_it() {
    let game = game();
    let scratch = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(scratch.path());
    let state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
    assert!(matches!(
        state.plan_route(&paths, &[], false, true),
        Err(LaunchError::ExecutableMissing(name)) if name == Game::ZeroHour.client_exe()
    ));
}

#[test]
fn play_respects_eac_settings_and_restart_marker() {
    let game = game();
    let scratch = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(scratch.path());
    let client = paths.local_root().join("zerohour").join("live");
    fs::create_dir_all(&client).unwrap();
    fs::write(client.join(Game::ZeroHour.client_exe()), "x").unwrap();
    let protected = protected_program(&client);
    let state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
    // No chosen anti-cheat: the plain client.
    assert_eq!(
        state.plan_route(&paths, &[], false, true).unwrap().exe_name,
        Game::ZeroHour.client_exe()
    );
    crate::settings::client::save_client_anticheat(&paths.client_json(), "easyanticheat").unwrap();
    assert_eq!(
        state.plan_route(&paths, &[], false, true).unwrap().exe_name,
        protected
    );
    assert_eq!(
        state.plan_route(&paths, &[], true, true).unwrap().exe_name,
        Game::ZeroHour.client_exe()
    );
    // A restart marker written during the current boot blocks EAC play.
    restart::mark_required(
        &paths.pending_restart(),
        "Easy Anti-Cheat",
        chrono::Utc::now(),
        restart::uptime_millis(),
    )
    .unwrap();
    assert!(matches!(
        state.plan_route(&paths, &[], false, true),
        Err(LaunchError::RestartRequired(_))
    ));
}

/// The program this system starts for a protected Zero Hour, written into `client`, or the plain
/// client where Easy Anti-Cheat has no protected start.
fn protected_program(client: &Path) -> String {
    let Some(start) = profile::Active::anticheat_runtime().protected_start(Game::ZeroHour) else {
        return Game::ZeroHour.client_exe();
    };
    let path = client.join(&start.program);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "x").unwrap();
    start.program.to_string_lossy().into_owned()
}

/// A game folder with a client in `live` whose baseline pack is in place, and a custom folder
/// with two packs and a loose folder.
fn profile_fixture() -> (tempfile::TempDir, AppPaths, LauncherState, PathBuf, PathBuf) {
    let game = game();
    let scratch = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(scratch.path());
    let root = paths.local_root().join("zerohour");
    let client = root.join("live");
    fs::create_dir_all(client.join("data")).unwrap();
    fs::write(client.join(Game::ZeroHour.client_exe()), "inert").unwrap();
    fs::write(
        client.join("data").join("genonline_zerohour@2026.11.0.gpk"),
        "baseline",
    )
    .unwrap();
    let custom = root.join("custom");
    fs::create_dir_all(custom.join("loose~maps")).unwrap();
    fs::write(custom.join("look.gpk"), "look").unwrap();
    fs::write(custom.join("units.gpk"), "units").unwrap();
    fs::write(custom.join("loose~maps").join("a.map"), "map").unwrap();
    let state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
    (scratch, paths, state, client, custom)
}

fn json_list(paths: &AppPaths, path: &[&str]) -> Vec<String> {
    let text = fs::read_to_string(paths.client_json()).unwrap();
    let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
    for key in path {
        value = value[key].take();
    }
    value
        .as_array()
        .map(|list| {
            list.iter()
                .map(|item| item.as_str().unwrap().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// The names, sizes and contents of everything below `folder`.
fn snapshot(folder: &Path) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                found.push((path.display().to_string(), fs::read(&path).unwrap()));
            }
        }
    }
    found.sort();
    found
}

#[test]
fn play_with_the_unmodded_profile_lists_only_the_default_packs() {
    let (_scratch, paths, state, client, custom) = profile_fixture();
    let before = snapshot(&custom);
    let resolved = state.apply_profile(&paths, &client, "2026.11.0").unwrap();
    assert!(!resolved.profile.is_modded());
    assert_eq!(resolved.profile.id, profiles::UNMODDED_ID);
    assert_eq!(
        json_list(&paths, &["data", "include"]),
        [client
            .join("data")
            .join("genonline_zerohour@2026.11.0.gpk")
            .display()
            .to_string()]
    );
    assert!(json_list(&paths, &["data", "exclude"]).is_empty());
    assert_eq!(snapshot(&custom), before, "nothing in custom changed");
}

#[test]
fn play_with_a_two_entry_profile_lists_its_entries_first_in_order() {
    let (_scratch, paths, mut state, client, custom) = profile_fixture();
    let mut all = state.profiles();
    all.upsert(profiles::Profile {
        id: "mine".into(),
        name: "Mine".into(),
        entries: vec!["units.gpk".into(), "look.gpk".into()],
        exclude: vec!["Data\\INI\\Object\\*.ini".into()],
        ..profiles::Profile::default()
    })
    .unwrap();
    profiles::write(&mut state.launcher, Game::ZeroHour, &all);
    state.launcher.save(&paths.launcher_json()).unwrap();
    state.set_active_profile(&paths, "mine").unwrap();
    let before = snapshot(&custom);
    let resolved = state.apply_profile(&paths, &client, "2026.11.0").unwrap();
    assert!(
        resolved.profile.is_modded(),
        "a session with entries is modded"
    );
    assert!(resolved.missing.is_empty());
    assert_eq!(
        json_list(&paths, &["data", "include"]),
        [
            custom.join("units.gpk").display().to_string(),
            custom.join("look.gpk").display().to_string(),
            client
                .join("data")
                .join("genonline_zerohour@2026.11.0.gpk")
                .display()
                .to_string(),
        ]
    );
    assert_eq!(
        json_list(&paths, &["data", "exclude"]),
        ["Data\\INI\\Object\\*.ini"]
    );
    assert_eq!(snapshot(&custom), before, "nothing in custom changed");
    // The choice is saved in the launcher settings and read again at the next start.
    let reread = LauncherState::load(&paths, state.game_dir.clone(), &[]);
    assert_eq!(reread.profiles().active, "mine");
    // Back to the unmodded game: the lists are the defaults again.
    state
        .set_active_profile(&paths, profiles::UNMODDED_ID)
        .unwrap();
    state.apply_profile(&paths, &client, "2026.11.0").unwrap();
    assert_eq!(json_list(&paths, &["data", "include"]).len(), 1);
    assert!(json_list(&paths, &["data", "exclude"]).is_empty());
    assert!(state.set_active_profile(&paths, "nope").is_err());
    assert_eq!(snapshot(&custom), before);
}

/// The Workbench add-ons of the active profile load after its `custom\` entries and before the
/// default packs, in the profile's order. Another profile's add-ons, an add-on that is not
/// downloaded and the unmodded profile add nothing.
#[test]
fn play_lists_the_profile_add_ons_after_its_entries_in_order() {
    let (_scratch, paths, mut state, client, custom) = profile_fixture();
    let game_folder = client.parent().unwrap().to_path_buf();
    let archive = |name: &str| {
        let path = crate::game::datapacks::pack_archive(
            &game_folder,
            &crate::game::datapacks::PackName {
                name: name.into(),
                version: "1.0".into(),
            },
        );
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, name).unwrap();
        path.display().to_string()
    };
    let (icons, bar, other) = (archive("icons"), archive("bar"), archive("other"));
    let mut mine = profiles::Profile {
        id: "mine".into(),
        name: "Mine".into(),
        entries: vec!["look.gpk".into()],
        ..profiles::Profile::default()
    };
    for addon in ["icons", "not_downloaded", "bar"] {
        mine.set_addon(addon, true);
    }
    mine.move_addon("bar", true);
    let mut theirs = profiles::Profile {
        id: "theirs".into(),
        name: "Theirs".into(),
        ..profiles::Profile::default()
    };
    theirs.set_addon("other", true);
    let mut all = state.profiles();
    all.upsert(mine).unwrap();
    all.upsert(theirs).unwrap();
    all.set_active("mine").unwrap();
    profiles::write(&mut state.launcher, Game::ZeroHour, &all);
    let baseline = client
        .join("data")
        .join("genonline_zerohour@2026.11.0.gpk")
        .display()
        .to_string();
    state.apply_profile(&paths, &client, "2026.11.0").unwrap();
    assert_eq!(
        json_list(&paths, &["data", "include"]),
        [
            custom.join("look.gpk").display().to_string(),
            icons.clone(),
            bar.clone(),
            baseline.clone(),
        ]
    );
    assert!(!json_list(&paths, &["data", "include"]).contains(&other));
    // The unmodded profile loads no add-on, whatever the others hold.
    all.set_active(profiles::UNMODDED_ID).unwrap();
    profiles::write(&mut state.launcher, Game::ZeroHour, &all);
    state.apply_profile(&paths, &client, "2026.11.0").unwrap();
    assert_eq!(json_list(&paths, &["data", "include"]), [baseline]);
}

/// Catalog items load after the `custom\` entries: add-ons and patches, then mods, then the
/// Workbench add-ons and the default packs. Writing `data.include` again removes nothing of
/// `mods\`.
#[test]
fn play_lists_catalog_items_after_the_entries_and_keeps_mods() {
    use crate::content::catalog::{Kind, installed::tests};
    let (_scratch, paths, mut state, client, custom) = profile_fixture();
    let game_folder = client.parent().unwrap().to_path_buf();
    let rotr = tests::item(Kind::Mod, "Rise Of The Reds", "1.87");
    let hud = tests::item(Kind::Addon, "HUD", "1");
    let rotr_folder = tests::place(&game_folder, &rotr);
    let hud_folder = tests::place(&game_folder, &hud);
    let addon = crate::game::datapacks::pack_archive(
        &game_folder,
        &crate::game::datapacks::PackName {
            name: "icons".into(),
            version: "1.0".into(),
        },
    );
    fs::create_dir_all(addon.parent().unwrap()).unwrap();
    fs::write(&addon, "icons").unwrap();
    let mut mine = profiles::Profile {
        id: "mine".into(),
        name: "Mine".into(),
        entries: vec!["look.gpk".into()],
        ..profiles::Profile::default()
    };
    mine.set_addon("icons", true);
    mine.set_catalog(&rotr.id(), true, true);
    mine.set_catalog(&hud.id(), true, false);
    mine.set_catalog("gone@1", true, false);
    let mut all = state.profiles();
    all.upsert(mine).unwrap();
    all.set_active("mine").unwrap();
    profiles::write(&mut state.launcher, Game::ZeroHour, &all);
    for _ in 0..2 {
        let resolved = state.apply_profile(&paths, &client, "2026.11.0").unwrap();
        assert_eq!(resolved.missing, ["gone@1"]);
        assert_eq!(
            json_list(&paths, &["data", "include"]),
            [
                custom.join("look.gpk").display().to_string(),
                hud_folder.display().to_string(),
                rotr_folder.display().to_string(),
                addon.display().to_string(),
                client
                    .join("data")
                    .join("genonline_zerohour@2026.11.0.gpk")
                    .display()
                    .to_string(),
            ]
        );
    }
    assert!(!state.community_patch_wanted(), "a total conversion");
    assert!(state.loads_custom_mods(&paths));
    // Without the catalog items, the next Play leaves their folders where they are.
    all.edit_active(|profile| profile.catalog.clear()).unwrap();
    profiles::write(&mut state.launcher, Game::ZeroHour, &all);
    state.apply_profile(&paths, &client, "2026.11.0").unwrap();
    state.apply_profile(&paths, &client, "2026.11.0").unwrap();
    assert!(rotr_folder.join("a.big").exists() && hud_folder.join("a.big").exists());
}

#[test]
fn an_entry_that_is_gone_is_skipped_and_named() {
    let (_scratch, paths, mut state, client, custom) = profile_fixture();
    let mut all = state.profiles();
    all.upsert(profiles::Profile {
        id: "mine".into(),
        name: "Mine".into(),
        entries: vec!["look.gpk".into(), "removed.gpk".into(), "loose~maps".into()],
        ..profiles::Profile::default()
    })
    .unwrap();
    all.set_active("mine").unwrap();
    profiles::write(&mut state.launcher, Game::ZeroHour, &all);
    let resolved = state.apply_profile(&paths, &client, "2026.11.0").unwrap();
    assert_eq!(resolved.missing, ["removed.gpk"]);
    let include = json_list(&paths, &["data", "include"]);
    assert_eq!(include.len(), 3, "the two that exist and the baseline");
    assert_eq!(include[0], custom.join("look.gpk").display().to_string());
    assert_eq!(include[1], custom.join("loose~maps").display().to_string());
    assert!(
        !custom.join("removed.gpk").exists(),
        "nothing is made for it"
    );
}

/// The home notes your own mods only while the active profile loads one that is there.
#[test]
fn the_home_knows_when_play_loads_your_own_mods() {
    let (_scratch, paths, mut state, _client, custom) = profile_fixture();
    assert!(!state.loads_custom_mods(&paths), "the standard profile");
    let mut all = state.profiles();
    all.create_from_active("Mine");
    all.edit_active(|profile| profile.set_entry("gone.big", true))
        .unwrap();
    profiles::write(&mut state.launcher, Game::ZeroHour, &all);
    assert!(!state.loads_custom_mods(&paths), "only a missing entry");
    all.edit_active(|profile| profile.set_entry("look.gpk", true))
        .unwrap();
    profiles::write(&mut state.launcher, Game::ZeroHour, &all);
    assert!(state.loads_custom_mods(&paths));
    fs::remove_file(custom.join("look.gpk")).unwrap();
    assert!(!state.loads_custom_mods(&paths), "the entry is gone");
}

#[test]
fn play_without_the_baseline_writes_nothing() {
    let (_scratch, paths, state, client, _custom) = profile_fixture();
    assert!(state.apply_profile(&paths, &client, "2026.12.0").is_none());
    assert!(!paths.client_json().exists());
}

/// The community patch is on by default on both channels, the player can turn it off, and then
/// `data.include` leaves it out and Play asks for nothing. Generals has no patch.
#[test]
fn the_community_patch_is_on_by_default_and_can_be_turned_off() {
    let (_scratch, paths, mut state, client, _custom) = profile_fixture();
    let updater = UpdaterSettings::load_validated().unwrap();
    let pack = crate::game::datapacks::pack_archive(
        client.parent().unwrap(),
        &crate::game::datapacks::PackName {
            name: crate::game::datapacks::COMMUNITY_PATCH.to_owned(),
            version: "1.0.1".to_owned(),
        },
    );
    fs::create_dir_all(pack.parent().unwrap()).unwrap();
    fs::write(&pack, "patch").unwrap();
    let listed = |state: &LauncherState| {
        state.apply_profile(&paths, &client, "2026.11.0").unwrap();
        json_list(&paths, &["data", "include"])
            .iter()
            .any(|entry| entry.contains("community_patch"))
    };

    // The standard profile always loads the patch.
    for test in [false, true] {
        state.set_use_test_client(&paths, test).unwrap();
        assert!(state.community_patch_wanted(), "test channel {test}");
        assert_eq!(state.patch_request(&paths, &updater).is_some(), !test);
        assert!(listed(&state));
    }

    // A player profile that leaves the patch out fetches and lists nothing, and its pack stays.
    state
        .update_profiles(&paths, |all| {
            all.create_from_active("Vanilla");
            Ok(())
        })
        .unwrap();
    let set = |state: &mut LauncherState, on: bool| {
        state
            .update_profiles(&paths, |all| {
                all.edit_active(|profile| profile.set_community_patch(on))
            })
            .unwrap();
    };
    for test in [false, true] {
        state.set_use_test_client(&paths, test).unwrap();
        set(&mut state, false);
        assert!(!state.community_patch_wanted());
        assert!(
            state.patch_request(&paths, &updater).is_none(),
            "nothing is fetched"
        );
        assert!(!listed(&state));
        set(&mut state, true);
        assert!(listed(&state));
    }

    state.game = crate::game::detect::Game::Generals;
    assert!(!state.community_patch_wanted());
    assert!(state.patch_request(&paths, &updater).is_none());
}

/// A Repair reinstalls the client without the community patch the player turned off, and leaves
/// the playset's choice and its `data.include` as they were.
#[test]
fn a_repair_with_the_patch_turned_off_leaves_it_off() {
    let (_scratch, paths, mut state, client, _custom) = profile_fixture();
    let updater = UpdaterSettings::load_validated().unwrap();
    let folder = client.parent().unwrap().to_path_buf();
    let (game, channel) = (state.game, state.delivery_channel());
    assert!(
        state
            .install_patch_request(&paths, &updater, game, channel, folder.clone())
            .is_some()
    );
    state
        .update_profiles(&paths, |all| {
            all.create_from_active("Vanilla");
            Ok(())
        })
        .unwrap();
    state
        .update_profiles(&paths, |all| {
            all.edit_active(|profile| profile.set_community_patch(false))
        })
        .unwrap();
    state.apply_profile(&paths, &client, "2026.11.0").unwrap();
    let include = json_list(&paths, &["data", "include"]);
    assert!(
        state
            .install_patch_request(&paths, &updater, game, channel, folder.clone())
            .is_none()
    );
    assert!(!state.community_patch_wanted());
    assert_eq!(json_list(&paths, &["data", "include"]), include);
    // Another channel's install never brings the rail's patch.
    let other = match channel {
        Channel::Live => Channel::Test,
        Channel::Test => Channel::Live,
    };
    state
        .update_profiles(&paths, |all| {
            all.edit_active(|profile| profile.set_community_patch(true))
        })
        .unwrap();
    assert!(
        state
            .install_patch_request(&paths, &updater, game, other, folder)
            .is_none()
    );
}

#[test]
fn a_test_channel_without_a_pointer_offers_and_plays_nothing() {
    let zero_hour = game();
    let scratch = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(scratch.path());
    let mut state = LauncherState::load(&paths, zero_hour.path().to_path_buf(), &[]);
    state.delivery = true;
    state.set_use_test_client(&paths, true).unwrap();
    let client = paths.local_root().join("zerohour").join("test");
    fs::create_dir_all(&client).unwrap();
    fs::write(client.join(Game::ZeroHour.client_exe()), "inert").unwrap();
    assert!(state.test_channel_offered() && state.client_installed(&paths));

    // The installed client stays unplayed while no pointer exists.
    state.test_off = vec![Game::ZeroHour];
    assert!(!state.test_channel_offered());
    assert!(!state.client_installed(&paths) && !state.can_install_client(&paths));
    assert!(state.nothing_offered(&paths));
    assert_eq!(state.new_client_folder(&paths), None);

    // Another game keeps its test channel.
    state.game = Game::Generals;
    assert!(state.test_channel_offered());
}

#[test]
fn a_repair_targets_only_the_client_of_the_rail_game_and_channel() {
    let zero_hour = game();
    let generals = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(scratch.path());
    let mut state = LauncherState::load(&paths, zero_hour.path().to_path_buf(), &[]);
    // Without delivery there is nothing to install from.
    assert_eq!(state.repair_target(), None);

    state.delivery = true;
    state.new_on_live = vec![Game::ZeroHour];
    assert_eq!(state.repair_target(), Some((Game::ZeroHour, Channel::Live)));
    // The other game's clients are left alone, and a live channel without the new client has
    // nothing to repair.
    state.game = Game::Generals;
    state.generals_dir = generals.path().to_path_buf();
    assert_eq!(state.repair_target(), None);
    state.new_on_live = vec![Game::ZeroHour, Game::Generals];
    assert_eq!(state.repair_target(), Some((Game::Generals, Channel::Live)));
    // A Generals client needs its folder first.
    state.generals_dir = PathBuf::new();
    assert_eq!(state.repair_target(), None);
}
