//! The v2 publisher (PATCH_FORMAT 10): objects the launcher's decoder accepts, deterministic and
//! never-replaced releases, the client and pack scopes, `promote` and `verify`, and a publish
//! folder served from loopback that the launcher's own check and install accept. Keys are
//! generated in memory; every folder is temporary.

use super::{tools::SigningKey, *};
use crate::{
    paths::AppPaths,
    testutil::Server,
    updater::{
        Cancel,
        v2::{
            ClientFolders, Outcome, PackFolders, SequenceStore, V2Client,
            client_folder::IDENTITY_FILE,
            install::{PackSettings, install_target},
            store_tests::{IDLE, PLENTY},
            tests::fast,
        },
    },
};
use chrono::TimeZone;
use std::{collections::BTreeMap, fs};
use url::Url;

// ---- fixtures --------------------------------------------------------------------------------

impl Signer for SigningKey {
    fn public_key(&self) -> String {
        self.public_line()
    }

    fn sign(&self, data: &[u8], file: &str) -> Result<Vec<u8>, String> {
        SigningKey::sign(self, data, file)
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    release: SigningKey,
    channel: SigningKey,
}

impl Fixture {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            release: SigningKey::generate().unwrap(),
            channel: SigningKey::generate().unwrap(),
        }
    }

    fn publish(&self) -> PathBuf {
        self.dir.path().join("publish")
    }

    fn keys(&self) -> TrustedKeys {
        TrustedKeys::from_lists(&self.release.public_line(), &self.channel.public_line()).unwrap()
    }

    /// A folder `name` below the fixture holding `files`.
    fn folder(&self, name: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let root = self.dir.path().join(name);
        for (path, data) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        }
        root
    }

    fn client(&self, input: &Path, id: &str) -> Result<Published, String> {
        publish_client(
            &self.publish(),
            &client_request(input, id),
            tools::compress,
            &self.release,
        )
    }

    fn pack(
        &self,
        input: &Path,
        name: &str,
        id: &str,
        data_format: u64,
    ) -> Result<Published, String> {
        publish_pack(
            &self.publish(),
            &pack_request(input, name, id, data_format),
            tools::compress,
            None,
        )
    }

    fn promote(&self, client: &str, packs: &[(&str, &str)]) -> Result<Promoted, String> {
        promote(
            &self.publish(),
            &promote_request(client, packs),
            &self.keys(),
            &self.channel,
        )
    }
}

fn created() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 20, 0, 0, 0).unwrap()
}

fn client_request(input: &Path, id: &str) -> ClientRequest {
    ClientRequest {
        input: input.to_owned(),
        game: V2Game::ZeroHour,
        id: id.into(),
        game_exe_crc: "1a2b3c4d".into(),
        data_formats: vec![7],
        min_launcher: Some("1.0.15".into()),
        created: Some(created()),
    }
}

fn pack_request(input: &Path, name: &str, id: &str, data_format: u64) -> PackRequest {
    PackRequest {
        input: input.to_owned(),
        game: V2Game::ZeroHour,
        name: name.into(),
        id: id.into(),
        data_format,
        exclude: Vec::new(),
        variants: Vec::new(),
        options: Vec::new(),
        created: Some(created()),
    }
}

fn promote_request(client: &str, packs: &[(&str, &str)]) -> PromoteRequest {
    PromoteRequest {
        channel: "stage".into(),
        game: V2Game::ZeroHour,
        client: client.into(),
        packs: packs
            .iter()
            .map(|(name, id)| ((*name).to_owned(), (*id).to_owned()))
            .collect(),
        optional: Vec::new(),
        legacy_identity: None,
        created: created(),
        expires: expires_time(None, created()).unwrap(),
        now: created(),
    }
}

const EXE: &[u8] = b"MZ client exe";

fn client_files() -> Vec<(&'static str, &'static [u8])> {
    vec![
        ("genonline_zerohour.exe", EXE),
        ("GameNetworkingSockets.dll", b"dll bytes"),
        ("plugins/genonline_eos/settings.ini", b"[eos]"),
    ]
}

/// Bytes that differ per seed and compress a little.
fn body(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| ((i as u32).wrapping_mul(2_654_435_761) >> 13) as u8 % 17 + seed)
        .collect()
}

