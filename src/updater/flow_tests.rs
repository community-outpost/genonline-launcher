//! End-to-end tests of the updater: a mock CDN serves a manifest and a generated package, the
//! launcher side prepares the update, and the helper runs in-process (no elevation) against a
//! fake game folder and Documents folder. Failure injection covers every file-system step of an
//! apply, both as an error (rollback) and as a killed process (recovery).

use super::{
    Cancel, Progress, Sources, UpdateClient, UpdateError,
    apply::{self, ApplyEnv, ApplyRequest, EacInstaller, Mode},
    client::Timing,
    extract,
    helper::{self, Elevator, HelperSystem},
    journal::{self, FaultPlan, Recovery},
    prepare, result,
    runtime::{self, RuntimeRunner},
    testkit::{Node, fake_runtime_pin, make_dir_link, snapshot},
    update_required,
};
use crate::{
    config::{GameRuntime, UpdaterSettings},
    inventory,
    paths::AppPaths,
    restart,
    testutil::{Reply, Server, zip_bytes},
    vcruntime::{self, RuntimeAction, RuntimeOutcome},
};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use url::Url;

const OLD_EXE: &[u8] = b"MZ old\x00111111\x00\x00Version:ProductTitle\x00";
const NEW_EXE: &[u8] = b"MZ new\x00240117\x00\x00Version:ProductTitle\x00";

fn settings() -> UpdaterSettings {
    UpdaterSettings::load_validated().unwrap()
}

struct Fixture {
    dir: tempfile::TempDir,
    game: PathBuf,
    docs: PathBuf,
    temp: PathBuf,
    /// The sandbox local root, where the helper writes its result.
    results: PathBuf,
}

fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

/// An installed older release with launcher-owned files, user files and files the delete
/// rules target.
fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let game = dir.path().join("Zero Hour");
    let docs = dir
        .path()
        .join("Documents")
        .join(apply::DOCUMENTS_DATA_NAME);
    let temp = dir.path().join("Temp");
    let results = AppPaths::with_data_dir(&dir.path().join("data"))
        .local_root()
        .to_path_buf();
    write(&game.join("Generals.exe"), b"generals");
    write(&game.join("W3DZH.big"), b"big");
    write(&game.join("GeneralsOnlineZH_60.exe"), OLD_EXE);
    write(&game.join(".generalsonline-version"), b"111111");
    // Delete rules.
    write(&game.join("dbghelp.dll"), b"dbg");
    // The old in-folder launcher of the Inno installer.
    write(&game.join("GeneralsOnlineZH.exe"), b"old launcher");
    write(&game.join("GeneralsOnlineGameData/stale.big"), b"stale");
    write(&game.join("MapCacheGO.ini"), b"cache");
    write(&docs.join("Maps/MapCacheGO.ini"), b"cache");
    // Owned by the previous release, gone from the new one.
    write(&game.join("old/gone.big"), b"gone");
    write(&docs.join("Maps/OldMap/old.map"), b"old map");
    // User files.
    write(&game.join("user.txt"), b"mine");
    write(&docs.join("Maps/MyMap/my.map"), b"my map");
    write(
        &docs.join("GeneralsOnlineData/settings.json"),
        b"{\n  \"plugins\": { \"anticheat\": \"goanticheat\" },\n  \"custom\": 1\n}",
    );
    let previous = vec![
        inventory::ManagedGameFile {
            root: "install".into(),
            path: "GeneralsOnlineZH_60.exe".into(),
        },
        inventory::ManagedGameFile {
            root: "install".into(),
            path: "old/gone.big".into(),
        },
        inventory::ManagedGameFile {
            root: "documents".into(),
            path: "Maps/OldMap/old.map".into(),
        },
    ];
    write(
        &inventory::inventory_path(&game),
        inventory::to_json(previous).as_bytes(),
    );
    Fixture {
        dir,
        game,
        docs,
        temp,
        results,
    }
}

fn package() -> Vec<u8> {
    zip_bytes(&[
        ("GeneralsOnlineZH_60.exe", NEW_EXE),
        ("Data/", b""),
        ("Data/INI/new.ini", b"ini"),
        ("GeneralsOnlineGameData/new.big", b"new big"),
        ("Maps/NewMap/new.map", b"new map"),
        ("EasyAntiCheat_EOS_Setup.exe", b"MZ setup"),
        ("GeneralsOnlineZH.exe", b"ignored"),
        ("EasyAntiCheat/Settings.json", b"eac"),
        ("EAC_LaunchGeneralsOnline.exe", b"eac launcher"),
    ])
}

/// Extracts `zip` into a staging folder below `updates` with a helper copy.
fn stage(fx: &Fixture, zip: &[u8]) -> PathBuf {
    let staging = fx.temp.join("genonline-240117-test");
    fs::create_dir_all(staging.join("helper")).unwrap();
    fs::write(staging.join("helper").join(helper::HELPER_EXE), b"helper").unwrap();
    let archive = staging.join("package.zip");
    fs::write(&archive, zip).unwrap();
    extract::extract_safely(&archive, &staging.join("payload"), &Cancel::new()).unwrap();
    fs::remove_file(archive).unwrap();
    staging
}

fn request(fx: &Fixture, staging: &Path, install_eac: bool) -> ApplyRequest {
    ApplyRequest {
        staging: staging.to_path_buf(),
        target: fx.game.clone(),
        documents: fx.docs.clone(),
        version: " 240117 ".into(),
        install_eac,
        install_eos: false,
        mode: Mode::Interactive,
    }
}

#[derive(Default)]
struct FakeEac {
    exit_code: i32,
    /// The signature check fails.
    unsigned: bool,
    calls: Mutex<Vec<(PathBuf, String)>>,
    verified: Mutex<Vec<PathBuf>>,
    /// Whether the setup could be opened for writing while it ran.
    writable_while_running: Mutex<Option<bool>>,
}

impl EacInstaller for FakeEac {
    fn verify(&self, _setup: &fs::File, path: &Path) -> Result<(), String> {
        self.verified.lock().unwrap().push(path.to_path_buf());
        if self.unsigned {
            Err(crate::eac::SETUP_NOT_VERIFIED.to_owned())
        } else {
            Ok(())
        }
    }

    fn install(&self, setup: &Path, product_id: &str, _working_dir: &Path) -> io::Result<i32> {
        *self.writable_while_running.lock().unwrap() =
            Some(fs::OpenOptions::new().write(true).open(setup).is_ok());
        self.calls
            .lock()
            .unwrap()
            .push((setup.to_path_buf(), product_id.to_owned()));
        Ok(self.exit_code)
    }
}

