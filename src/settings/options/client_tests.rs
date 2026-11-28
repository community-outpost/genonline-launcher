//! The page edits the file of the client that Play starts: settings.json for the legacy client,
//! settings.client.json for the new one, and in both cases only the keys it manages.

use super::*;
use std::fs;

fn facts() -> DisplayFacts {
    DisplayFacts {
        native: (1920, 1080),
        supported: vec![(1920, 1080), (1600, 900)],
    }
}

fn launch() -> Launch {
    Launch {
        windowed: false,
        width: 1920,
        height: 1080,
    }
}

struct Sandbox {
    dir: tempfile::TempDir,
    files: Files,
}

/// A sandbox whose page shows settings.client.json (`client`) or settings.json (not). Either way
/// it writes both files and the Options.ini of two games.
fn sandbox(client: bool) -> Sandbox {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("generals")).unwrap();
    let files = Files {
        settings_json: dir.path().join("settings.json"),
        write_settings_json: true,
        client_json: Some(dir.path().join("settings.client.json")),
        read_client: client,
        launcher_json: dir.path().join("launcher.json"),
        options_ini: dir.path().join("Options.ini"),
        other_options_ini: vec![dir.path().join("generals").join("Options.ini")],
    };
    Sandbox { dir, files }
}

fn client_path(sandbox: &Sandbox) -> PathBuf {
    sandbox.dir.path().join("settings.client.json")
}

fn load(sandbox: &Sandbox) -> OptionsModel {
    let (model, problems) = load_from_files(&sandbox.files, launch(), &facts());
    assert!(problems.is_empty(), "{problems:?}");
    model
}

/// The file in compact form, key order kept.
fn compact(path: &std::path::Path) -> String {
    let value: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    serde_json::to_string(&value).unwrap()
}

const CLIENT_FILE: &str = r#"{
  "schema_version": 1,
  "camera": { "min_height": 120, "rotate_factor": 1.5, "max_height_only_when_lobby_host": 400 },
  "observer": { "stats_font_size": 12, "notification_special_power_usage": false },
  "ui": { "style": "overhaul" },
  "chat": { "duration_seconds_until_fade_out": 45 },
  "social": { "presence_status": "idle", "notification_friend_goes_offline_menus": false },
  "network": { "server": { "mode": "custom", "address": "https://example.test" } },
  "plugins": [{ "name": "genonline_eos", "anticheat": true }],
  "maps": { "favourites": ["a", "b"] },
  "unknown_section": { "keep": true }
}"#;

#[test]
fn the_new_client_page_reads_its_own_file_and_ignores_settings_json() {
    let sandbox = sandbox(true);
    fs::write(client_path(&sandbox), CLIENT_FILE).unwrap();
    // The legacy file says something else, and must not matter.
    fs::write(
        &sandbox.files.settings_json,
        r#"{"camera":{"min_height":999},"chat":{"duration_seconds_until_fade_out":5}}"#,
    )
    .unwrap();
    let model = load(&sandbox);
    assert_eq!(model.text(Id::MinCameraHeight), "120");
    assert_eq!(model.text(Id::MaxCameraHeight), "400");
    assert_eq!(model.text(Id::ChatDuration), "45");
    assert!(!model.check(Id::FriendOfflineInMenus));
    assert!(model.check(Id::FriendOnlineInMenus));
    // The observer settings come from the client file, not from Options.ini.
    assert_eq!(model.text(Id::ObserverStatsFontSize), "12");
    assert!(!model.check(Id::ObserverPowerUsage));
    assert_eq!(model.text(Id::ObserverNotificationFontSize), "10");
    assert!(!model.has_unsaved_changes());
}

#[test]
fn the_legacy_page_shows_settings_json_and_still_writes_both_files() {
    let sandbox = sandbox(false);
    fs::write(
        &sandbox.files.settings_json,
        r#"{"camera":{"min_height":130},"custom":{"keep":1}}"#,
    )
    .unwrap();
    let mut model = load(&sandbox);
    assert_eq!(model.text(Id::MinCameraHeight), "130");
    model.set_text(Id::MinCameraHeight, "140");
    model.apply(&sandbox.files, None).unwrap();
    let saved = GameSettingsFile::load_or_default(&sandbox.files.settings_json).unwrap();
    assert_eq!(saved.camera.min_height as i32, 140);
    assert!(saved.extra.contains_key("custom"));
    let client: serde_json::Value =
        serde_json::from_slice(&fs::read(client_path(&sandbox)).unwrap()).unwrap();
    assert_eq!(client["camera"]["min_height"], 140);
}