/// Every file below `root` as `(relative path with /, bytes)`.
fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    plan::payload_files(root)
        .unwrap()
        .into_iter()
        .map(|(name, path)| (name, fs::read(path).unwrap()))
        .collect()
}

fn problems(findings: &[Finding]) -> Vec<String> {
    findings
        .iter()
        .filter_map(|f| f.problem.as_ref().map(|p| format!("{}: {p}", f.item)))
        .collect()
}

// ---- command line (legacy form unchanged) ------------------------------------------------------

#[test]
fn the_legacy_form_and_the_v2_commands_are_told_apart() {
    let args = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert!(!is_v2_command(&args(&[
        "in",
        "--version",
        "250101",
        "--out",
        "out"
    ])));
    // A legacy input folder named like a command still packs the legacy way.
    assert!(!is_v2_command(&args(&[
        "client",
        "--version",
        "1",
        "--out",
        "o"
    ])));
    for command in COMMANDS {
        assert!(
            is_v2_command(&args(&[command, "--publish", "p"])),
            "{command}"
        );
    }
    assert!(!is_v2_command(&[]));
}

// ---- compression ------------------------------------------------------------------------------

#[test]
fn the_window_stays_within_what_the_decoder_accepts() {
    for (size, log) in [
        (0, 20),
        (1, 20),
        (1 << 20, 20),
        ((1 << 20) + 1, 21),
        (3 << 20, 22),
        (128 << 20, 27),
        ((128 << 20) + 1, 27),
        (u64::MAX, 27),
    ] {
        assert_eq!(window_log(size), log, "{size}");
    }
}

#[test]
fn every_compressed_object_decodes_with_the_launcher_decoder() {
    for size in [0usize, 1, (1 << 20) + 1, (3 << 20) + 5] {
        let data = body(3, size);
        let object = tools::compress(&data, window_log(size as u64)).unwrap();
        // The content size is in the frame header.
        assert_eq!(
            zstd::zstd_safe::get_frame_content_size(&object).ok(),
            Some(Some(size as u64)),
            "{size}"
        );
        let sha = fsutil::sha256_hex_upper(&data);
        let decoded =
            decode_object(&object, size as u64, max_object_size(size as u64), &sha).unwrap();
        assert!(decoded == data, "{size}");
    }
}

// ---- client -----------------------------------------------------------------------------------

#[test]
fn the_same_input_publishes_the_same_bytes() {
    let fixture = Fixture::new();
    let input = fixture.folder("client", &client_files());
    let first = fixture.client(&input, "c1").unwrap();
    assert!(!first.unchanged);
    assert_eq!(first.objects_written, 3);
    let manifest = fs::read(&first.manifest).unwrap();
    assert_eq!(
        first.manifest,
        fixture
            .publish()
            .join("v2/releases/zerohour/client/c1.json")
    );
    // Again into the same folder: nothing changes, nothing is rewritten.
    let signature = fs::read(signature_path(&first.manifest)).unwrap();
    let again = fixture.client(&input, "c1").unwrap();
    assert!(again.unchanged);
    assert_eq!((again.objects_written, again.objects_reused), (0, 3));
    assert_eq!(fs::read(&first.manifest).unwrap(), manifest);
    assert_eq!(
        fs::read(signature_path(&first.manifest)).unwrap(),
        signature
    );
    // Into another folder: the same manifest bytes and objects.
    let other = Fixture {
        dir: tempfile::tempdir().unwrap(),
        release: SigningKey::generate().unwrap(),
        channel: SigningKey::generate().unwrap(),
    };
    let copy = other.client(&input, "c1").unwrap();
    assert_eq!(fs::read(&copy.manifest).unwrap(), manifest);
    assert_eq!(copy.sha256, first.sha256);
    assert_eq!(
        tree(&other.publish().join("v2/objects")),
        tree(&fixture.publish().join("v2/objects"))
    );
    // The fields the launcher reads.
    let value: Value = serde_json::from_slice(&manifest).unwrap();
    assert_eq!(value["game"], "zerohour");
    assert_eq!(value["created"], "2026-11-20T00:00:00Z");
    assert_eq!(
        value["crc"]["exe_file_crc32"],
        format!("{:08X}", fsutil::crc32_bytes(EXE))
    );
    assert_eq!(value["crc"]["game_exe"], "1A2B3C4D");
    let text = String::from_utf8(manifest).unwrap();
    assert!(text.find("\"format\"").unwrap() < text.find("\"files\"").unwrap());
}

