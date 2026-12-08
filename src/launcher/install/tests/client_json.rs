use super::fakes::*;
use super::upgrade::*;
use crate::settings::client;
use crate::{
    launcher::{app_state::AntiCheat, install::*},
    platform::shortcut::Place,
};
use std::{fs, path::PathBuf};

fn client_plugins(fx: &Fixture) -> serde_json::Value {
    let bytes = fs::read(fx.paths.client_json()).unwrap();
    serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["plugins"].clone()
}

/// EOS P2P: Easy Anti-Cheat always enables the transport, whatever the switch says.
#[test]
fn the_install_writes_the_anticheat_and_eos_p2p_into_client_json() {
    for (anticheat, switch, plugins) in [
        (
            AntiCheat::GeneralsOnline,
            true,
            serde_json::json!([{"name": "genonline_eos", "transport": true}]),
        ),
        (AntiCheat::GeneralsOnline, false, serde_json::json!([])),
        (
            AntiCheat::Easy,
            false,
            serde_json::json!([
                {"name": "genonline_eos", "anticheat": true, "transport": true}
            ]),
        ),
    ] {
        let fx = fixture();
        let mut session = ready(&fx, anticheat, true);
        session.eos_p2p = switch;
        let (outcome, _) = install(&fx, &session, &FakeSystem::accepting());
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        assert_eq!(client_plugins(&fx), plugins, "{anticheat:?} {switch}");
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

fn client_json_before(fx: &Fixture, text: &str) -> PathBuf {
    let path = fx.paths.client_json();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    path
}

/// A damaged client.json never fails the install, and it is kept as client.json.bak.
#[test]
fn a_damaged_client_json_is_backed_up_and_the_install_finishes() {
    let fx = fixture();
    let path = client_json_before(&fx, r#"{"plugins":"genonline_eos"}"#);
    let mut session = ready(&fx, AntiCheat::GeneralsOnline, true);
    session.eos_p2p = false;
    let (outcome, _) = install(&fx, &session, &FakeSystem::accepting());
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    assert_eq!(client_plugins(&fx), serde_json::json!([]));
    assert_eq!(
        fs::read_to_string(client::backup_path(&path)).unwrap(),
        r#"{"plugins":"genonline_eos"}"#
    );
}

/// A newer game's client.json is left alone, and the install still finishes.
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
}

/// A rollback restores a damaged client.json and any older backup.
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
        let system = FakeSystem::accepting().with_shortcuts(links.path(), Some(Place::StartMenu));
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

/// An upgrade keeps the transport as the client left it, so only the anti-cheat is written.
#[test]
fn an_upgrade_writes_only_the_anticheat_into_client_json() {
    let fx = fixture();
    fs::create_dir_all(fx.paths.local_root()).unwrap();
    fs::write(
        fx.paths.client_json(),
        r#"{"schema_version": 1, "plugins": [{"name": "genonline_eos", "anticheat": true, "transport": true}]}"#,
    )
    .unwrap();
    let (outcome, _) = install(
        &fx,
        &upgrade(&fx, false, Some(AntiCheat::GeneralsOnline)),
        &FakeSystem::accepting(),
    );
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    assert_eq!(
        client_plugins(&fx),
        serde_json::json!([{"name": "genonline_eos", "transport": true}])
    );

    // No recorded choice: client.json gets only the crash report choice.
    let fx = fixture();
    let (outcome, _) = install(&fx, &upgrade(&fx, false, None), &FakeSystem::accepting());
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    let text = fs::read_to_string(fx.paths.client_json()).unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(json.get("plugins").is_none(), "{text}");
    assert_eq!(json["send_crash_reports"], true, "{text}");
}