#[test]
fn apply_writes_only_the_managed_keys_of_the_client_file() {
    let sandbox = sandbox(true);
    fs::write(client_path(&sandbox), CLIENT_FILE).unwrap();
    let mut model = load(&sandbox);
    model.set_text(Id::MinCameraHeight, "150");
    model.set_text(Id::ChatDuration, "20");
    model.set_check(Id::LimitFramerate, false);
    model.set_text(Id::FpsLimit, "144");
    model.set_check(Id::FriendOnlineInGame, false);
    model.set_text(Id::ObserverStatsFontSize, "99");
    model.set_check(Id::ObserverMilestones, false);
    model.apply(&sandbox.files, Some((2, true))).unwrap();

    let after: serde_json::Value =
        serde_json::from_slice(&fs::read(client_path(&sandbox)).unwrap()).unwrap();
    assert_eq!(after["camera"]["min_height"], 150);
    assert_eq!(after["chat"]["duration_seconds_until_fade_out"], 20);
    assert_eq!(after["render"]["limit_framerate"], false);
    assert_eq!(after["render"]["fps_limit"], 144);
    assert_eq!(
        after["social"]["notification_friend_comes_online_gameplay"],
        false
    );
    assert_eq!(
        after["observer"]["stats_font_size"], 15,
        "the page clamps like the game"
    );
    assert_eq!(after["observer"]["notification_milestone"], false);
    // Keys the page does not manage are exactly as they were, in the same place.
    for (pointer, expected) in [
        ("/camera/rotate_factor", serde_json::json!(1.5)),
        ("/ui/style", serde_json::json!("overhaul")),
        ("/social/presence_status", serde_json::json!("idle")),
        (
            "/network/server/address",
            serde_json::json!("https://example.test"),
        ),
        ("/plugins/0/anticheat", serde_json::json!(true)),
        ("/maps/favourites", serde_json::json!(["a", "b"])),
        ("/unknown_section/keep", serde_json::json!(true)),
        ("/schema_version", serde_json::json!(1)),
    ] {
        assert_eq!(after.pointer(pointer), Some(&expected), "{pointer}");
    }
    let order: Vec<_> = after.as_object().unwrap().keys().cloned().collect();
    assert_eq!(
        order[..9],
        [
            "schema_version",
            "camera",
            "observer",
            "ui",
            "chat",
            "social",
            "network",
            "plugins",
            "maps"
        ]
    );
    // The legacy file gets the same values, and the legacy only keys are not invented in the new
    // client file.
    let legacy = GameSettingsFile::load_or_default(&sandbox.files.settings_json).unwrap();
    assert_eq!(
        (
            legacy.camera.min_height as i32,
            legacy.render.fps_limit,
            legacy.chat.duration_seconds_until_fade_out
        ),
        (150, 144, 20)
    );
    assert!(!legacy.social.notification_friend_comes_online_gameplay);
    assert!(after.pointer("/camera/move_speed_ratio").is_none());
    assert!(after.pointer("/network/http_version").is_none());
    // Reading it back gives the saved page.
    let reloaded = load(&sandbox);
    for (id, text) in [
        (Id::MinCameraHeight, "150"),
        (Id::ChatDuration, "20"),
        (Id::FpsLimit, "144"),
        (Id::ObserverStatsFontSize, "15"),
    ] {
        assert_eq!(reloaded.text(id), text, "{}", id.name());
    }
    assert!(!reloaded.check(Id::LimitFramerate) && !reloaded.check(Id::ObserverMilestones));
}

#[test]
fn a_missing_client_file_is_created_with_the_schema_version() {
    let sandbox = sandbox(true);
    let mut model = load(&sandbox);
    model.set_text(Id::FpsLimit, "90");
    model.apply(&sandbox.files, None).unwrap();
    let after: serde_json::Value =
        serde_json::from_slice(&fs::read(client_path(&sandbox)).unwrap()).unwrap();
    assert_eq!(after["schema_version"], 1);
    assert_eq!(after["render"]["fps_limit"], 90);
    let legacy = GameSettingsFile::load_or_default(&sandbox.files.settings_json).unwrap();
    assert_eq!(legacy.render.fps_limit, 90);
}