fn env<'a>(
    settings: &'a UpdaterSettings,
    eac: &'a FakeEac,
    faults: Option<Arc<FaultPlan>>,
) -> ApplyEnv<'a> {
    ApplyEnv {
        settings,
        eac,
        game_running: &|| false,
        control_bar_files: Vec::new(),
        restart_marker: None,
        faults,
    }
}

/// Both roots, keyed `game/...` and `docs/...`.
fn tree(fx: &Fixture) -> BTreeMap<String, Node> {
    let mut out = BTreeMap::new();
    for (prefix, root) in [("game", &fx.game), ("docs", &fx.docs)] {
        for (key, node) in snapshot(root) {
            out.insert(format!("{prefix}/{key}"), node);
        }
    }
    out
}

fn file(tree: &BTreeMap<String, Node>, key: &str) -> Option<Vec<u8>> {
    match tree.get(key) {
        Some(Node::File(bytes, _)) => Some(bytes.clone()),
        _ => None,
    }
}

#[test]
fn apply_installs_deletes_and_records_like_csharp() {
    let fx = fixture();
    let staging = stage(&fx, &package());
    let s = settings();
    let eac = FakeEac::default();
    let outcome =
        apply::apply_staged(&request(&fx, &staging, false), &env(&s, &eac, None)).unwrap();
    assert!(!outcome.restart_required);
    assert_eq!(outcome.recovered, Recovery::Nothing);
    let after = tree(&fx);
    // New files, with the path overrides into Documents.
    assert_eq!(
        file(&after, "game/GeneralsOnlineZH_60.exe").unwrap(),
        NEW_EXE
    );
    assert_eq!(file(&after, "game/Data/INI/new.ini").unwrap(), b"ini");
    assert_eq!(
        file(&after, "docs/GeneralsOnlineGameData/new.big").unwrap(),
        b"new big"
    );
    assert_eq!(
        file(&after, "docs/Maps/NewMap/new.map").unwrap(),
        b"new map"
    );
    // Ignore list and the EAC conditional group (no plugins/easyanticheat folder). The package's
    // GeneralsOnlineZH.exe (the old launcher) is ignored and the old copy deleted (below).
    for skipped in [
        "game/EasyAntiCheat_EOS_Setup.exe",
        "game/EasyAntiCheat",
        "game/EAC_LaunchGeneralsOnline.exe",
    ] {
        assert!(!after.contains_key(skipped), "{skipped}");
    }
    // delete_before_update.
    for deleted in [
        "game/dbghelp.dll",
        "game/GeneralsOnlineZH.exe",
        "game/GeneralsOnlineGameData",
        "game/MapCacheGO.ini",
        "docs/Maps/MapCacheGO.ini",
    ] {
        assert!(!after.contains_key(deleted), "{deleted}");
    }
    // Obsolete owned files go, their empty folders too; user files and the Maps folder stay.
    assert!(!after.contains_key("game/old/gone.big") && !after.contains_key("game/old"));
    assert!(!after.contains_key("docs/Maps/OldMap"));
    assert_eq!(file(&after, "game/user.txt").unwrap(), b"mine");
    assert_eq!(file(&after, "docs/Maps/MyMap/my.map").unwrap(), b"my map");
    // settings.json already chose a provider: untouched.
    assert!(
        file(&after, "docs/GeneralsOnlineData/settings.json")
            .unwrap()
            .starts_with(b"{\n  \"plugins\"")
    );
    // Marker: the trimmed version, no line break. Inventory: the C# serializer's bytes.
    assert_eq!(
        file(&after, "game/.generalsonline-version").unwrap(),
        b"240117"
    );
    let expected_inventory = inventory::to_json(vec![
        inventory::ManagedGameFile {
            root: "install".into(),
            path: "GeneralsOnlineZH_60.exe".into(),
        },
        inventory::ManagedGameFile {
            root: "install".into(),
            path: "Data/INI/new.ini".into(),
        },
        inventory::ManagedGameFile {
            root: "documents".into(),
            path: "GeneralsOnlineGameData/new.big".into(),
        },
        inventory::ManagedGameFile {
            root: "documents".into(),
            path: "Maps/NewMap/new.map".into(),
        },
    ]);
    assert_eq!(
        String::from_utf8(file(&after, "game/.generalsonline-files.json").unwrap()).unwrap(),
        expected_inventory
    );
    // No journal, lock or backup is left.
    assert!(
        after
            .keys()
            .all(|k| !k.contains("/.generalsonline-update") && !k.contains(journal::BACKUP_PREFIX))
    );
    assert!(eac.calls.lock().unwrap().is_empty());
}

#[test]
fn conditional_group_follows_the_plugin_folder_and_the_eac_choice() {
    let fx = fixture();
    fs::create_dir_all(fx.game.join("plugins/easyanticheat")).unwrap();
    let staging = stage(&fx, &package());
    let s = settings();
    let eac = FakeEac::default();
    apply::apply_staged(&request(&fx, &staging, false), &env(&s, &eac, None)).unwrap();
    assert!(fx.game.join("EasyAntiCheat/Settings.json").is_file());
    assert!(fx.game.join("EAC_LaunchGeneralsOnline.exe").is_file());

    // Installing EAC keeps the group without the folder and runs the setup from the payload.
    let fx = fixture();
    let staging = stage(&fx, &package());
    let eac = FakeEac {
        exit_code: 3010,
        ..FakeEac::default()
    };
    let marker = fx.dir.path().join("pending-system-restart.json");
    let mut environment = env(&s, &eac, None);
    environment.restart_marker = Some(marker.clone());
    let outcome = apply::apply_staged(&request(&fx, &staging, true), &environment).unwrap();
    assert!(outcome.restart_required);
    assert!(marker.is_file());
    assert!(fx.game.join("EasyAntiCheat/Settings.json").is_file());
    let calls = eac.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].0.ends_with("payload\\EasyAntiCheat_EOS_Setup.exe"));
    assert_eq!(calls[0].1, s.easy_anticheat.product_id);
    // Installing EAC selects it in settings.json.
    let settings_json =
        fs::read_to_string(fx.docs.join("GeneralsOnlineData/settings.json")).unwrap();
    assert!(settings_json.contains("\"anticheat\": \"easyanticheat\""));
    assert!(settings_json.contains("\"custom\": 1"));
}