#[test]
fn created_comes_from_the_flag_or_source_date_epoch_never_the_clock() {
    assert_eq!(created_time(None, None).unwrap(), None);
    assert_eq!(
        created_time(None, Some("1795132800")).unwrap(),
        Some(Utc.with_ymd_and_hms(2026, 11, 20, 0, 0, 0).unwrap())
    );
    assert_eq!(
        created_time(Some("2026-11-21T10:00:00Z"), Some("1795132800")).unwrap(),
        Some(Utc.with_ymd_and_hms(2026, 11, 21, 10, 0, 0).unwrap())
    );
    assert!(created_time(Some("yesterday"), None).is_err());
    assert!(created_time(None, Some("-")).is_err());
}

#[test]
fn a_published_release_is_never_replaced() {
    let fixture = Fixture::new();
    let input = fixture.folder("client", &client_files());
    let first = fixture.client(&input, "c1").unwrap();
    let manifest = fs::read(&first.manifest).unwrap();
    fs::write(input.join("GameNetworkingSockets.dll"), b"other dll").unwrap();
    let error = fixture.client(&input, "c1").unwrap_err();
    assert!(error.contains("already exists"), "{error}");
    assert_eq!(fs::read(&first.manifest).unwrap(), manifest);
    // Another id is a new release.
    fixture.client(&input, "c2").unwrap();
}

#[test]
fn an_existing_object_is_verified_not_rewritten() {
    let fixture = Fixture::new();
    let input = fixture.folder("client", &client_files());
    let first = fixture.client(&input, "c1").unwrap();
    let value: Value = serde_json::from_slice(&fs::read(&first.manifest).unwrap()).unwrap();
    let sha = value["files"][0]["sha256"].as_str().unwrap().to_owned();
    let object = object_path(&fixture.publish(), &sha);
    fs::write(&object, b"not zstd").unwrap();
    let error = fixture.client(&input, "c2").unwrap_err();
    assert!(error.contains("existing object"), "{error}");
    assert_eq!(fs::read(&object).unwrap(), b"not zstd");
}

#[test]
fn the_client_refuses_files_outside_its_scope_and_the_identity_files() {
    for extra in [
        "Data/INI/Weapon.ini",
        ".genonline-release.json",
        ".genonline-pack.json",
        ".GENONLINE-RELEASE.JSON",
    ] {
        let fixture = Fixture::new();
        let mut files = client_files();
        files.push((extra, b"x"));
        let input = fixture.folder("client", &files);
        let error = fixture.client(&input, "c1").unwrap_err();
        assert!(error.contains(extra), "{extra}: {error}");
        assert!(!fixture.publish().exists(), "{extra}");
    }
}

#[test]
fn the_client_must_hold_its_game_exe() {
    let fixture = Fixture::new();
    let input = fixture.folder("client", &[("GameNetworkingSockets.dll", b"dll")]);
    let error = fixture.client(&input, "c1").unwrap_err();
    assert!(error.contains("genonline_zerohour.exe"), "{error}");
    // The other game's exe does not count.
    let input = fixture.folder("generals", &client_files());
    let mut request = client_request(&input, "c1");
    request.game = V2Game::Generals;
    let error = publish_client(
        &fixture.publish(),
        &request,
        tools::compress,
        &fixture.release,
    )
    .unwrap_err();
    assert!(error.contains("genonline_generals.exe"), "{error}");
    assert!(!fixture.publish().exists());
}

// ---- pack -------------------------------------------------------------------------------------