#[test]
fn a_damaged_client_file_is_set_aside_and_a_newer_one_is_left_alone() {
    let sandbox = sandbox(true);
    fs::write(client_path(&sandbox), "{not json").unwrap();
    let mut model = OptionsModel::load(
        Some(&GameSettingsFile::default()),
        &IniDocument::parse("").values(),
        launch(),
        &facts(),
    );
    model.set_text(Id::FpsLimit, "75");
    model.apply(&sandbox.files, None).unwrap();
    assert_eq!(
        fs::read_to_string(client::backup_path(&client_path(&sandbox))).unwrap(),
        "{not json"
    );
    assert!(compact(&client_path(&sandbox)).contains(r#""fps_limit":75"#));

    let newer = r#"{"schema_version":2,"render":{"fps_limit":30}}"#;
    fs::write(client_path(&sandbox), newer).unwrap();
    model.set_text(Id::FpsLimit, "80");
    let result = model.apply(&sandbox.files, None);
    assert!(matches!(result, Err(ApplyError::Client(_))));
    assert_eq!(fs::read_to_string(client_path(&sandbox)).unwrap(), newer);
}

#[test]
fn every_installed_games_options_ini_gets_the_same_keys_and_keeps_its_other_lines() {
    let sandbox = sandbox(true);
    let other = &sandbox.files.other_options_ini[0];
    fs::write(
        &sandbox.files.options_ini,
        "; Zero Hour\r\nCustomZh = keep\r\nMusicVolume = 10\r\n",
    )
    .unwrap();
    fs::write(
        other,
        "; Generals\r\nCustomGen = keep\r\nMusicVolume = 20\r\n",
    )
    .unwrap();
    let mut model = load(&sandbox);
    model.set_text(Id::MusicVolume, "33");
    model.set_text(Id::Gamma, "60");
    model.apply(&sandbox.files, None).unwrap();
    for (path, custom, comment) in [
        (&sandbox.files.options_ini, "CustomZh = keep", "; Zero Hour"),
        (other, "CustomGen = keep", "; Generals"),
    ] {
        let text = fs::read_to_string(path).unwrap();
        assert!(text.starts_with(comment) && text.contains(custom), "{text}");
        let values = IniDocument::parse(&text).values();
        assert_eq!(values.get("MusicVolume"), Some("33"));
        assert_eq!(values.get("Gamma"), Some("60"));
        assert!(
            text.contains("\r\n") && !text.replace("\r\n", "").contains('\n'),
            "line endings kept"
        );
    }
}

#[test]
fn an_unreadable_legacy_file_does_not_block_saving_the_new_client_settings() {
    let sandbox = sandbox(true);
    fs::write(&sandbox.files.settings_json, "{not json").unwrap();
    let mut model = load(&sandbox);
    model.set_text(Id::FpsLimit, "100");
    model.apply(&sandbox.files, None).unwrap();
    assert_eq!(
        GameSettingsFile::load_or_default(&sandbox.files.settings_json)
            .unwrap()
            .render
            .fps_limit,
        100
    );
    assert!(compact(&client_path(&sandbox)).contains(r#""fps_limit":100"#));
}

/// Only our client installed: its settings.client.json is written, the legacy settings.json is
/// neither read nor written, so an unreadable one does not stop the save either.
#[test]
fn apply_writes_only_the_file_of_the_installed_client() {
    let mut ours_only = sandbox(true);
    ours_only.files.write_settings_json = false;
    fs::write(&ours_only.files.settings_json, "{not json").unwrap();
    let mut model = load(&ours_only);
    model.set_text(Id::ChatDuration, "45");
    model.apply(&ours_only.files, None).unwrap();
    assert_eq!(
        fs::read_to_string(&ours_only.files.settings_json).unwrap(),
        "{not json"
    );
    assert!(compact(&client_path(&ours_only)).contains(r#""duration_seconds_until_fade_out":45"#));

    // Only the legacy client installed: settings.client.json is not created.
    let mut legacy_only = sandbox(false);
    legacy_only.files.client_json = None;
    let mut model = load(&legacy_only);
    model.set_text(Id::ChatDuration, "45");
    model.apply(&legacy_only.files, None).unwrap();
    assert!(!client_path(&legacy_only).exists());
    let legacy = GameSettingsFile::load_or_default(&legacy_only.files.settings_json).unwrap();
    assert_eq!(legacy.chat.duration_seconds_until_fade_out, 45);
}

/// Apply writes only keys whose value changed: a file that already holds the page's values is
/// left byte for byte, whatever its formatting (and 310.0 is the same number as 310).
#[test]
fn an_apply_without_changes_rewrites_neither_client_file() {
    let sandbox = sandbox(true);
    let mut model = load(&sandbox);
    model.apply(&sandbox.files, None).unwrap();
    // The files as the game might format them, holding the same values.
    let client: serde_json::Value =
        serde_json::from_slice(&fs::read(client_path(&sandbox)).unwrap()).unwrap();
    let mut client_text = serde_json::to_string(&client).unwrap();
    client_text = client_text.replace(
        r#""max_height_only_when_lobby_host":310"#,
        r#""max_height_only_when_lobby_host":310.0"#,
    );
    assert!(client_text.contains("310.0"));
    fs::write(client_path(&sandbox), &client_text).unwrap();
    let legacy = GameSettingsFile::load_or_default(&sandbox.files.settings_json).unwrap();
    let legacy_text = serde_json::to_string(&legacy).unwrap();
    fs::write(&sandbox.files.settings_json, &legacy_text).unwrap();

    let mut model = load(&sandbox);
    model.apply(&sandbox.files, None).unwrap();
    assert_eq!(
        fs::read_to_string(client_path(&sandbox)).unwrap(),
        client_text
    );
    assert_eq!(
        fs::read_to_string(&sandbox.files.settings_json).unwrap(),
        legacy_text
    );

    // One change writes that key and keeps the rest of the file.
    model.set_text(Id::MinCameraHeight, "120");
    model.apply(&sandbox.files, None).unwrap();
    let after = compact(&client_path(&sandbox));
    assert!(after.contains(r#""min_height":120"#), "{after}");
    assert!(
        after.contains(r#""max_height_only_when_lobby_host":310.0"#),
        "{after}"
    );
}

#[test]
fn the_chat_filter_level_is_read_from_and_saved_to_the_client_file() {
    let sandbox = sandbox(true);
    assert_eq!(load(&sandbox).text(Id::ChatFilter), "standard");
    fs::write(
        client_path(&sandbox),
        r#"{"schema_version":1,"chat":{"filter_level":"strict"}}"#,
    )
    .unwrap();
    let mut model = load(&sandbox);
    assert_eq!(model.choice_index(Id::ChatFilter), 3);
    model.set_choice(Id::ChatFilter, 1);
    assert!(model.page_changed(Page::Social));
    model.apply(&sandbox.files, None).unwrap();
    let after: serde_json::Value =
        serde_json::from_slice(&fs::read(client_path(&sandbox)).unwrap()).unwrap();
    assert_eq!(after["chat"]["filter_level"], "extreme");

    fs::write(
        client_path(&sandbox),
        r#"{"schema_version":1,"chat":{"filter_level":"loud"}}"#,
    )
    .unwrap();
    assert_eq!(load(&sandbox).text(Id::ChatFilter), "standard");
}

/// The legacy client has no chat filter, so its page still shows the level of the new client
/// and an apply does not reset it.
#[test]
fn the_legacy_page_keeps_the_chat_filter_level_of_the_client_file() {
    let sandbox = sandbox(false);
    fs::write(
        client_path(&sandbox),
        r#"{"schema_version":1,"chat":{"filter_level":"off"}}"#,
    )
    .unwrap();
    let mut model = load(&sandbox);
    assert_eq!(model.choice_index(Id::ChatFilter), 0);
    model.set_text(Id::MinCameraHeight, "120");
    model.apply(&sandbox.files, None).unwrap();
    let after: serde_json::Value =
        serde_json::from_slice(&fs::read(client_path(&sandbox)).unwrap()).unwrap();
    assert_eq!(after["chat"]["filter_level"], "off");
}