#[test]
fn eos_p2p_installs_only_the_eos_plugin() {
    let package = zip_bytes(&[
        ("GeneralsOnlineZH_60.exe", NEW_EXE),
        ("EasyAntiCheat_EOS_Setup.exe", b"MZ setup"),
        ("EasyAntiCheat/Settings.json", b"eac"),
        ("eac_launch_genonline.exe", b"eac launcher"),
        ("plugins/genonline_eos/genonline_eos.dll", b"eos plugin"),
        ("plugins/genonline_eos/plugin.manifest", b"manifest"),
    ]);
    let s = settings();
    let eac = FakeEac::default();
    // Without a plugin folder and with EOS P2P off, the plugin is skipped.
    let fx = fixture();
    let staging = stage(&fx, &package);
    apply::apply_staged(&request(&fx, &staging, false), &env(&s, &eac, None)).unwrap();
    assert!(!fx.game.join("plugins/genonline_eos").exists());
    // EOS P2P on: the plugin is installed, the Easy Anti-Cheat-only files are not, and Easy
    // Anti-Cheat is neither set up nor chosen.
    let fx = fixture();
    let staging = stage(&fx, &package);
    let settings_json = fx.docs.join("GeneralsOnlineData/settings.json");
    let chosen = fs::read(&settings_json).unwrap();
    let request = ApplyRequest {
        install_eos: true,
        ..request(&fx, &staging, false)
    };
    apply::apply_staged(&request, &env(&s, &eac, None)).unwrap();
    assert!(
        fx.game
            .join("plugins/genonline_eos/genonline_eos.dll")
            .is_file()
    );
    assert!(
        fx.game
            .join("plugins/genonline_eos/plugin.manifest")
            .is_file()
    );
    assert!(!fx.game.join("EasyAntiCheat").exists());
    assert!(!fx.game.join("eac_launch_genonline.exe").exists());
    assert!(eac.calls.lock().unwrap().is_empty());
    assert_eq!(fs::read(&settings_json).unwrap(), chosen);
}

#[test]
fn a_chosen_easy_anticheat_keeps_its_files_without_the_plugin_folder() {
    let fx = fixture();
    let settings_json = fx.docs.join("GeneralsOnlineData/settings.json");
    write(
        &settings_json,
        b"{\n  \"plugins\": { \"anticheat\": \"easyanticheat\" },\n  \"custom\": 1\n}",
    );
    let chosen = fs::read(&settings_json).unwrap();
    let staging = stage(&fx, &package());
    let s = settings();
    let eac = FakeEac::default();
    apply::apply_staged(&request(&fx, &staging, false), &env(&s, &eac, None)).unwrap();
    assert!(fx.game.join("EAC_LaunchGeneralsOnline.exe").is_file());
    assert!(fx.game.join("EasyAntiCheat/Settings.json").is_file());
    // Keeping the files neither runs the setup nor rewrites the choice.
    assert!(eac.calls.lock().unwrap().is_empty());
    assert_eq!(fs::read(&settings_json).unwrap(), chosen);
}

#[test]
fn a_missing_settings_file_gets_the_generals_online_provider() {
    let fx = fixture();
    fs::remove_file(fx.docs.join("GeneralsOnlineData/settings.json")).unwrap();
    let staging = stage(&fx, &package());
    let s = settings();
    let eac = FakeEac::default();
    apply::apply_staged(&request(&fx, &staging, false), &env(&s, &eac, None)).unwrap();
    let json = fs::read_to_string(fx.docs.join("GeneralsOnlineData/settings.json")).unwrap();
    assert!(json.contains("\"anticheat\": \"goanticheat\""), "{json}");
}

#[test]
fn a_failure_at_every_apply_step_restores_the_tree_byte_for_byte() {
    let s = settings();
    let eac = FakeEac::default();
    // Count the steps of a complete apply on a twin fixture.
    let total = {
        let twin = fixture();
        let staging = stage(&twin, &package());
        let counting = FaultPlan::counting();
        apply::apply_staged(
            &request(&twin, &staging, false),
            &env(&s, &eac, Some(counting.clone())),
        )
        .unwrap();
        counting.steps()
    };
    assert!(total > 40, "only {total} steps");
    let fx = fixture();
    let staging = stage(&fx, &package());
    let before = tree(&fx);
    for fail_at in 1..=total {
        let outcome = apply::apply_staged(
            &request(&fx, &staging, false),
            &env(&s, &eac, Some(FaultPlan::fail_at(fail_at))),
        );
        match outcome {
            Err(failure) => {
                assert!(failure.restored, "step {fail_at}: {}", failure.error);
                assert_eq!(
                    tree(&fx),
                    before,
                    "tree differs after failing at step {fail_at}"
                );
            }
            Ok(_) => {
                // Only the clean-up after the commit record is left: the update stands and the
                // leftover backups are removed by the next recovery.
                assert!(
                    fail_at + 3 > total,
                    "step {fail_at} of {total} did not fail"
                );
                assert_eq!(
                    fs::read(fx.game.join("GeneralsOnlineZH_60.exe")).unwrap(),
                    NEW_EXE
                );
                assert_eq!(
                    helper::recover_in_process(&fx.game, &fx.docs).unwrap(),
                    Recovery::Completed
                );
                assert!(
                    tree(&fx)
                        .keys()
                        .all(|k| !k.contains(journal::BACKUP_PREFIX))
                );
                return;
            }
        }
    }
    panic!("the clean-up steps were never reached");
}

#[test]
fn a_killed_helper_at_every_step_is_recovered_on_the_next_start() {
    let s = settings();
    let eac = FakeEac::default();
    let (total, updated) = {
        let twin = fixture();
        let staging = stage(&twin, &package());
        let counting = FaultPlan::counting();
        apply::apply_staged(
            &request(&twin, &staging, false),
            &env(&s, &eac, Some(counting.clone())),
        )
        .unwrap();
        (counting.steps(), tree(&twin))
    };
    let before = tree(&fixture());
    for crash_at in 1..=total {
        let fx = fixture();
        let staging = stage(&fx, &package());
        let faults = FaultPlan::crash_at(crash_at);
        let failure = apply::apply_staged(
            &request(&fx, &staging, false),
            &env(&s, &eac, Some(faults.clone())),
        );
        assert!(faults.crashed(), "step {crash_at} did not crash");
        assert!(failure.is_err() || crash_at > total - 3, "step {crash_at}");
        // The launcher's start-up recovery.
        let recovery = helper::recover_in_process(&fx.game, &fx.docs).unwrap();
        let expected = if recovery == Recovery::Completed {
            &updated
        } else {
            &before
        };
        assert_eq!(
            &tree(&fx),
            expected,
            "tree differs after crashing at step {crash_at} ({recovery:?})"
        );
        assert!(!journal::journal_exists(&fx.game));
    }
}

#[test]
fn the_next_helper_run_recovers_then_applies() {
    let s = settings();
    let eac = FakeEac::default();
    let fx = fixture();
    let staging = stage(&fx, &package());
    let faults = FaultPlan::crash_at(30);
    let _ = apply::apply_staged(
        &request(&fx, &staging, false),
        &env(&s, &eac, Some(faults.clone())),
    );
    assert!(faults.crashed() && journal::journal_exists(&fx.game));
    let outcome =
        apply::apply_staged(&request(&fx, &staging, false), &env(&s, &eac, None)).unwrap();
    assert_eq!(outcome.recovered, Recovery::RolledBack);
    assert_eq!(
        fs::read(fx.game.join("GeneralsOnlineZH_60.exe")).unwrap(),
        NEW_EXE
    );
    assert_eq!(fs::read(fx.game.join("user.txt")).unwrap(), b"mine");
}