#[test]
fn the_pack_keeps_to_the_pack_scope() {
    for (extra, expected) in [
        ("plugins/x.ini", "plugins"),
        ("bin/tool.dll", "executable"),
        (".genonline-pack.json", "reserved"),
    ] {
        let fixture = Fixture::new();
        let input = fixture.folder("pack", &[("Data/INI/go.ini", b"go"), (extra, b"x")]);
        let error = fixture
            .pack(&input, "generals_online", "g1", 7)
            .unwrap_err();
        assert!(error.contains(expected), "{extra}: {error}");
        assert!(!fixture.publish().exists(), "{extra}");
    }
    // Only generals_online may exclude.
    let fixture = Fixture::new();
    let input = fixture.folder("pack", &[("Data/INI/cp.ini", b"cp")]);
    let mut request = pack_request(&input, "community_patch", "1", 7);
    request.exclude = vec!["Data/INI/old.ini".into()];
    let error = publish_pack(&fixture.publish(), &request, tools::compress, None).unwrap_err();
    assert!(error.contains("exclude"), "{error}");
}

#[test]
fn pack_variants_and_options_take_their_files_from_the_folder() {
    let fixture = Fixture::new();
    let input = fixture.folder(
        "pack",
        &[
            ("340_ControlBarProZH.big", b"base"),
            ("340_ControlBarPro1080ZH.big", b"1080"),
            ("339_ControlBarProHideIpZH.big", b"hide"),
        ],
    );
    let mut request = pack_request(&input, "controlbarpro", "1.2", 7);
    request.variants = serde_json::from_value(serde_json::json!([
        { "id": "1080", "label": "1080p", "fits": { "min_height": 1000, "max_height": 1299 },
          "files": ["340_ControlBarPro1080ZH.big"] }
    ]))
    .unwrap();
    request.options = serde_json::from_value(serde_json::json!([
        { "id": "hide_ip", "label": "Hide IP", "files": ["339_ControlBarProHideIpZH.big"] }
    ]))
    .unwrap();
    let published = publish_pack(&fixture.publish(), &request, tools::compress, None).unwrap();
    assert_eq!(
        published.manifest,
        fixture
            .publish()
            .join("v2/releases/zerohour/pack/controlbarpro/1.2.json")
    );
    assert!(!signature_path(&published.manifest).exists());
    let value: Value = serde_json::from_slice(&fs::read(&published.manifest).unwrap()).unwrap();
    assert_eq!(value["files"].as_array().unwrap().len(), 1);
    assert_eq!(
        value["variants"][0]["files"][0]["path"],
        "340_ControlBarPro1080ZH.big"
    );
    assert_eq!(value["options"][0]["default"], false);
    // A set naming a file the folder lacks is refused.
    request.id = "1.3".into();
    request.options[0].files = vec!["missing.big".into()];
    let error = publish_pack(&fixture.publish(), &request, tools::compress, None).unwrap_err();
    assert!(error.contains("missing.big"), "{error}");
}

// ---- promote ----------------------------------------------------------------------------------

/// A client `c1` and a `generals_online` pack `g1` (data format 7).
fn publish_set(fixture: &Fixture) {
    let client = fixture.folder("client", &client_files());
    fixture.client(&client, "c1").unwrap();
    let pack = fixture.folder("pack", &[("Data/INI/go.ini", b"go g1")]);
    fixture.pack(&pack, "generals_online", "g1", 7).unwrap();
}

#[test]
fn promote_numbers_the_sequence_from_the_previous_pointer() {
    let fixture = Fixture::new();
    publish_set(&fixture);
    let first = fixture.promote("c1", &[("generals_online", "g1")]).unwrap();
    assert_eq!(first.sequence, 1);
    assert_eq!(
        first.pointer,
        fixture.publish().join("v2/channels/stage/zerohour.json")
    );
    let body = fs::read(&first.pointer).unwrap();
    let signature = fs::read(signature_path(&first.pointer)).unwrap();
    let pointer = parse_pointer(
        &body,
        &signature,
        &fixture.keys(),
        "stage",
        V2Game::ZeroHour,
    )
    .unwrap();
    assert_eq!(pointer.client.id, "c1");
    assert_eq!(pointer.packs[0].id, "g1");
    assert!(pointer.packs[0].mandatory);
    assert_eq!(
        pointer.expires,
        Utc.with_ymd_and_hms(2027, 2, 18, 0, 0, 0).unwrap()
    );

    let pack = fixture.folder("pack2", &[("Data/INI/go.ini", b"go g2")]);
    fixture.pack(&pack, "generals_online", "g2", 7).unwrap();
    let second = fixture.promote("c1", &[("generals_online", "g2")]).unwrap();
    assert_eq!(second.sequence, 2);
    assert!(
        second
            .diff
            .iter()
            .any(|line| line.contains("g1") && line.contains("g2")),
        "{:?}",
        second.diff
    );
}

