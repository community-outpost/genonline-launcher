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
    testkit::{Node, make_dir_link, snapshot},
    update_required,
};
use crate::{
    config::UpdaterSettings,
    inventory,
    testutil::{Reply, Server, zip_bytes},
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
    updates: PathBuf,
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
    let updates = dir.path().join("LocalAppData").join("Updates");
    write(&game.join("Generals.exe"), b"generals");
    write(&game.join("W3DZH.big"), b"big");
    write(&game.join("GeneralsOnlineZH_60.exe"), OLD_EXE);
    write(&game.join(".generalsonline-version"), b"111111");
    // Delete rules.
    write(&game.join("dbghelp.dll"), b"dbg");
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
        b"{\n  \"plugins\": { \"anticheat\": \"easyanticheat\" },\n  \"custom\": 1\n}",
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
        updates,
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
    let staging = fx.updates.join("240117-test");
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
        mode: Mode::Interactive,
    }
}

#[derive(Default)]
struct FakeEac {
    exit_code: i32,
    calls: Mutex<Vec<(PathBuf, String)>>,
}

impl EacInstaller for FakeEac {
    fn install(&self, setup: &Path, product_id: &str, _working_dir: &Path) -> io::Result<i32> {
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
    // Ignore list and the EAC conditional group (no plugins/easyanticheat folder).
    for skipped in [
        "game/EasyAntiCheat_EOS_Setup.exe",
        "game/GeneralsOnlineZH.exe",
        "game/EasyAntiCheat",
        "game/EAC_LaunchGeneralsOnline.exe",
    ] {
        assert!(!after.contains_key(skipped), "{skipped}");
    }
    // delete_before_update.
    for deleted in [
        "game/dbghelp.dll",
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
        assert!(program.ends_with("helper\\GenOnlineLauncher.exe"));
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

#[derive(Default)]
struct FakeSystem {
    exe: Mutex<Option<PathBuf>>,
    eac: FakeEac,
    relaunched: Mutex<Vec<(PathBuf, Option<PathBuf>)>>,
    waited: Mutex<Vec<u32>>,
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
}

fn client(server: &Server) -> UpdateClient {
    let base = Url::parse(&server.url("/cdn/")).unwrap();
    UpdateClient::new(Sources::single_base(&base, &settings()))
        .unwrap()
        .with_timing(Timing {
            manifest_retry: Duration::from_millis(5),
            download_retry: Duration::from_millis(5),
            probe_timeout: Duration::from_secs(2),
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
    let launcher_exe = fx.dir.path().join("GenOnlineLauncher.exe");
    fs::write(&launcher_exe, b"launcher").unwrap();
    let phases = Arc::new(Mutex::new(Vec::new()));
    let seen = phases.clone();
    let prepared = prepare::prepare(
        &client,
        &check,
        &s,
        &fx.updates,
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
        &fx.updates,
    )
    .unwrap();
    assert_eq!(*elevator.exit_code.lock().unwrap(), Some(helper::EXIT_OK));
    assert_eq!(*elevator.system.waited.lock().unwrap(), [4242]);
    assert_eq!(
        *elevator.system.relaunched.lock().unwrap(),
        [(launcher_exe.clone(), Some(data_dir.clone()))]
    );
    assert_eq!(
        fs::read(fx.game.join("GeneralsOnlineZH_60.exe")).unwrap(),
        NEW_EXE
    );
    assert!(!update_required(&fx.game, &s, &check.manifest, None));
    let report = result::take(&fx.updates).unwrap();
    assert!(report.ok && report.version == "240117", "{report:?}");
    // "Update and play" was requested: the relaunched launcher starts the game.
    assert!(
        report.play_after && report.should_auto_launch(),
        "{report:?}"
    );
    // The next start removes the staging folder.
    prepare::cleanup_stale(&fx.updates);
    assert!(fs::read_dir(&fx.updates).unwrap().next().is_none());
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
        &fx.updates,
        &fx.game.join("Generals.exe"),
        &|_| {},
        &Cancel::new(),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, UpdateError::Download(_)), "{error}");
    assert!(fs::read_dir(&fx.updates).unwrap().next().is_none());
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
        &fx.updates,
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
        &fx.updates,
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
        Path::new("GenOnlineLauncher.exe"),
        9,
        Some(&data_dir),
        true,
    );
    let code = helper::execute(helper::parse(&args).unwrap(), &system);
    assert_eq!(code, helper::EXIT_FAILED);
    assert_eq!(tree(&fx), before);
    let report = result::take(&fx.updates).unwrap();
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