#[test]
fn an_unsigned_eac_setup_is_refused_before_anything_changes() {
    let fx = fixture();
    let staging = stage(&fx, &package());
    let before = tree(&fx);
    let s = settings();
    let eac = FakeEac {
        unsigned: true,
        ..FakeEac::default()
    };
    let failure =
        apply::apply_staged(&request(&fx, &staging, true), &env(&s, &eac, None)).unwrap_err();
    assert!(
        matches!(&failure.error, UpdateError::AntiCheat(message) if message == crate::eac::SETUP_NOT_VERIFIED),
        "{}",
        failure.error
    );
    assert!(!failure.changed);
    assert!(
        eac.calls.lock().unwrap().is_empty(),
        "the setup must never run"
    );
    assert_eq!(tree(&fx), before);
}

#[test]
fn the_eac_setup_is_verified_and_stays_locked_while_it_runs() {
    let fx = fixture();
    let staging = stage(&fx, &package());
    let s = settings();
    let eac = FakeEac::default();
    apply::apply_staged(&request(&fx, &staging, true), &env(&s, &eac, None)).unwrap();
    let verified = eac.verified.lock().unwrap();
    assert_eq!(verified.len(), 1);
    assert!(verified[0].ends_with(r"payload\EasyAntiCheat_EOS_Setup.exe"));
    assert_eq!(*eac.writable_while_running.lock().unwrap(), Some(false));
}

#[test]
fn without_eac_nothing_is_verified() {
    let fx = fixture();
    let staging = stage(&fx, &package());
    let s = settings();
    let eac = FakeEac::default();
    apply::apply_staged(&request(&fx, &staging, false), &env(&s, &eac, None)).unwrap();
    assert!(eac.verified.lock().unwrap().is_empty());
    assert!(eac.calls.lock().unwrap().is_empty());
}

#[test]
fn a_failing_eac_setup_rolls_the_files_back() {
    let fx = fixture();
    let staging = stage(&fx, &package());
    let before = tree(&fx);
    let s = settings();
    let eac = FakeEac {
        exit_code: 5,
        ..FakeEac::default()
    };
    let failure =
        apply::apply_staged(&request(&fx, &staging, true), &env(&s, &eac, None)).unwrap_err();
    assert!(
        matches!(failure.error, UpdateError::AntiCheat(_)),
        "{}",
        failure.error
    );
    assert!(failure.changed && failure.restored);
    assert_eq!(tree(&fx), before);
}

#[test]
fn nothing_is_touched_while_the_game_runs_or_another_update_holds_the_lock() {
    let fx = fixture();
    let staging = stage(&fx, &package());
    let before = tree(&fx);
    let s = settings();
    let eac = FakeEac::default();
    let mut running = env(&s, &eac, None);
    running.game_running = &|| true;
    let failure = apply::apply_staged(&request(&fx, &staging, false), &running).unwrap_err();
    assert!(matches!(failure.error, UpdateError::GameRunning));
    assert!(!failure.changed);
    let lock = journal::UpdateLock::acquire(&fx.game).unwrap();
    let failure =
        apply::apply_staged(&request(&fx, &staging, false), &env(&s, &eac, None)).unwrap_err();
    assert!(matches!(failure.error, UpdateError::Busy));
    drop(lock);
    assert_eq!(tree(&fx), before);
}

#[test]
fn a_link_in_a_destination_stops_the_update_before_any_change() {
    let fx = fixture();
    let outside = fx.dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    if !make_dir_link(&fx.game.join("Data"), &outside) {
        eprintln!("skipped: cannot create a directory junction here");
        return;
    }
    let staging = stage(&fx, &package());
    let before = tree(&fx);
    let s = settings();
    let eac = FakeEac::default();
    let failure =
        apply::apply_staged(&request(&fx, &staging, false), &env(&s, &eac, None)).unwrap_err();
    assert!(
        matches!(failure.error, UpdateError::UnsafePath(_)),
        "{}",
        failure.error
    );
    assert!(!failure.changed);
    assert_eq!(tree(&fx), before);
    assert!(fs::read_dir(&outside).unwrap().next().is_none());
}

#[test]
fn control_bar_pro_files_are_removed_with_the_journal() {
    let fx = fixture();
    write(&fx.game.join("340_ControlBarProZH.big"), b"cbp");
    let staging = stage(&fx, &package());
    let s = settings();
    let eac = FakeEac::default();
    let mut environment = env(&s, &eac, None);
    environment.control_bar_files = vec![
        fx.game.join("340_ControlBarProZH.big"),
        // Outside the game folder: ignored.
        fx.dir.path().join("elsewhere.big"),
    ];
    let before = tree(&fx);
    environment.faults = Some(FaultPlan::fail_at(4));
    assert!(apply::apply_staged(&request(&fx, &staging, false), &environment).is_err());
    assert_eq!(tree(&fx), before);
    environment.faults = None;
    apply::apply_staged(&request(&fx, &staging, false), &environment).unwrap();
    assert!(!fx.game.join("340_ControlBarProZH.big").exists());
}

// ---- Launcher side plus helper, end to end -------------------------------------------------

/// Runs the helper in-process instead of elevating.
struct InProcessElevator {
    system: FakeSystem,
    exit_code: Mutex<Option<i32>>,
}

impl Elevator for InProcessElevator {
    fn launch(&self, program: &Path, args: &[OsString], _working_dir: &Path) -> io::Result<()> {
        assert!(program.ends_with("helper\\genonline_launcher.exe"));
        let command = helper::parse(args).map_err(io::Error::other)?;
        *self.system.exe.lock().unwrap() = Some(program.to_path_buf());
        *self.exit_code.lock().unwrap() = Some(helper::execute(command, &self.system));
        Ok(())
    }
}

struct CancelledUac;

impl Elevator for CancelledUac {
    fn launch(&self, _: &Path, _: &[OsString], _: &Path) -> io::Result<()> {
        Err(io::Error::from_raw_os_error(1223))
    }
}

/// Answers every redistributable run with `code`; never starts anything.
#[derive(Default)]
struct FakeRuntime {
    code: i32,
    calls: Mutex<Vec<Vec<String>>>,
    /// The game's executable as seen by the redistributable (proves the files committed first).
    seen_game_exe: Mutex<Vec<Option<Vec<u8>>>>,
    game_exe: Option<PathBuf>,
}