#[test]
fn promote_refuses_a_missing_or_invalid_release_and_a_data_format_mismatch() {
    let fixture = Fixture::new();
    publish_set(&fixture);
    let pointer = pointer_path(&fixture.publish(), "stage", V2Game::ZeroHour);
    // Missing releases.
    let error = fixture
        .promote("c9", &[("generals_online", "g1")])
        .unwrap_err();
    assert!(error.contains("c9"), "{error}");
    let error = fixture
        .promote("c1", &[("generals_online", "g9")])
        .unwrap_err();
    assert!(error.contains("g9"), "{error}");
    // A pack the client cannot load.
    let pack = fixture.folder("pack9", &[("Data/INI/cp.ini", b"cp")]);
    fixture.pack(&pack, "community_patch", "cp9", 9).unwrap();
    let error = fixture
        .promote("c1", &[("community_patch", "cp9")])
        .unwrap_err();
    assert!(error.contains("data format 9"), "{error}");
    // A client manifest that no longer matches its signature.
    let client = client_path(&fixture.publish(), V2Game::ZeroHour, "c1");
    let mut bytes = fs::read(&client).unwrap();
    bytes.push(b' ');
    fs::write(&client, bytes).unwrap();
    let error = fixture
        .promote("c1", &[("generals_online", "g1")])
        .unwrap_err();
    assert!(error.contains("signature"), "{error}");
    // An unknown channel.
    let mut request = promote_request("c1", &[]);
    request.channel = "test".into();
    assert!(
        promote(
            &fixture.publish(),
            &request,
            &fixture.keys(),
            &fixture.channel
        )
        .is_err()
    );
    assert!(!pointer.exists());
}

#[test]
fn promote_refuses_an_optional_name_in_another_case_and_an_already_expired_pointer() {
    let fixture = Fixture::new();
    publish_set(&fixture);
    let pointer = pointer_path(&fixture.publish(), "stage", V2Game::ZeroHour);
    // An --optional name must be one of the --pack names exactly: a name that differs only in
    // case is refused, never silently left mandatory.
    let mut request = promote_request("c1", &[("generals_online", "g1")]);
    request.optional = vec!["Generals_Online".into()];
    let error = promote(
        &fixture.publish(),
        &request,
        &fixture.keys(),
        &fixture.channel,
    )
    .unwrap_err();
    assert!(error.contains("Generals_Online"), "{error}");
    // A pointer that would already be expired when it is published.
    let mut request = promote_request("c1", &[("generals_online", "g1")]);
    request.now = request.expires;
    let error = promote(
        &fixture.publish(),
        &request,
        &fixture.keys(),
        &fixture.channel,
    )
    .unwrap_err();
    assert!(error.contains("expire"), "{error}");
    assert!(!pointer.exists());
}

#[test]
fn an_optional_pack_is_pinned_as_not_mandatory() {
    let fixture = Fixture::new();
    publish_set(&fixture);
    let mut request = promote_request("c1", &[("generals_online", "g1")]);
    request.optional = vec!["generals_online".into()];
    promote(
        &fixture.publish(),
        &request,
        &fixture.keys(),
        &fixture.channel,
    )
    .unwrap();
    let pointer = pointer_path(&fixture.publish(), "stage", V2Game::ZeroHour);
    let value: serde_json::Value = serde_json::from_slice(&fs::read(pointer).unwrap()).unwrap();
    assert_eq!(value["packs"][0]["mandatory"], serde_json::json!(false));
}

// ---- verify -----------------------------------------------------------------------------------

