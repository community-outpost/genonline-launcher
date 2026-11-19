//! Phase B2 (PATCH_FORMAT 3.2, 3.4, 5.2, 6.2, 6.4, 7.1, 11.4): pack scope, variant and option
//! selection, pack release folders and `current.json`, the pack manifest cache, the whole-target
//! install order, the decoder panic fallback and start-up recovery. Every folder is a temporary
//! `--data-dir` sandbox; objects come from a loopback scripted server.

use super::{
    objects::test_hooks,
    store_tests::{
        IDLE, PLENTY, Running, Sandbox, body, client_for, client_release, entry, is_read_only,
        junction, serve_object, stock,
    },
    tests::{Keys, bytes, launcher, now, sha},
    *,
};
use crate::{
    testutil::{Reply, Server},
    updater::Cancel,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

// ---- fixtures --------------------------------------------------------------------------------

fn file_json(file: &FileEntry) -> Value {
    json!({ "path": file.path, "size": file.size, "zsize": file.zsize, "sha256": file.sha256 })
}

fn fake(path: &str) -> FileEntry {
    FileEntry {
        path: path.into(),
        size: 10,
        zsize: 4,
        sha256: "ab".repeat(32),
    }
}

/// A pack manifest; `extra` is merged in (variants, options, exclude).
fn pack_value(name: &str, id: &str, files: &[FileEntry], extra: Value) -> Value {
    let mut value = json!({
        "format": 2,
        "type": "release",
        "component": format!("pack/{name}"),
        "game": "zerohour",
        "id": id,
        "data_format": 7,
        "files": files.iter().map(file_json).collect::<Vec<_>>(),
    });
    if let (Some(value), Value::Object(extra)) = (value.as_object_mut(), extra) {
        value.extend(extra);
    }
    value
}

fn parse(name: &str, value: &Value) -> Verdict<PackRelease> {
    let body = bytes(value);
    let pin = PackPin {
        name: name.into(),
        id: value["id"].as_str().unwrap().into(),
        sha256: sha(&body),
        mandatory: true,
    };
    parse_pack(
        &body,
        None,
        &pin,
        V2Game::ZeroHour,
        &Keys::generate().trusted(),
        launcher(),
        &[7],
    )
}

fn set(id: &str, files: Vec<FileEntry>, fits: Option<(u32, u32)>, default: bool) -> FileSet {
    FileSet {
        id: id.into(),
        files,
        fits: fits.map(|(min_height, max_height)| Fits {
            min_height,
            max_height,
        }),
        default,
    }
}

fn pack_release(name: &str, id: &str, files: &[(&str, &[u8])]) -> PackRelease {
    PackRelease {
        name: name.into(),
        id: id.into(),
        mandatory: true,
        data_format: 7,
        manifest_sha256: sha(format!("{name} {id}").as_bytes()),
        files: files.iter().map(|(path, data)| entry(path, data)).collect(),
        variants: Vec::new(),
        options: Vec::new(),
        exclude: Vec::new(),
    }
}

/// Control Bar Pro shaped: two variants by height and two options.
fn cbp(store: &ObjectStore) -> PackRelease {
    let files: [(&str, &[u8]); 5] = [
        ("340_ControlBarProZH.big", b"base"),
        ("340_ControlBarPro1080ZH.big", b"v1080"),
        ("340_ControlBarPro1440ZH.big", b"v1440"),
        ("339_ControlBarProHideIpZH.big", b"hide ip"),
        ("338_Extra.big", b"extra"),
    ];
    stock(store, &files);
    let mut release = pack_release("controlbarpro", "1.2", &files[..1]);
    release.variants = vec![
        set(
            "1080",
            vec![entry(files[1].0, files[1].1)],
            Some((1000, 1299)),
            false,
        ),
        set(
            "1440",
            vec![entry(files[2].0, files[2].1)],
            Some((1300, 1799)),
            false,
        ),
    ];
    release.options = vec![
        set("hide_ip", vec![entry(files[3].0, files[3].1)], None, false),
        set("extra", vec![entry(files[4].0, files[4].1)], None, true),
    ];
    release
}

fn plain() -> Selection {
    Selection::default()
}

/// Stocks and builds a plain pack release whose one file names the release.
fn build_pack(sandbox: &Sandbox, name: &str, id: &str) -> (PackRelease, PackRecord) {
    build_game_pack(sandbox, V2Game::ZeroHour, name, id)
}

/// [`build_pack`] for `game`; the file also names the game.
fn build_game_pack(
    sandbox: &Sandbox,
    game: V2Game,
    name: &str,
    id: &str,
) -> (PackRelease, PackRecord) {
    let data = if game == V2Game::ZeroHour {
        format!("{name} {id}").into_bytes()
    } else {
        format!("{} {name} {id}", game.machine_name()).into_bytes()
    };
    let files: [(&str, &[u8]); 2] = [("Data/INI/pack.ini", &data), ("empty.txt", b"")];
    stock(&sandbox.store(), &files);
    let release = pack_release(name, id, &files);
    let packs = PackFolders::new(&sandbox.paths, game, name).unwrap();
    let (record, _) = packs
        .build(&sandbox.store(), &release, &plain(), &Cancel::new())
        .unwrap();
    (release, record)
}

fn ini_of(folder: &Path) -> String {
    String::from_utf8(fs::read(folder.join("Data").join("INI").join("pack.ini")).unwrap()).unwrap()
}

/// Processes running from fixed image paths, recording every folder asked about.
struct Images {
    images: Vec<PathBuf>,
    asked: Mutex<Vec<PathBuf>>,
}

impl Images {
    fn new(images: Vec<PathBuf>) -> Self {
        Self {
            images,
            asked: Mutex::new(Vec::new()),
        }
    }

    fn asked(&self) -> Vec<PathBuf> {
        self.asked.lock().unwrap().clone()
    }
}

impl ClientProcesses for Images {
    fn runs_from(&self, folder: &Path) -> bool {
        self.asked.lock().unwrap().push(folder.to_path_buf());
        self.images
            .iter()
            .any(|image| image.starts_with(folder) && image != folder)
    }
}

/// Runs only from exactly `folder` (a fault injection for the client swap alone).
struct OnlyFrom(PathBuf);

impl ClientProcesses for OnlyFrom {
    fn runs_from(&self, folder: &Path) -> bool {
        folder == self.0
    }
}

// ---- pack scope (S1) ---------------------------------------------------------------------------

#[test]
fn a_pack_listing_code_anti_cheat_or_client_paths_is_refused_at_parse_time() {
    let ok = [
        fake("GeneralsOnlineGameData/500_900_CommunityPatch_CoreINI.big"),
        fake("Data/Scripts/SkirmishScripts.scb"),
        fake("Data/INI/Object/plugins.ini"),
        fake("readme.txt"),
        fake("Data/LICENSE.txt"),
    ];
    assert!(matches!(
        parse(
            "community_patch",
            &pack_value("community_patch", "1.0", &ok, json!({}))
        ),
        Verdict::Valid(_)
    ));
    let refused = [
        "d3d8.dll",
        "Data/x.EXE",
        "mods/hook.asi",
        "Data/driver.sys",
        "run.bat",
        "EasyAntiCheat/Settings.json",
        "easyanticheat/x.bin",
        "EasyAntiCheat_EOS_Setup.exe",
        "Data/EasyAntiCheat_EOS_Setup.bin",
        "EOSSDK-Win32-Shipping.dll",
        "plugins/genonline_eos/config.json",
        "plugins/easyanticheat/x.ini",
        "Plugins/GoAntiCheat/x.ini",
        "plugins/other/readme.txt",
        "LICENSE-GPL3.txt",
        "THIRD_PARTY_NOTICES.txt",
        "ffmpeg-license.TXT",
        ".genonline-pack.json",
        ".genonline-release.json",
        "Data/a*.big",
        "Data/a?.big",
        "PLUGIN~1/x.ini",
        "EASYAN~1/x.ini",
        "Data/INI~12/x.ini",
        "Data/SKIRMI~1.SCB",
        "../escape.big",
        "C:/abs.big",
    ];
    for path in refused {
        let as_file = pack_value("community_patch", "1.0", &[fake(path)], json!({}));
        let as_variant = pack_value(
            "community_patch",
            "1.0",
            &ok[..1],
            json!({ "variants": [ { "id": "v", "files": [file_json(&fake(path))] } ] }),
        );
        let as_option = pack_value(
            "community_patch",
            "1.0",
            &ok[..1],
            json!({ "options": [ { "id": "o", "files": [file_json(&fake(path))] } ] }),
        );
        for value in [as_file, as_variant, as_option] {
            let verdict = parse("community_patch", &value);
            assert!(
                matches!(verdict, Verdict::Invalid(_)),
                "{path}: {verdict:?}"
            );
        }
    }
}

#[test]
fn excludes_are_accepted_only_for_generals_online_and_stay_in_pack_scope() {
    let files = [fake("Data/INI/a.ini")];
    let exclude = json!({ "exclude": ["Data/Scripts/SkirmishScripts.scb", "Data/Movies/**"] });
    let verdict = parse(
        "community_patch",
        &pack_value("community_patch", "1.0", &files, exclude.clone()),
    );
    assert!(matches!(verdict, Verdict::Invalid(_)), "{verdict:?}");
    let Verdict::Valid(release) = parse(
        "generals_online",
        &pack_value("generals_online", "250103", &files, exclude),
    ) else {
        panic!("generals_online may exclude");
    };
    assert_eq!(
        release.exclude,
        vec![
            "Data\\Scripts\\SkirmishScripts.scb".to_owned(),
            "Data\\Movies\\**".to_owned()
        ]
    );
    for bad in [
        "game.dll",
        "EasyAntiCheat/**",
        "plugins/**",
        "../x",
        "**",
        "Data/*.ini",
        "Data/**/x",
    ] {
        let value = pack_value(
            "generals_online",
            "250103",
            &files,
            json!({ "exclude": [bad] }),
        );
        let verdict = parse("generals_online", &value);
        assert!(matches!(verdict, Verdict::Invalid(_)), "{bad}: {verdict:?}");
    }
}

#[test]
fn variant_and_option_ids_are_safe_unique_and_fit_some_height() {
    let files = [fake("a.big")];
    for extra in [
        json!({ "variants": [ { "id": "v", "files": [] }, { "id": "V", "files": [] } ] }),
        json!({ "options": [ { "id": "o", "files": [] }, { "id": "o", "files": [] } ] }),
        json!({ "variants": [ { "id": "../v", "files": [] } ] }),
        json!({ "variants": [ { "id": "v", "fits": { "min_height": 1300, "max_height": 1000 },
                                "files": [] } ] }),
    ] {
        let verdict = parse(
            "controlbarpro",
            &pack_value("controlbarpro", "1.2", &files, extra),
        );
        assert!(matches!(verdict, Verdict::Invalid(_)), "{verdict:?}");
    }
}

// ---- selection (S2) ----------------------------------------------------------------------------

#[test]
fn a_variant_is_picked_by_height_nearest_or_pinned() {
    let sandbox = Sandbox::new();
    let release = cbp(&sandbox.store());
    let pick = |height: u32, pinned: Option<&str>| {
        let choice = PackChoice {
            variant: pinned.map(str::to_owned),
            ..PackChoice::default()
        };
        select(&release, height, &choice).variant.unwrap()
    };
    assert_eq!(pick(1080, None), "1080");
    assert_eq!(pick(1000, None), "1080");
    assert_eq!(pick(1299, None), "1080");
    assert_eq!(pick(1300, None), "1440");
    assert_eq!(pick(1799, None), "1440");
    // None fits: the nearest by height.
    assert_eq!(pick(720, None), "1080");
    assert_eq!(pick(2160, None), "1440");
    // A pinned variant wins; an unknown pinned id falls back to fitting.
    assert_eq!(pick(1080, Some("1440")), "1440");
    assert_eq!(pick(1440, Some("4k")), "1440");
    assert_eq!(pick(1080, Some("4k")), "1080");
    // Without any `fits`, a release with variants still gets one.
    let mut unfitted = release.clone();
    for variant in &mut unfitted.variants {
        variant.fits = None;
    }
    assert_eq!(
        select(&unfitted, 1080, &PackChoice::default()).variant,
        Some("1080".into())
    );
    // No variants: none.
    let none = pack_release("community_patch", "1.0", &[("a.big", b"a")]);
    assert_eq!(select(&none, 1080, &PackChoice::default()), plain());
}

#[test]
fn options_follow_the_players_choice_else_their_default() {
    let sandbox = Sandbox::new();
    let release = cbp(&sandbox.store());
    let options = |choice: &[(&str, bool)]| {
        let choice = PackChoice {
            variant: None,
            options: choice.iter().map(|(id, on)| ((*id).into(), *on)).collect(),
        };
        select(&release, 1080, &choice).options
    };
    assert_eq!(options(&[]), vec!["extra".to_owned()]);
    assert_eq!(
        options(&[("hide_ip", true), ("extra", false)]),
        vec!["hide_ip".to_owned()]
    );
    assert_eq!(
        options(&[("hide_ip", true), ("unknown", true)]),
        vec!["extra".to_owned(), "hide_ip".to_owned()]
    );
}

// ---- pack folders (S3) -------------------------------------------------------------------------

#[test]
fn a_pack_installs_into_its_id_read_only_and_current_json_names_it() {
    let sandbox = Sandbox::new();
    let (release, record) = build_pack(&sandbox, "community_patch", "1.0.2");
    let packs = PackFolders::new(&sandbox.paths, V2Game::ZeroHour, "community_patch").unwrap();
    assert_eq!(record.folder, "1.0.2");
    assert_eq!(record.sha256, release.manifest_sha256);
    let folder = sandbox
        .paths
        .pack_folders()
        .join("zerohour")
        .join("community_patch")
        .join("1.0.2");
    assert_eq!(packs.folder("1.0.2"), folder);
    assert_eq!(ini_of(&folder), "community_patch 1.0.2");
    assert!(is_read_only(
        &folder.join("Data").join("INI").join("pack.ini")
    ));
    assert!(is_read_only(&folder.join("empty.txt")));
    assert!(folder.join(packs::PACK_IDENTITY_FILE).is_file());
    assert!(!packs.partial("1.0.2").exists());
    // Built, not switched yet.
    assert_eq!(packs.current(), None);
    assert_eq!(packs.switch("1.0.2", &IDLE).unwrap(), None);
    let current: Value = serde_json::from_slice(&fs::read(packs.current_file()).unwrap()).unwrap();
    assert_eq!(current["id"], "1.0.2");
    assert_eq!(current["sha256"], release.manifest_sha256.as_str());
    assert_eq!(current["folder"], "1.0.2");
    assert_eq!(packs.current(), Some(record));
}

#[test]
fn an_interrupted_install_leaves_the_old_release_and_recovery_removes_the_partial() {
    let sandbox = Sandbox::new();
    let store = sandbox.store();
    let packs = PackFolders::new(&sandbox.paths, V2Game::ZeroHour, "community_patch").unwrap();
    build_pack(&sandbox, "community_patch", "1.0.1");
    packs.switch("1.0.1", &IDLE).unwrap();
    let old = packs.current().unwrap();

    let files: [(&str, &[u8]); 2] = [("Data/INI/pack.ini", b"new ini"), ("b.big", b"new big")];
    stock(&store, &files);
    let release = pack_release("community_patch", "1.0.2", &files);
    // Interrupted after the first file: no identity file, no rename.
    let cancel = Cancel::new();
    let result = packs.build_with(&store, &release, &plain(), &cancel, &|from, to| {
        cancel.cancel();
        fs::hard_link(from, to)
    });
    assert!(matches!(result, Err(InstallError::Cancelled)), "{result:?}");
    assert!(packs.partial("1.0.2").is_dir());
    assert!(
        !packs
            .partial("1.0.2")
            .join(packs::PACK_IDENTITY_FILE)
            .exists()
    );
    assert!(!packs.folder("1.0.2").exists());
    assert_eq!(packs.complete("1.0.2"), None);
    assert!(matches!(
        packs.switch("1.0.2", &IDLE),
        Err(InstallError::NotComplete)
    ));
    assert_eq!(packs.current(), Some(old.clone()));
    assert_eq!(ini_of(&packs.folder("1.0.1")), "community_patch 1.0.1");

    // A leftover object part too: start-up recovery clears both.
    fs::write(store.new_part().unwrap(), b"half").unwrap();
    let report = recover_at_startup(&sandbox.paths).unwrap();
    assert_eq!(report.partial_packs, 1);
    assert!(!packs.partial("1.0.2").exists());
    assert_eq!(sandbox.parts(), 0);
    assert_eq!(packs.current(), Some(old));
    assert_eq!(ini_of(&packs.folder("1.0.1")), "community_patch 1.0.1");
    assert!(is_read_only(&store.body_path(&sha(b"new ini")).unwrap()));
}

#[test]
fn rollback_points_current_json_back_to_a_kept_folder() {
    let sandbox = Sandbox::new();
    let packs = PackFolders::new(&sandbox.paths, V2Game::ZeroHour, "generals_online").unwrap();
    let (_, first) = build_pack(&sandbox, "generals_online", "250102");
    packs.switch("250102", &IDLE).unwrap();
    let (_, second) = build_pack(&sandbox, "generals_online", "250103");
    assert_eq!(packs.switch("250103", &IDLE).unwrap(), Some(first.clone()));
    assert_eq!(packs.current(), Some(second.clone()));
    assert_eq!(packs.switch("250102", &IDLE).unwrap(), Some(second));
    assert_eq!(packs.current(), Some(first));
    assert_eq!(ini_of(&packs.folder("250103")), "generals_online 250103");
    assert!(matches!(
        packs.switch("250199", &IDLE),
        Err(InstallError::NotComplete)
    ));
}

#[test]
fn a_different_choice_gets_its_own_folder_and_a_complete_one_is_never_modified() {
    let sandbox = Sandbox::new();
    let store = sandbox.store();
    let release = cbp(&store);
    let packs = PackFolders::new(&sandbox.paths, V2Game::ZeroHour, "controlbarpro").unwrap();
    let at_1080 = select(&release, 1080, &PackChoice::default());
    let at_1440 = select(&release, 1440, &PackChoice::default());
    let (first, report) = packs
        .build(&store, &release, &at_1080, &Cancel::new())
        .unwrap();
    assert_eq!(report.linked, 3);
    let (second, _) = packs
        .build(&store, &release, &at_1440, &Cancel::new())
        .unwrap();
    assert_ne!(first.folder, second.folder);
    assert!(first.folder.starts_with("1.2+") && first.folder.len() == "1.2+".len() + 12);
    assert_eq!(first.folder, at_1080.folder_name("1.2"), "stable");
    assert_eq!(first.variant.as_deref(), Some("1080"));
    assert_eq!(first.options, vec!["extra".to_owned()]);
    let one = packs.folder(&first.folder);
    let two = packs.folder(&second.folder);
    assert!(one.join("340_ControlBarPro1080ZH.big").is_file());
    assert!(!one.join("340_ControlBarPro1440ZH.big").exists());
    assert!(!one.join("339_ControlBarProHideIpZH.big").exists());
    assert!(one.join("338_Extra.big").is_file());
    assert!(two.join("340_ControlBarPro1440ZH.big").is_file());
    // The same choice again reuses the complete folder untouched.
    let marker = fs::read(one.join(packs::PACK_IDENTITY_FILE)).unwrap();
    let modified = fs::metadata(&one).unwrap().modified().unwrap();
    let (again, report) = packs
        .build(&store, &release, &at_1080, &Cancel::new())
        .unwrap();
    assert_eq!(again, first);
    assert_eq!((report.linked, report.copied), (0, 0));
    assert_eq!(
        fs::read(one.join(packs::PACK_IDENTITY_FILE)).unwrap(),
        marker
    );
    assert_eq!(fs::metadata(&one).unwrap().modified().unwrap(), modified);
    // A plain pack folder is the id; the copy fallback is verified like the client's.
    let (_, record) = build_pack(&sandbox, "community_patch", "1.0.2");
    assert_eq!(record.folder, "1.0.2");
    let pinned = PackChoice {
        variant: Some("1440".into()),
        options: [("extra".to_owned(), false)].into(),
    };
    let selection = select(&release, 1080, &pinned);
    let (_, report) = packs
        .build_with(&store, &release, &selection, &Cancel::new(), &|_, _| {
            Err(std::io::Error::other("no links"))
        })
        .unwrap();
    assert_eq!((report.linked, report.copied), (0, 2));
}

#[test]
fn a_running_game_blocks_the_pack_switch_for_every_client_folder() {
    let sandbox = Sandbox::new();
    let packs = PackFolders::new(&sandbox.paths, V2Game::ZeroHour, "community_patch").unwrap();
    build_pack(&sandbox, "community_patch", "1.0.1");
    packs.switch("1.0.1", &IDLE).unwrap();
    let old = fs::read(packs.current_file()).unwrap();
    build_pack(&sandbox, "community_patch", "1.0.2");
    let clients = sandbox.paths.client_folders();
    for image in [
        clients
            .join("live")
            .join("zerohour")
            .join("genonline_zerohour.exe"),
        clients
            .join("test")
            .join("generals")
            .join("genonline_zerohour.exe"),
        clients
            .join("live")
            .join("releases")
            .join("zerohour")
            .join("r1")
            .join("genonline_zerohour.exe"),
    ] {
        let running = Images::new(vec![image]);
        assert!(matches!(
            packs.switch("1.0.2", &running),
            Err(InstallError::GameRunning)
        ));
        assert_eq!(running.asked(), vec![clients.clone()]);
        assert_eq!(fs::read(packs.current_file()).unwrap(), old);
    }
    assert!(matches!(
        packs.switch("1.0.2", &Running(true)),
        Err(InstallError::GameRunning)
    ));
    // A process elsewhere (the retail folder) does not hold the packs.
    let elsewhere = Images::new(vec![sandbox.dir.path().join("retail").join("game.exe")]);
    assert!(packs.switch("1.0.2", &elsewhere).unwrap().is_some());
    assert_eq!(packs.current().unwrap().id, "1.0.2");
}

#[test]
fn a_reused_id_with_other_content_is_rebuilt_unless_it_is_the_current_one() {
    let sandbox = Sandbox::new();
    let store = sandbox.store();
    let packs = PackFolders::new(&sandbox.paths, V2Game::ZeroHour, "community_patch").unwrap();
    let (mut release, _) = build_pack(&sandbox, "community_patch", "1.0.2");
    release.manifest_sha256 = sha(b"another manifest");
    let (record, _) = packs
        .build(&store, &release, &plain(), &Cancel::new())
        .unwrap();
    assert_eq!(packs.complete("1.0.2"), Some(record.clone()));
    packs.switch("1.0.2", &IDLE).unwrap();
    release.manifest_sha256 = sha(b"a third manifest");
    let result = packs.build(&store, &release, &plain(), &Cancel::new());
    assert!(
        matches!(result, Err(InstallError::Integrity(_))),
        "{result:?}"
    );
    assert_eq!(packs.complete("1.0.2"), Some(record));
}

#[test]
fn an_id_windows_reads_as_the_current_folder_never_replaces_it() {
    let sandbox = Sandbox::new();
    let store = sandbox.store();
    let packs = PackFolders::new(&sandbox.paths, V2Game::ZeroHour, "community_patch").unwrap();
    let (_, record) = build_pack(&sandbox, "community_patch", "rel-a");
    packs.switch("rel-a", &IDLE).unwrap();
    for alias in ["REL-A", "rel-a.", "Rel-A.."] {
        let data = format!("community_patch {alias}").into_bytes();
        let files: [(&str, &[u8]); 2] = [("Data/INI/pack.ini", &data), ("empty.txt", b"")];
        stock(&store, &files);
        let release = pack_release("community_patch", alias, &files);
        let result = packs.build(&store, &release, &plain(), &Cancel::new());
        assert!(
            matches!(result, Err(InstallError::Integrity(_))),
            "{alias}: {result:?}"
        );
        assert_eq!(packs.complete("rel-a"), Some(record.clone()), "{alias}");
        assert_eq!(packs.current(), Some(record.clone()), "{alias}");
        assert_eq!(
            ini_of(&packs.folder("rel-a")),
            "community_patch rel-a",
            "{alias}"
        );
    }
}

#[test]
fn a_junction_named_like_a_partial_is_skipped_by_recovery() {
    let sandbox = Sandbox::new();
    let store = sandbox.store();
    let (_, record) = build_pack(&sandbox, "community_patch", "1.0.2");
    let packs = PackFolders::new(&sandbox.paths, V2Game::ZeroHour, "community_patch").unwrap();
    packs.switch("1.0.2", &IDLE).unwrap();
    let outside = sandbox.dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep.txt"), b"keep").unwrap();
    if !junction(&packs.partial("evil"), &outside) {
        return;
    }
    fs::create_dir_all(packs.partial("1.0.3")).unwrap();
    fs::write(packs.partial("1.0.3").join("half.big"), b"half").unwrap();
    assert_eq!(packs.recover(&store).unwrap(), 1);
    assert!(!packs.partial("1.0.3").exists());
    assert_eq!(fs::read(outside.join("keep.txt")).unwrap(), b"keep");
    assert_eq!(packs.current(), Some(record));
    // Start-up recovery goes on past it too.
    fs::create_dir_all(packs.partial("1.0.4")).unwrap();
    assert_eq!(recover_at_startup(&sandbox.paths).unwrap().partial_packs, 1);
    assert!(!packs.partial("1.0.4").exists());
    assert_eq!(fs::read(outside.join("keep.txt")).unwrap(), b"keep");
}

#[test]
fn the_same_pack_name_and_id_for_both_games_do_not_collide() {
    let sandbox = Sandbox::new();
    let store = sandbox.store();
    let zero_hour = PackFolders::new(&sandbox.paths, V2Game::ZeroHour, "generals_online").unwrap();
    let generals = PackFolders::new(&sandbox.paths, V2Game::Generals, "generals_online").unwrap();
    let packs = sandbox.paths.pack_folders();
    assert_eq!(
        zero_hour.dir(),
        packs.join("zerohour").join("generals_online")
    );
    assert_eq!(
        generals.dir(),
        packs.join("generals").join("generals_online")
    );
    assert_eq!(zero_hour.game(), V2Game::ZeroHour);

    let (_, zh_record) = build_game_pack(&sandbox, V2Game::ZeroHour, "generals_online", "250103");
    zero_hour.switch(&zh_record.folder, &IDLE).unwrap();
    let (_, gen_record) = build_game_pack(&sandbox, V2Game::Generals, "generals_online", "250103");
    generals.switch(&gen_record.folder, &IDLE).unwrap();

    // Each game keeps its own folder and current.json with the same name and id.
    assert_eq!(zero_hour.current(), Some(zh_record.clone()));
    assert_eq!(generals.current(), Some(gen_record.clone()));
    assert_eq!(
        ini_of(&zero_hour.folder("250103")),
        "generals_online 250103"
    );
    assert_eq!(
        ini_of(&generals.folder("250103")),
        "generals generals_online 250103"
    );
    // Building Zero Hour's again reuses its folder and leaves Generals' untouched.
    build_game_pack(&sandbox, V2Game::ZeroHour, "generals_online", "250103");
    assert_eq!(
        ini_of(&generals.folder("250103")),
        "generals generals_online 250103"
    );
    assert_eq!(generals.current(), Some(gen_record));

    // Start-up recovery visits the packs of both games.
    for folders in [&zero_hour, &generals] {
        fs::create_dir_all(folders.partial("250104")).unwrap();
    }
    assert_eq!(recover_at_startup(&sandbox.paths).unwrap().partial_packs, 2);
    assert!(!zero_hour.partial("250104").exists());
    assert!(!generals.partial("250104").exists());
    assert_eq!(zero_hour.current(), Some(zh_record));
    let _ = store;
}

#[test]
fn a_junction_inside_packs_is_never_followed() {
    let sandbox = Sandbox::new();
    let store = sandbox.store();
    let outside = sandbox.dir.path().join("outside");
    fs::create_dir_all(outside.join(".1.0.2.partial")).unwrap();
    fs::write(outside.join(".1.0.2.partial").join("keep.txt"), b"keep").unwrap();
    fs::create_dir_all(sandbox.paths.pack_folders().join("zerohour")).unwrap();
    if !junction(
        &sandbox
            .paths
            .pack_folders()
            .join("zerohour")
            .join("community_patch"),
        &outside,
    ) {
        return;
    }
    let files: [(&str, &[u8]); 1] = [("a.big", b"a")];
    stock(&store, &files);
    let release = pack_release("community_patch", "1.0.2", &files);
    let packs = PackFolders::new(&sandbox.paths, V2Game::ZeroHour, "community_patch").unwrap();
    let result = packs.build(&store, &release, &plain(), &Cancel::new());
    assert!(matches!(result, Err(InstallError::Unsafe(_))), "{result:?}");
    assert!(matches!(
        packs.switch("1.0.2", &IDLE),
        Err(InstallError::Unsafe(_)) | Err(InstallError::NotComplete)
    ));
    assert!(matches!(
        packs.recover(&store),
        Err(InstallError::Unsafe(_))
    ));
    assert_eq!(recover_at_startup(&sandbox.paths).unwrap().partial_packs, 0);
    assert_eq!(
        fs::read(outside.join(".1.0.2.partial").join("keep.txt")).unwrap(),
        b"keep"
    );
    assert!(!outside.join("1.0.2").exists());
    assert!(!outside.join("current.json").exists());

    // `packs\` itself a junction: refused too.
    let other = tempfile::tempdir().unwrap();
    let sandbox = Sandbox::new();
    if !junction(&sandbox.paths.pack_folders(), other.path()) {
        return;
    }
    stock(&sandbox.store(), &files);
    let packs = PackFolders::new(&sandbox.paths, V2Game::ZeroHour, "community_patch").unwrap();
    let result = packs.build(&sandbox.store(), &release, &plain(), &Cancel::new());
    assert!(matches!(result, Err(InstallError::Unsafe(_))), "{result:?}");
    assert!(matches!(
        recover_at_startup(&sandbox.paths),
        Err(InstallError::Unsafe(_))
    ));
    assert_eq!(fs::read_dir(other.path()).unwrap().count(), 0);
}

// ---- pack manifest cache (S4) ------------------------------------------------------------------

#[test]
fn a_cached_pack_manifest_is_rechecked_against_its_pin_and_a_tampered_one_is_deleted() {
    let sandbox = Sandbox::new();
    let store = sandbox.store();
    let keys = Keys::generate();
    let body = bytes(&pack_value(
        "community_patch",
        "1.0.2",
        &[fake("a.big")],
        json!({}),
    ));
    let pin = PackPin {
        name: "community_patch".into(),
        id: "1.0.2".into(),
        sha256: sha(&body),
        mandatory: true,
    };
    let read =
        || store.cached_pack_manifest(&pin, V2Game::ZeroHour, &keys.trusted(), launcher(), &[7]);
    assert_eq!(read(), CachedManifest::Missing);
    store
        .cache_pack_manifest(V2Game::ZeroHour, "community_patch", "1.0.2", &body, None)
        .unwrap();
    let path = store
        .dir()
        .join("manifests")
        .join("zerohour")
        .join("pack")
        .join("community_patch")
        .join("1.0.2.json");
    assert_eq!(fs::read(&path).unwrap(), body);
    // The cache is per game: the Generals cache does not hold it.
    assert_eq!(
        store.cached_pack_manifest(&pin, V2Game::Generals, &keys.trusted(), launcher(), &[7]),
        CachedManifest::Missing
    );
    let CachedManifest::Valid(release) = read() else {
        panic!("expected valid");
    };
    assert_eq!(release.manifest_sha256, pin.sha256);

    let mut tampered = body.clone();
    tampered.extend_from_slice(b" ");
    fs::write(&path, &tampered).unwrap();
    assert!(matches!(read(), CachedManifest::Refused(_)));
    assert!(!path.exists());
    assert_eq!(read(), CachedManifest::Missing);

    // A cached signature must verify with a release key.
    let signature = keys.release.sign(&body);
    store
        .cache_pack_manifest(
            V2Game::ZeroHour,
            "community_patch",
            "1.0.2",
            &body,
            Some(&signature),
        )
        .unwrap();
    assert!(matches!(read(), CachedManifest::Valid(_)));
    let signature_path = path.with_file_name("1.0.2.json.minisig");
    fs::write(&signature_path, keys.channel.sign(&body)).unwrap();
    assert!(matches!(read(), CachedManifest::Refused(_)));
    assert!(!path.exists());
    assert!(!signature_path.exists());
    // Caching without a signature removes a stale one.
    store
        .cache_pack_manifest(
            V2Game::ZeroHour,
            "community_patch",
            "1.0.2",
            &body,
            Some(&signature),
        )
        .unwrap();
    store
        .cache_pack_manifest(V2Game::ZeroHour, "community_patch", "1.0.2", &body, None)
        .unwrap();
    assert!(!signature_path.exists());
}

// ---- the whole target (S5) ---------------------------------------------------------------------

type PackFiles<'a> = (&'a str, &'a str, &'a [(&'a str, &'a [u8])]);