impl RuntimeRunner for FakeRuntime {
    fn run(&self, _installer: &Path, args: &[&str], _working_dir: &Path) -> io::Result<i32> {
        self.calls
            .lock()
            .unwrap()
            .push(args.iter().map(|a| (*a).to_owned()).collect());
        self.seen_game_exe
            .lock()
            .unwrap()
            .push(self.game_exe.as_ref().and_then(|p| fs::read(p).ok()));
        Ok(self.code)
    }
}

#[derive(Default)]
struct FakeSystem {
    exe: Mutex<Option<PathBuf>>,
    eac: FakeEac,
    runtime: FakeRuntime,
    relaunched: Mutex<Vec<(PathBuf, Option<PathBuf>)>>,
    waited: Mutex<Vec<u32>>,
    retired_legacy: Mutex<u32>,
}

impl HelperSystem for FakeSystem {
    fn wait_for_exit(&self, pid: u32) {
        self.waited.lock().unwrap().push(pid);
    }
    fn current_exe(&self) -> Option<PathBuf> {
        self.exe.lock().unwrap().clone()
    }
    fn game_running(&self) -> bool {
        false
    }
    fn eac(&self) -> &dyn EacInstaller {
        &self.eac
    }
    fn runtime_runner(&self) -> &dyn RuntimeRunner {
        &self.runtime
    }
    fn game_runtime(&self) -> Result<GameRuntime, UpdateError> {
        Ok(fake_runtime_pin(RUNTIME_BYTES))
    }
    fn relaunch(&self, executable: &Path, data_dir: Option<&Path>) -> io::Result<()> {
        self.relaunched
            .lock()
            .unwrap()
            .push((executable.to_path_buf(), data_dir.map(Path::to_path_buf)));
        Ok(())
    }
    fn show_error(&self, message: &str) {
        panic!("unexpected error dialog: {message}");
    }
    fn retire_legacy_installs(&self) {
        *self.retired_legacy.lock().unwrap() += 1;
    }
}

fn client(server: &Server) -> UpdateClient {
    let base = Url::parse(&server.url("/cdn/")).unwrap();
    UpdateClient::new(Sources::single_base(&base, &settings()))
        .unwrap()
        .with_timing(Timing {
            manifest_retry: Duration::from_millis(5),
            download_retry: Duration::from_millis(5),
            probe_timeout: Duration::from_secs(2),
            ..Timing::default()
        })
}

/// The live manifests' shape, including the leading space in `sha256`.
fn serve(server: &Server, zip: &[u8], sha: &str) {
    server.route(
        "GET /cdn/manifest.json",
        Reply::ok(format!(
            r#"{{"version":"1.0.240117","download_url":"https://cdn.playgenerals.online/GeneralsOnline_portable_240117.zip","size":{},"release_notes":null,"sha256":" {sha}"}}"#,
            zip.len()
        )),
    );
    server.route(
        "GET /cdn/GeneralsOnline_portable_240117.zip",
        Reply::ok(zip.to_vec()),
    );
}

#[tokio::test]
async fn update_end_to_end_with_a_mock_cdn() {
    let server = Server::start().await;
    let zip = package();
    serve(
        &server,
        &zip,
        &crate::fsutil::sha256_hex_upper(&zip).to_lowercase(),
    );
    let fx = fixture();
    let s = settings();
    let client = client(&server);
    let check = client.fetch_manifest().await.unwrap();
    // No VersionManifest on the mock: identity comparison decides.
    assert_eq!(check.approved_crc, None);
    assert!(update_required(
        &fx.game,
        &s,
        &check.manifest,
        check.approved_crc
    ));
    let launcher_exe = fx.dir.path().join("genonline_launcher.exe");
    fs::write(&launcher_exe, b"launcher").unwrap();
    let phases = Arc::new(Mutex::new(Vec::new()));
    let seen = phases.clone();
    let prepared = prepare::prepare(
        &client,
        &check,
        &s,
        &fx.temp,
        &launcher_exe,
        &move |p| {
            let label = match p {
                Progress::Downloading { .. } => "downloading",
                Progress::Verifying => "verifying",
                Progress::WaitingForPermission => "permission",
            };
            let mut v = seen.lock().unwrap();
            if v.last() != Some(&label) {
                v.push(label);
            }
        },
        &Cancel::new(),
    )
    .await
    .unwrap();
    assert_eq!(*phases.lock().unwrap(), ["downloading", "verifying"]);
    assert_eq!(fs::read(&prepared.helper).unwrap(), b"launcher");
    assert_eq!(prepared.identity, "240117");
    let data_dir = fx.dir.path().join("data");
    let elevator = InProcessElevator {
        system: FakeSystem::default(),
        exit_code: Mutex::new(None),
    };
    prepare::start_helper(
        &prepared,
        &fx.game,
        &fx.docs,
        false,
        true,
        &launcher_exe,
        4242,
        Some(&data_dir),
        &elevator,
        &fx.temp,
    )
    .unwrap();
    assert_eq!(*elevator.exit_code.lock().unwrap(), Some(helper::EXIT_OK));
    assert_eq!(*elevator.system.waited.lock().unwrap(), [4242]);
    // A `--data-dir` sandbox never retires the real machine's old installs.
    assert_eq!(*elevator.system.retired_legacy.lock().unwrap(), 0);
    assert_eq!(
        *elevator.system.relaunched.lock().unwrap(),
        [(launcher_exe.clone(), Some(data_dir.clone()))]
    );
    assert_eq!(
        fs::read(fx.game.join("GeneralsOnlineZH_60.exe")).unwrap(),
        NEW_EXE
    );
    assert!(!update_required(&fx.game, &s, &check.manifest, None));
    let report = result::take(&fx.results).unwrap();
    assert!(report.ok && report.version == "240117", "{report:?}");
    // "Update and play" was requested: the relaunched launcher starts the game.
    assert!(
        report.play_after && report.should_auto_launch(),
        "{report:?}"
    );
    // The next start removes the staging folder.
    prepare::cleanup_stale(&fx.temp);
    assert!(fs::read_dir(&fx.temp).unwrap().next().is_none());
}

#[tokio::test]
async fn a_bad_hash_downloads_nothing_and_changes_nothing() {
    let server = Server::start().await;
    let zip = package();
    serve(&server, &zip, &"0".repeat(64));
    let fx = fixture();
    let before = tree(&fx);
    let s = settings();
    let client = client(&server);
    let check = client.fetch_manifest().await.unwrap();
    let error = prepare::prepare(
        &client,
        &check,
        &s,
        &fx.temp,
        &fx.game.join("Generals.exe"),
        &|_| {},
        &Cancel::new(),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, UpdateError::Download(_)), "{error}");
    assert!(fs::read_dir(&fx.temp).unwrap().next().is_none());
    assert_eq!(tree(&fx), before);
}