#[test]
fn verify_catches_a_tampered_object_and_a_tampered_manifest() {
    let fixture = Fixture::new();
    publish_set(&fixture);
    fixture.promote("c1", &[("generals_online", "g1")]).unwrap();
    let now = created();
    let findings = verify(&fixture.publish(), &fixture.keys(), now);
    assert_eq!(problems(&findings), Vec::<String>::new());
    assert!(findings.iter().any(|f| f.item.contains("stage/zerohour")));

    // An object replaced by another valid frame.
    let pack = client_path(&fixture.publish(), V2Game::ZeroHour, "c1");
    let value: Value = serde_json::from_slice(&fs::read(&pack).unwrap()).unwrap();
    let sha = value["files"][0]["sha256"].as_str().unwrap().to_owned();
    let object = object_path(&fixture.publish(), &sha);
    let original = fs::read(&object).unwrap();
    fs::write(&object, tools::compress(b"MZ evil exe!!", 20).unwrap()).unwrap();
    let found = problems(&verify(&fixture.publish(), &fixture.keys(), now));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains(&sha), "{found:?}");
    fs::write(&object, original).unwrap();

    // A pack manifest edited after promote: the pointer's pin no longer matches.
    let manifest = pack_path(
        &fixture.publish(),
        V2Game::ZeroHour,
        "generals_online",
        "g1",
    );
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(
        &manifest,
        text.replace("\"data_format\": 7", "\"data_format\": 6"),
    )
    .unwrap();
    let found = problems(&verify(&fixture.publish(), &fixture.keys(), now));
    assert!(
        found
            .iter()
            .any(|p| p.contains("pointer") && p.contains("SHA-256")),
        "{found:?}"
    );
    fs::write(&manifest, text).unwrap();

    // A client manifest edited: its signature fails.
    let client = client_path(&fixture.publish(), V2Game::ZeroHour, "c1");
    let text = fs::read_to_string(&client).unwrap();
    fs::write(&client, text.replace("1A2B3C4D", "1A2B3C4E")).unwrap();
    let found = problems(&verify(&fixture.publish(), &fixture.keys(), now));
    assert!(
        found
            .iter()
            .any(|p| p.contains("client zerohour/c1") && p.contains("signature")),
        "{found:?}"
    );
    // Another channel key does not verify the pointer.
    let other = TrustedKeys::from_lists(
        &fixture.release.public_line(),
        &SigningKey::generate().unwrap().public_line(),
    )
    .unwrap();
    let found = problems(&verify(&fixture.publish(), &other, now));
    assert!(found.iter().any(|p| p.contains("pointer")), "{found:?}");
}

// ---- end to end -------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_published_folder_installs_through_the_launcher() {
    let fixture = Fixture::new();
    let big = body(5, (1 << 20) + 17);
    let mut files = client_files();
    files.push(("plugins/genonline_eos/blob.bin", &big));
    let client = fixture.folder("client", &files);
    fixture.client(&client, "c1").unwrap();
    let pack = fixture.folder(
        "pack",
        &[("Data/INI/go.ini", b"go g1"), ("Maps/Empty.txt", b"")],
    );
    fixture.pack(&pack, "generals_online", "g1", 7).unwrap();
    fixture.promote("c1", &[("generals_online", "g1")]).unwrap();
    assert_eq!(
        problems(&verify(&fixture.publish(), &fixture.keys(), created())),
        Vec::<String>::new()
    );

    let server = Server::start().await;
    server.serve_dir("/cdn/", &fixture.publish());
    let v2 = V2Client::loopback(&[Url::parse(&server.url("/cdn/")).unwrap()], fast());
    let sandbox = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(sandbox.path());
    fs::create_dir_all(paths.local_root()).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 11, 20, 12, 0, 0).unwrap();
    let outcome = v2
        .check(
            "stage",
            V2Game::ZeroHour,
            &fixture.keys(),
            &SequenceStore::new(&paths),
            now,
            crate::selfupdate::Version::parse("1.0.15").unwrap(),
        )
        .await;
    let Outcome::Valid(target) = outcome else {
        panic!("expected valid: {outcome:?}");
    };
    install_target(
        &v2,
        &target,
        &paths,
        &PackSettings::default(),
        &IDLE,
        &PLENTY,
        &Cancel::new(),
    )
    .await
    .unwrap();

    let folders = ClientFolders::new(&paths, "stage", V2Game::ZeroHour).unwrap();
    let mut installed = tree(&folders.current());
    installed.remove(IDENTITY_FILE);
    assert_eq!(installed, tree(&client));
    let packs = PackFolders::new(&paths, V2Game::ZeroHour, "generals_online").unwrap();
    let mut installed = tree(&packs.folder(&packs.current().unwrap().folder));
    installed.retain(|name, _| !name.starts_with('.'));
    assert_eq!(installed, tree(&pack));
}