/// Serves a signed pointer at `sequence`, its signed client manifest and the given pack
/// manifests (unsigned), with every object, below `prefix`.
fn serve_target(
    server: &Server,
    prefix: &str,
    keys: &Keys,
    sequence: u64,
    client: (&str, &[(&str, &[u8])]),
    packs: &[PackFiles<'_>],
) {
    let (client_id, client_files) = client;
    let entries: Vec<FileEntry> = client_files.iter().map(|(p, d)| entry(p, d)).collect();
    let manifest = bytes(&json!({
        "format": 2, "type": "release", "component": "client", "game": "zerohour",
        "id": client_id,
        "min_launcher": "1.0.15", "data_formats": [7],
        "files": entries.iter().map(file_json).collect::<Vec<_>>(),
    }));
    let mut routes = vec![
        (
            format!("v2/releases/zerohour/client/{client_id}.json"),
            manifest.clone(),
        ),
        (
            format!("v2/releases/zerohour/client/{client_id}.json.minisig"),
            keys.release.sign(&manifest),
        ),
    ];
    let mut pins = Vec::new();
    for (name, id, files) in packs {
        let entries: Vec<FileEntry> = files.iter().map(|(p, d)| entry(p, d)).collect();
        let pack = bytes(&pack_value(name, id, &entries, json!({})));
        pins.push(json!({ "name": name, "id": id, "sha256": sha(&pack), "mandatory": true }));
        routes.push((format!("v2/releases/zerohour/pack/{name}/{id}.json"), pack));
        for (_, data) in *files {
            serve_object(server, prefix, data);
        }
    }
    for (_, data) in client_files {
        serve_object(server, prefix, data);
    }
    let pointer = bytes(&json!({
        "format": 2, "type": "channel", "channel": "live", "game": "zerohour",
        "sequence": sequence,
        "expires": "2027-02-18T12:00:00Z",
        "client": { "id": client_id, "sha256": sha(&manifest) },
        "packs": pins,
    }));
    routes.push(("v2/channels/live/zerohour.json".into(), pointer.clone()));
    routes.push((
        "v2/channels/live/zerohour.json.minisig".into(),
        keys.channel.sign(&pointer),
    ));
    for (path, reply) in routes {
        server.route(&format!("GET {prefix}{path}"), Reply::ok(reply));
    }
}

async fn check(
    server: &Server,
    prefix: &str,
    keys: &Keys,
    sandbox: &Sandbox,
) -> (V2Client, Target) {
    let client = client_for(server, &[prefix]);
    let outcome = client
        .check(
            "live",
            V2Game::ZeroHour,
            &keys.trusted(),
            &SequenceStore::new(&sandbox.paths),
            now(),
            launcher(),
        )
        .await;
    let Outcome::Valid(target) = outcome else {
        panic!("expected valid: {outcome:?}");
    };
    (client, *target)
}

async fn install(
    client: &V2Client,
    target: &Target,
    sandbox: &Sandbox,
    processes: &dyn ClientProcesses,
) -> Result<TargetInstalled, InstallError> {
    install_target(
        client,
        target,
        &sandbox.paths,
        &PackSettings::default(),
        processes,
        &PLENTY,
        &Cancel::new(),
    )
    .await
}

fn exe_of(folder: &Path) -> Vec<u8> {
    fs::read(folder.join("genonline_zerohour.exe")).unwrap()
}

/// Installs a first target: client `c1`, `generals_online` `g1`.
async fn first_install(server: &Server, keys: &Keys, sandbox: &Sandbox) {
    serve_target(
        server,
        "/a/",
        keys,
        1,
        ("c1", &[("genonline_zerohour.exe", b"exe c1")]),
        &[("generals_online", "g1", &[("Data/INI/go.ini", b"go g1")])],
    );
    let (client, target) = check(server, "/a/", keys, sandbox).await;
    install(&client, &target, sandbox, &IDLE).await.unwrap();
}

/// Serves a second target below `/b/`: client `c2`, `generals_online` `g2` and, when asked,
/// `community_patch` `cp1`.
async fn second_target(
    server: &Server,
    keys: &Keys,
    sandbox: &Sandbox,
    with_cp: bool,
) -> (V2Client, Target) {
    let go: PackFiles<'_> = ("generals_online", "g2", &[("Data/INI/go.ini", b"go g2")]);
    let cp: PackFiles<'_> = ("community_patch", "cp1", &[("Data/INI/cp.ini", b"cp cp1")]);
    let packs = if with_cp { vec![go, cp] } else { vec![go] };
    serve_target(
        server,
        "/b/",
        keys,
        2,
        ("c2", &[("genonline_zerohour.exe", b"exe c2")]),
        &packs,
    );
    check(server, "/b/", keys, sandbox).await
}

#[tokio::test]
async fn the_whole_target_installs_every_pack_then_swaps_the_client() {
    let server = Server::start().await;
    let keys = Keys::generate();
    let sandbox = Sandbox::new();
    let shared = body(60, 50_000);
    serve_target(
        &server,
        "/a/",
        &keys,
        1,
        (
            "c1",
            &[
                ("genonline_zerohour.exe", b"exe c1"),
                ("plugins/shared.ini", &shared),
            ],
        ),
        &[
            (
                "generals_online",
                "g1",
                &[
                    ("Data/INI/go.ini", b"go g1"),
                    ("Data/INI/shared.ini", &shared),
                ],
            ),
            ("community_patch", "cp1", &[("Data/INI/cp.ini", b"cp cp1")]),
        ],
    );
    let (client, target) = check(&server, "/a/", &keys, &sandbox).await;
    let processes = Images::new(Vec::new());
    let done = install(&client, &target, &sandbox, &processes)
        .await
        .unwrap();
    // One plan: the shared body once, four distinct objects.
    assert_eq!(done.objects.downloaded, 4);
    assert_eq!(done.client.id, "c1");
    assert!(done.swapped);
    assert_eq!(done.packs.len(), 2);
    let go = PackFolders::new(&sandbox.paths, V2Game::ZeroHour, "generals_online").unwrap();
    let cp = PackFolders::new(&sandbox.paths, V2Game::ZeroHour, "community_patch").unwrap();
    assert_eq!(go.current().unwrap().id, "g1");
    assert_eq!(cp.current().unwrap().id, "cp1");
    assert_eq!(
        fs::read(go.folder("g1").join("Data").join("INI").join("go.ini")).unwrap(),
        b"go g1"
    );
    assert_eq!(exe_of(&sandbox.folders().current()), b"exe c1");
    // Packs were switched (asking about every client folder) before the client swap.
    let clients = sandbox.paths.client_folders();
    let asked = processes.asked();
    assert_eq!(
        asked.last(),
        Some(&clients.join("live").join("zerohour")),
        "{asked:?}"
    );
    assert_eq!(
        asked.iter().filter(|p| **p == clients).count(),
        3,
        "{asked:?}"
    );
    // The manifests are cached.
    for (release, pin) in target.packs.iter().zip(&target.pointer.packs) {
        let cached = sandbox.store().cached_pack_manifest(
            pin,
            V2Game::ZeroHour,
            &keys.trusted(),
            launcher(),
            &[7],
        );
        assert_eq!(cached, CachedManifest::Valid(release.clone()));
    }
    // Installing the same target again changes nothing.
    let again = install(&client, &target, &sandbox, &IDLE).await.unwrap();
    assert!(!again.swapped);
    assert_eq!(again.objects.downloaded, 0);
}

#[tokio::test]
async fn a_pack_failure_leaves_the_old_client_and_every_old_pack_record() {
    let server = Server::start().await;
    let keys = Keys::generate();
    let sandbox = Sandbox::new();
    first_install(&server, &keys, &sandbox).await;
    let go = PackFolders::new(&sandbox.paths, V2Game::ZeroHour, "generals_online").unwrap();
    let old_go = fs::read(go.current_file()).unwrap();
    let (client, target) = second_target(&server, &keys, &sandbox, true).await;
    // community_patch cannot be built: its folder is a file.
    fs::write(
        sandbox
            .paths
            .pack_folders()
            .join("zerohour")
            .join("community_patch"),
        b"in the way",
    )
    .unwrap();
    let result = install(&client, &target, &sandbox, &IDLE).await;
    assert!(result.is_err(), "{result:?}");
    assert_eq!(exe_of(&sandbox.folders().current()), b"exe c1");
    assert_eq!(sandbox.folders().installed().unwrap().id, "c1");
    assert_eq!(fs::read(go.current_file()).unwrap(), old_go);
}

#[tokio::test]
async fn a_running_game_blocks_the_whole_install_and_switches_nothing() {
    let server = Server::start().await;
    let keys = Keys::generate();
    let sandbox = Sandbox::new();
    first_install(&server, &keys, &sandbox).await;
    let go = PackFolders::new(&sandbox.paths, V2Game::ZeroHour, "generals_online").unwrap();
    let old_go = fs::read(go.current_file()).unwrap();
    let (client, target) = second_target(&server, &keys, &sandbox, false).await;
    let running = Images::new(vec![
        sandbox.folders().current().join("genonline_zerohour.exe"),
    ]);
    let result = install(&client, &target, &sandbox, &running).await;
    assert!(
        matches!(result, Err(InstallError::GameRunning)),
        "{result:?}"
    );
    assert_eq!(exe_of(&sandbox.folders().current()), b"exe c1");
    assert_eq!(fs::read(go.current_file()).unwrap(), old_go);
    // Built and kept for later: the new pack folder is complete, not current.
    assert!(go.complete("g2").is_some());
}

#[tokio::test]
async fn a_failed_client_swap_puts_every_pack_record_back() {
    let server = Server::start().await;
    let keys = Keys::generate();
    let sandbox = Sandbox::new();
    first_install(&server, &keys, &sandbox).await;
    let go = PackFolders::new(&sandbox.paths, V2Game::ZeroHour, "generals_online").unwrap();
    let old_go = go.current();
    let (client, target) = second_target(&server, &keys, &sandbox, true).await;
    let swap_refused = OnlyFrom(sandbox.folders().current());
    let result = install(&client, &target, &sandbox, &swap_refused).await;
    assert!(
        matches!(result, Err(InstallError::GameRunning)),
        "{result:?}"
    );
    assert_eq!(exe_of(&sandbox.folders().current()), b"exe c1");
    assert_eq!(go.current(), old_go);
    let cp = PackFolders::new(&sandbox.paths, V2Game::ZeroHour, "community_patch").unwrap();
    assert_eq!(cp.current(), None);
    assert!(!cp.current_file().exists());
}

#[tokio::test]
async fn a_target_with_a_pack_out_of_scope_is_refused_before_any_download() {
    let server = Server::start().await;
    let sandbox = Sandbox::new();
    let client = client_for(&server, &["/a/"]);
    let exe = b"exe".as_slice();
    let mut pack = pack_release("community_patch", "1.0", &[("Data/a.big", b"a")]);
    pack.options = vec![set("hook", vec![entry("d3d8.dll", b"code")], None, false)];
    let target = Target {
        source: url::Url::parse(&server.url("/a/")).unwrap(),
        pointer: Pointer {
            channel: "live".into(),
            game: V2Game::ZeroHour,
            sequence: 1,
            expires: now(),
            client: Pin {
                id: "c1".into(),
                sha256: sha(b"client"),
            },
            packs: Vec::new(),
            stack_crc: Default::default(),
            legacy_identity: None,
        },
        client: client_release("c1", &[("genonline_zerohour.exe", exe)]),
        client_manifest: SignedBytes {
            body: Vec::new(),
            signature: Vec::new(),
        },
        packs: vec![pack],
        pack_manifests: Vec::new(),
    };
    let result = install(&client, &target, &sandbox, &IDLE).await;
    assert!(matches!(result, Err(InstallError::Unsafe(_))), "{result:?}");
    assert!(server.requests().is_empty(), "{:?}", server.requests());
    assert!(!sandbox.paths.content_store().exists());
    assert!(!sandbox.paths.pack_folders().exists());
}

// ---- decoder panic (S6) ------------------------------------------------------------------------

#[tokio::test]
async fn a_decoder_panic_on_one_base_falls_through_to_the_next_base() {
    let server = Server::start().await;
    let sandbox = Sandbox::new();
    let store = sandbox.store();
    let data = body(91, 30_000);
    serve_object(&server, "/a/", &data);
    serve_object(&server, "/b/", &data);
    test_hooks::panic_on(&sha(&data), 1);
    let client = client_for(&server, &["/a/", "/b/"]);
    let report = client
        .fetch_objects(&[entry("x.big", &data)], &store, &PLENTY, &Cancel::new())
        .await
        .unwrap();
    assert_eq!(report.downloaded, 1);
    assert!(store.contains(&sha(&data), data.len() as u64).unwrap());
    assert_eq!(sandbox.parts(), 0);
    assert!(
        server
            .requests()
            .iter()
            .any(|r| r.contains("/b/v2/objects/"))
    );

    // Panicking on every base is an integrity failure, like any corrupt object.
    let other = body(92, 30_000);
    serve_object(&server, "/a/", &other);
    serve_object(&server, "/b/", &other);
    test_hooks::panic_on(&sha(&other), 2);
    let result = client
        .fetch_objects(&[entry("y.big", &other)], &store, &PLENTY, &Cancel::new())
        .await;
    assert!(
        matches!(result, Err(InstallError::Integrity(_))),
        "{result:?}"
    );
    assert_eq!(sandbox.parts(), 0);
}