#[tokio::test]
async fn a_declined_uac_prompt_deletes_the_staging_folder() {
    let server = Server::start().await;
    let zip = package();
    serve(&server, &zip, &crate::fsutil::sha256_hex_upper(&zip));
    let fx = fixture();
    let s = settings();
    let client = client(&server);
    let check = client.fetch_manifest().await.unwrap();
    let launcher_exe = fx.game.join("Generals.exe");
    let prepared = prepare::prepare(
        &client,
        &check,
        &s,
        &fx.temp,
        &launcher_exe,
        &|_| {},
        &Cancel::new(),
    )
    .await
    .unwrap();
    let error = prepare::start_helper(
        &prepared,
        &fx.game,
        &fx.docs,
        false,
        false,
        &launcher_exe,
        1,
        None,
        &CancelledUac,
        &fx.temp,
    )
    .unwrap_err();
    assert!(matches!(error, UpdateError::UacCancelled));
    assert!(!prepared.staging.exists());
}

#[tokio::test]
async fn a_failed_apply_reports_the_rollback_to_the_relaunched_launcher() {
    let fx = fixture();
    // A destination that is a directory in the game folder makes the copy fail midway.
    fs::create_dir_all(fx.game.join("Data/INI/new.ini")).unwrap();
    let staging = stage(&fx, &package());
    let before = tree(&fx);
    let system = FakeSystem::default();
    *system.exe.lock().unwrap() = Some(staging.join("helper").join(helper::HELPER_EXE));
    let data_dir = fx.dir.path().join("data");
    let args = helper::apply_arguments(
        &request(&fx, &staging, false),
        Path::new("genonline_launcher.exe"),
        9,
        Some(&data_dir),
        true,
    );
    let code = helper::execute(helper::parse(&args).unwrap(), &system);
    assert_eq!(code, helper::EXIT_FAILED);
    assert_eq!(tree(&fx), before);
    let report = result::take(&fx.results).unwrap();
    assert!(!report.ok && report.restored, "{report:?}");
    // "Update and play" never launches after a failure.
    assert!(
        !report.play_after && !report.should_auto_launch(),
        "{report:?}"
    );
    assert_eq!(system.relaunched.lock().unwrap().len(), 1);
}

#[test]
fn tracked_setup_returns_3010_when_eac_needs_a_restart() {
    let fx = fixture();
    let staging = stage(&fx, &package());
    let system = FakeSystem {
        eac: FakeEac {
            exit_code: 3010,
            ..FakeEac::default()
        },
        ..FakeSystem::default()
    };
    *system.exe.lock().unwrap() = Some(staging.join("helper").join(helper::HELPER_EXE));
    let mut req = request(&fx, &staging, true);
    req.mode = Mode::Tracked;
    let args: Vec<OsString> = vec![
        helper::APPLY_INITIAL_SETUP.into(),
        "--staging".into(),
        req.staging.clone().into(),
        "--target".into(),
        req.target.clone().into(),
        "--documents".into(),
        req.documents.clone().into(),
        "--version".into(),
        "240117".into(),
        "--install-eac".into(),
        "True".into(),
    ];
    let code = helper::execute(helper::parse(&args).unwrap(), &system);
    assert_eq!(code, helper::EXIT_RESTART_REQUIRED);
    assert!(system.relaunched.lock().unwrap().is_empty());
    assert!(fx.game.join("EasyAntiCheat/Settings.json").is_file());
}

// ---- Visual C++ runtime through the helper ---------------------------------------------------

const RUNTIME_BYTES: &[u8] = b"fake VC runtime installer";

/// Puts the (fake) redistributable where the launcher stages it.
fn stage_runtime(staging: &Path, bytes: &[u8]) {
    let path = runtime::staged_path(staging, "VC_redist.x86.exe");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

/// A helper run of an update with a staged runtime. Returns the exit code, the system and the
/// sandbox paths.
fn update_with_runtime(
    fx: &Fixture,
    staging: &Path,
    exit_code: i32,
    play_after: bool,
) -> (i32, FakeSystem, AppPaths) {
    let data_dir = fx.dir.path().join("data");
    let system = FakeSystem {
        runtime: FakeRuntime {
            code: exit_code,
            game_exe: Some(fx.game.join("GeneralsOnlineZH_60.exe")),
            ..FakeRuntime::default()
        },
        ..FakeSystem::default()
    };
    *system.exe.lock().unwrap() = Some(staging.join("helper").join(helper::HELPER_EXE));
    let args = helper::apply_arguments_with_runtime(
        &request(fx, staging, false),
        Path::new("genonline_launcher.exe"),
        9,
        Some(&data_dir),
        play_after,
        Some(RuntimeAction::Install),
    );
    let code = helper::execute(helper::parse(&args).unwrap(), &system);
    (code, system, AppPaths::with_data_dir(&data_dir))
}

#[test]
fn the_runtime_runs_after_the_game_files_committed() {
    let fx = fixture();
    let staging = stage(&fx, &package());
    stage_runtime(&staging, RUNTIME_BYTES);
    let (code, system, _) = update_with_runtime(&fx, &staging, 0, true);
    assert_eq!(code, helper::EXIT_OK);
    assert_eq!(
        *system.runtime.calls.lock().unwrap(),
        [["/install", "/quiet", "/norestart"]]
    );
    // By the time the redistributable ran, the new executable was already in place.
    assert_eq!(
        *system.runtime.seen_game_exe.lock().unwrap(),
        [Some(NEW_EXE.to_vec())]
    );
    let report = result::take(&fx.results).unwrap();
    assert!(report.ok && !report.runtime_only, "{report:?}");
    assert_eq!(
        report.runtime.as_ref().map(|r| r.outcome),
        Some(RuntimeOutcome::Installed)
    );
    // The runtime is in place: "Update and play" still starts the game.
    assert!(report.should_auto_launch());
}

#[test]
fn a_failed_runtime_does_not_roll_back_the_game_files() {
    let fx = fixture();
    let staging = stage(&fx, &package());
    stage_runtime(&staging, RUNTIME_BYTES);
    let (code, system, _) = update_with_runtime(&fx, &staging, 1603, true);
    // The update itself succeeded.
    assert_eq!(code, helper::EXIT_OK);
    assert_eq!(
        fs::read(fx.game.join("GeneralsOnlineZH_60.exe")).unwrap(),
        NEW_EXE
    );
    assert_eq!(fs::read(fx.game.join("Data/INI/new.ini")).unwrap(), b"ini");
    assert_eq!(
        fs::read(fx.game.join(".generalsonline-version")).unwrap(),
        b"240117"
    );
    assert!(!fx.game.join("dbghelp.dll").exists());
    assert_eq!(system.relaunched.lock().unwrap().len(), 1);
    let report = result::take(&fx.results).unwrap();
    assert!(report.ok && report.restored, "{report:?}");
    assert_eq!(
        report.runtime.as_ref().map(|r| r.outcome),
        Some(RuntimeOutcome::Failed(1603))
    );
    // The game would not start without the runtime: no auto-launch.
    assert!(!report.play_after && !report.should_auto_launch());
}

#[test]
fn a_cancelled_runtime_setup_is_reported_without_an_error() {
    let fx = fixture();
    let staging = stage(&fx, &package());
    stage_runtime(&staging, RUNTIME_BYTES);
    let (code, _, _) = update_with_runtime(&fx, &staging, 1602, true);
    assert_eq!(code, helper::EXIT_OK);
    let report = result::take(&fx.results).unwrap();
    let runtime = report.runtime.unwrap();
    assert_eq!(runtime.outcome, RuntimeOutcome::Cancelled);
    assert!(runtime.failure_message().is_none());
    assert!(!report.play_after);
}

#[test]
fn a_runtime_restart_writes_the_marker_and_the_result() {
    for exit_code in [3010, 1641] {
        let fx = fixture();
        let staging = stage(&fx, &package());
        stage_runtime(&staging, RUNTIME_BYTES);
        let (code, _, paths) = update_with_runtime(&fx, &staging, exit_code, true);
        assert_eq!(code, helper::EXIT_OK);
        let report = result::take(&fx.results).unwrap();
        assert!(report.ok && report.restart_required, "{report:?}");
        assert_eq!(
            report.runtime.map(|r| r.outcome),
            Some(RuntimeOutcome::RestartRequired)
        );
        // Installed, so the game can start; Windows still has to restart.
        assert!(report.play_after);
        let marker = restart::pending_now(&paths.pending_restart()).unwrap();
        assert_eq!(marker.component, vcruntime::COMPONENT);
    }
}

#[test]
fn a_swapped_runtime_installer_is_not_executed_but_the_update_stands() {
    let fx = fixture();
    let staging = stage(&fx, &package());
    // Different bytes of the same length, as a local attacker would drop in.
    stage_runtime(&staging, b"FAKE vc RUNTIME INSTALLER");
    let (code, system, _) = update_with_runtime(&fx, &staging, 0, true);
    assert_eq!(code, helper::EXIT_OK);
    assert!(system.runtime.calls.lock().unwrap().is_empty());
    assert_eq!(
        fs::read(fx.game.join("GeneralsOnlineZH_60.exe")).unwrap(),
        NEW_EXE
    );
    let report = result::take(&fx.results).unwrap();
    let runtime = report.runtime.unwrap();
    assert!(runtime.did_not_run() && !runtime.outcome.succeeded());
    assert!(!report.play_after);
}

#[test]
fn a_failed_apply_never_runs_the_runtime() {
    let fx = fixture();
    // The copy of this destination fails midway and rolls back.
    fs::create_dir_all(fx.game.join("Data/INI/new.ini")).unwrap();
    let staging = stage(&fx, &package());
    stage_runtime(&staging, RUNTIME_BYTES);
    let before = tree(&fx);
    let (code, system, _) = update_with_runtime(&fx, &staging, 0, true);
    assert_eq!(code, helper::EXIT_FAILED);
    assert_eq!(tree(&fx), before);
    assert!(system.runtime.calls.lock().unwrap().is_empty());
    let report = result::take(&fx.results).unwrap();
    assert!(!report.ok && report.runtime.is_none(), "{report:?}");
}

#[test]
fn an_update_without_a_runtime_action_never_runs_one() {
    let fx = fixture();
    let staging = stage(&fx, &package());
    // Even a staged installer is ignored without the explicit argument.
    stage_runtime(&staging, RUNTIME_BYTES);
    let system = FakeSystem::default();
    *system.exe.lock().unwrap() = Some(staging.join("helper").join(helper::HELPER_EXE));
    let args = helper::apply_arguments(
        &request(&fx, &staging, false),
        Path::new("genonline_launcher.exe"),
        9,
        Some(&fx.dir.path().join("data")),
        false,
    );
    assert_eq!(
        helper::execute(helper::parse(&args).unwrap(), &system),
        helper::EXIT_OK
    );
    assert!(system.runtime.calls.lock().unwrap().is_empty());
    assert!(result::take(&fx.results).unwrap().runtime.is_none());
}

/// A runtime-only staging folder: the helper copy and the installer, no payload.
fn runtime_staging(fx: &Fixture, bytes: &[u8]) -> PathBuf {
    let staging = fx.temp.join("genonline-runtime-test");
    fs::create_dir_all(staging.join("helper")).unwrap();
    fs::write(staging.join("helper").join(helper::HELPER_EXE), b"helper").unwrap();
    stage_runtime(&staging, bytes);
    staging
}

fn run_runtime_only(
    fx: &Fixture,
    staging: &Path,
    exe: Option<PathBuf>,
    exit_code: i32,
    action: RuntimeAction,
) -> (i32, FakeSystem, AppPaths) {
    let data_dir = fx.dir.path().join("data");
    let system = FakeSystem {
        runtime: FakeRuntime {
            code: exit_code,
            ..FakeRuntime::default()
        },
        ..FakeSystem::default()
    };
    *system.exe.lock().unwrap() = exe;
    let args = helper::install_runtime_arguments(
        staging,
        action,
        Path::new("genonline_launcher.exe"),
        77,
        Some(&data_dir),
    );
    let code = helper::execute(helper::parse(&args).unwrap(), &system);
    (code, system, AppPaths::with_data_dir(&data_dir))
}

fn helper_in(staging: &Path) -> Option<PathBuf> {
    Some(staging.join("helper").join(helper::HELPER_EXE))
}

#[test]
fn the_runtime_only_mode_installs_reports_and_relaunches() {
    let fx = fixture();
    let before = tree(&fx);
    let staging = runtime_staging(&fx, RUNTIME_BYTES);
    let (code, system, _) = run_runtime_only(
        &fx,
        &staging,
        helper_in(&staging),
        0,
        RuntimeAction::Install,
    );
    assert_eq!(code, helper::EXIT_OK);
    assert_eq!(*system.waited.lock().unwrap(), [77]);
    assert_eq!(
        *system.runtime.calls.lock().unwrap(),
        [["/install", "/quiet", "/norestart"]]
    );
    assert_eq!(system.relaunched.lock().unwrap().len(), 1);
    let report = result::take(&fx.results).unwrap();
    assert!(report.ok && report.runtime_only && report.version.is_empty());
    assert!(!report.should_auto_launch());
    assert_eq!(
        report.runtime.map(|r| r.outcome),
        Some(RuntimeOutcome::Installed)
    );
    // No game or documents file was touched.
    assert_eq!(tree(&fx), before);
}

#[test]
fn the_runtime_only_mode_can_repair() {
    let fx = fixture();
    let staging = runtime_staging(&fx, RUNTIME_BYTES);
    let (_, system, _) =
        run_runtime_only(&fx, &staging, helper_in(&staging), 0, RuntimeAction::Repair);
    assert_eq!(
        *system.runtime.calls.lock().unwrap(),
        [["/repair", "/quiet", "/norestart"]]
    );
}

#[test]
fn the_runtime_only_exit_codes_and_the_restart_marker() {
    let fx = fixture();
    let staging = runtime_staging(&fx, RUNTIME_BYTES);
    let run = |exit_code: i32| {
        let (code, _, paths) = run_runtime_only(
            &fx,
            &staging,
            helper_in(&staging),
            exit_code,
            RuntimeAction::Install,
        );
        (code, result::take(&fx.results).unwrap(), paths)
    };
    let (code, report, _) = run(1638);
    assert!(code == helper::EXIT_OK && report.ok);
    let (code, report, paths) = run(3010);
    assert_eq!(code, helper::EXIT_RESTART_REQUIRED);
    assert!(report.ok && report.restart_required);
    let marker = restart::pending_now(&paths.pending_restart()).unwrap();
    assert_eq!(marker.component, vcruntime::COMPONENT);
    let _ = fs::remove_file(paths.pending_restart());
    let (code, report, paths) = run(1223);
    assert_eq!(code, helper::EXIT_FAILED);
    assert!(!report.ok && report.message.is_none(), "{report:?}");
    assert_eq!(
        report.runtime.map(|r| r.outcome),
        Some(RuntimeOutcome::Cancelled)
    );
    let (code, report, _) = run(1603);
    assert_eq!(code, helper::EXIT_FAILED);
    assert!(!report.ok && report.message.unwrap().contains("1603"));
    // Neither failure nor cancellation left a restart marker.
    assert!(restart::pending_now(&paths.pending_restart()).is_none());
}

#[test]
fn the_runtime_only_mode_refuses_a_foreign_helper_and_a_swapped_file() {
    let fx = fixture();
    let staging = runtime_staging(&fx, RUNTIME_BYTES);
    // Not started from `<staging>\helper\genonline_launcher.exe`.
    let (code, system, _) = run_runtime_only(
        &fx,
        &staging,
        Some(fx.dir.path().join("genonline_launcher.exe")),
        0,
        RuntimeAction::Install,
    );
    assert_eq!(code, helper::EXIT_FAILED);
    assert!(system.runtime.calls.lock().unwrap().is_empty());
    assert!(!result::take(&fx.results).unwrap().ok);
    // Swapped bytes.
    let swapped = runtime_staging(&fx, b"FAKE VC runtime INSTALLER");
    let (code, system, _) = run_runtime_only(
        &fx,
        &swapped,
        helper_in(&swapped),
        0,
        RuntimeAction::Install,
    );
    assert_eq!(code, helper::EXIT_FAILED);
    assert!(system.runtime.calls.lock().unwrap().is_empty());
    let report = result::take(&fx.results).unwrap();
    assert!(!report.ok && report.runtime.unwrap().did_not_run());
}

async fn serve_runtime(body: &[u8]) -> (Server, runtime::RuntimePackage) {
    let server = Server::start().await;
    server.route("GET /VC_redist.x86.exe", Reply::ok(body.to_vec()));
    let package = runtime::RuntimePackage::for_test(
        &fake_runtime_pin(RUNTIME_BYTES),
        &server.url("/VC_redist.x86.exe"),
    );
    (server, package)
}

#[tokio::test]
async fn the_runtime_only_flow_end_to_end_with_a_mock_download() {
    let (_server, package) = serve_runtime(RUNTIME_BYTES).await;
    let fx = fixture();
    let launcher_exe = fx.dir.path().join("genonline_launcher.exe");
    fs::write(&launcher_exe, b"launcher").unwrap();
    let prepared = prepare::prepare_runtime(
        &runtime::http_client().unwrap(),
        &package,
        &fx.temp,
        &launcher_exe,
        &|_| {},
        &Cancel::new(),
    )
    .await
    .unwrap();
    assert_eq!(prepared.staging.parent(), Some(fx.temp.as_path()));
    assert_eq!(fs::read(&prepared.helper).unwrap(), b"launcher");
    assert_eq!(
        fs::read(runtime::staged_path(&prepared.staging, "VC_redist.x86.exe")).unwrap(),
        RUNTIME_BYTES
    );
    let elevator = InProcessElevator {
        system: FakeSystem::default(),
        exit_code: Mutex::new(None),
    };
    prepare::start_runtime_helper(
        &prepared,
        RuntimeAction::Install,
        &launcher_exe,
        4242,
        Some(&fx.dir.path().join("data")),
        &elevator,
        &fx.temp,
    )
    .unwrap();
    assert_eq!(*elevator.exit_code.lock().unwrap(), Some(helper::EXIT_OK));
    assert_eq!(*elevator.system.waited.lock().unwrap(), [4242]);
    assert_eq!(
        *elevator.system.runtime.calls.lock().unwrap(),
        [["/install", "/quiet", "/norestart"]]
    );
    let report = result::take(&fx.results).unwrap();
    assert!(report.ok && report.runtime_only, "{report:?}");
    // The next start removes the staging folder.
    prepare::cleanup_stale(&fx.temp);
    assert!(fs::read_dir(&fx.temp).unwrap().next().is_none());
}

#[tokio::test]
async fn a_bad_runtime_download_stages_nothing() {
    let (_server, package) = serve_runtime(b"FAKE VC runtime INSTALLER").await;
    let fx = fixture();
    let error = prepare::prepare_runtime(
        &runtime::http_client().unwrap(),
        &package,
        &fx.temp,
        &fx.game.join("Generals.exe"),
        &|_| {},
        &Cancel::new(),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, UpdateError::Download(_)), "{error}");
    assert!(fs::read_dir(&fx.temp).unwrap().next().is_none());
}

#[tokio::test]
async fn a_declined_uac_prompt_for_the_runtime_deletes_the_staging_folder() {
    let (_server, package) = serve_runtime(RUNTIME_BYTES).await;
    let fx = fixture();
    let launcher_exe = fx.game.join("Generals.exe");
    let prepared = prepare::prepare_runtime(
        &runtime::http_client().unwrap(),
        &package,
        &fx.temp,
        &launcher_exe,
        &|_| {},
        &Cancel::new(),
    )
    .await
    .unwrap();
    let error = prepare::start_runtime_helper(
        &prepared,
        RuntimeAction::Install,
        &launcher_exe,
        1,
        None,
        &CancelledUac,
        &fx.temp,
    )
    .unwrap_err();
    assert!(matches!(error, UpdateError::UacCancelled));
    assert!(!prepared.staging.exists());
}
