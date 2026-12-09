//! A stage folder published into a bucket copy installs again through `delivery`. The sequence only
//! goes up, and a release is never rewritten.

use base64::Engine;
use genonline_launcher::{
    delivery::publish::{self, PublishError, Request},
    delivery::{self, Bucket, ContentKeys, DeliveryError, Target},
    game::detect::Game,
    settings::json::Channel,
    updater::{Cancel, diskspace::SystemFreeSpace},
};
use std::{fs, io::Cursor, io::Read, path::Path};

const DESCRIBE: &str = "2026.11.0-rc.1-14-g1344fe4de0";

pub struct Key {
    secret: minisign::SecretKey,
    pk: minisign::PublicKey,
}

impl Key {
    pub fn generate() -> Self {
        let pair = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
            .unwrap();
        Self {
            secret: pair.sk,
            pk: pair.pk,
        }
    }

    pub fn public(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(self.pk.to_box().unwrap().to_string())
    }

    pub fn sign(&self, data: &[u8]) -> Result<String, String> {
        minisign::sign(None, &self.secret, Cursor::new(data), None, None)
            .map(|signature| signature.to_string())
            .map_err(|error| error.to_string())
    }
}

pub struct DirBucket<'a>(pub &'a Path);

impl Bucket for DirBucket<'_> {
    fn open(&self, key: &str) -> Result<Box<dyn Read>, DeliveryError> {
        match fs::File::open(self.0.join(key)) {
            Ok(file) => Ok(Box::new(file)),
            Err(_) => Err(DeliveryError::NotFound),
        }
    }
}

/// A Zero Hour stage folder whose data file has bytes that compress.
pub fn stage(root: &Path) -> std::path::PathBuf {
    let stage = root.join("stage");
    fs::create_dir_all(stage.join("data")).unwrap();
    fs::create_dir_all(stage.join("plugins/genonline_eos")).unwrap();
    fs::write(stage.join(Game::ZeroHour.client_exe()), vec![7u8; 9000]).unwrap();
    fs::write(
        stage.join("genonline_zerohour_protected.exe"),
        vec![8u8; 4000],
    )
    .unwrap();
    fs::write(
        stage.join("data/genonline_zerohour@2026.11.0.gpk"),
        (0..200_000u32).map(|n| (n % 241) as u8).collect::<Vec<_>>(),
    )
    .unwrap();
    fs::write(stage.join("plugins/genonline_eos/plugin.json"), b"{}").unwrap();
    stage
}

fn request<'a>(stage: &'a Path, out: &'a Path, release: &'a str) -> Request<'a> {
    Request {
        game: Game::ZeroHour,
        release,
        channel: Channel::Test,
        stage,
        out,
        sequence: None,
        replay: None,
        store_plugins: &[],
        expires: None,
        min_launcher: None,
    }
}

fn pointer_sequence(out: &Path) -> u64 {
    let bytes = fs::read(out.join("v1/channels/test/zerohour.json")).unwrap();
    serde_json::from_slice::<delivery::Pointer>(&bytes)
        .unwrap()
        .sequence
}

#[test]
fn a_turned_off_channel_plays_nothing_until_a_release_turns_it_on_again() {
    let (dir, key) = (tempfile::tempdir().unwrap(), Key::generate());
    let stage = stage(dir.path());
    let out = dir.path().join("bucket");
    let sign = |data: &[u8]| key.sign(data);
    publish::publish(&request(&stage, &out, DESCRIBE), Some(&sign)).unwrap();
    let keys = ContentKeys::parse(&[key.public()]).unwrap();
    let bucket = DirBucket(&out);
    let state = || {
        (
            delivery::resolve_pointer(&bucket, &keys, Game::ZeroHour, Channel::Test, true),
            delivery::resolve_disabled(&bucket, &keys, Game::ZeroHour, Channel::Test, false),
        )
    };
    assert_eq!(state(), (true, false));

    let sequence =
        publish::disable(&out, Game::ZeroHour, Channel::Test, None, Some(&sign)).unwrap();
    assert_eq!(sequence, 2);
    assert!(matches!(
        delivery::latest(&bucket, &keys, Game::ZeroHour, Channel::Test),
        Err(DeliveryError::Disabled)
    ));
    assert_eq!(state(), (false, true));
    // A launcher that reads only the release format needs a newer launcher for it.
    let text = fs::read_to_string(out.join("v1/channels/test/zerohour.json")).unwrap();
    assert!(text.contains(r#""format": 2"#) && text.contains(r#""disabled": true"#));
    // The other game and the other channel stay as they were.
    assert!(!delivery::resolve_disabled(
        &bucket,
        &keys,
        Game::Generals,
        Channel::Test,
        false
    ));

    // The next release turns the channel on again, above the disabling sequence.
    let mut again = request(&stage, &out, "2026.11.1");
    again.sequence = None;
    assert_eq!(publish::publish(&again, Some(&sign)).unwrap().sequence, 3);
    assert_eq!(state(), (true, false));
}

#[test]
fn a_published_stage_folder_installs_again_through_the_launcher_code() {
    let (dir, key) = (tempfile::tempdir().unwrap(), Key::generate());
    let stage = stage(dir.path());
    let out = dir.path().join("bucket");
    let published = publish::publish(
        &request(&stage, &out, DESCRIBE),
        Some(&|data| key.sign(data)),
    )
    .unwrap();
    assert_eq!(
        (
            published.sequence,
            published.files,
            published.objects_written
        ),
        (1, 4, 4)
    );

    let installed_to = dir.path().join("zerohour");
    let installed = delivery::install(
        &DirBucket(&out),
        &ContentKeys::parse(&[key.public()]).unwrap(),
        Game::ZeroHour,
        Channel::Test,
        &Target {
            root: &installed_to,
            floor: 0,
            retail: None,
            inside_retail: false,
            space: &SystemFreeSpace,
        },
        &Cancel::new(),
        &|_, _| {},
    )
    .unwrap();
    assert_eq!(
        (installed.release.as_str(), installed.sequence),
        (DESCRIBE, 1)
    );
    let client_exe = Game::ZeroHour.client_exe();
    for relative in [
        client_exe.as_str(),
        "genonline_zerohour_protected.exe",
        "data/genonline_zerohour@2026.11.0.gpk",
        "plugins/genonline_eos/plugin.json",
    ] {
        assert_eq!(
            fs::read(
                installed_to
                    .join("versions")
                    .join(&installed.version)
                    .join(relative)
            )
            .unwrap(),
            fs::read(stage.join(relative)).unwrap(),
            "{relative}"
        );
    }
    // Without a replay identity, the manifest has no field for it and the index has none.
    let index = genonline_launcher::game::versions::Index::read(
        &installed_to.join("versions").join(&installed.version),
    )
    .unwrap();
    assert_eq!(index.replay, None);
}

/// The replay identity rides in the signed manifest and lands in the version's index.
#[test]
fn a_replay_identity_is_published_and_kept_with_the_installed_version() {
    use genonline_launcher::content::replays::{BuildTime, ReplayIdentity};
    let (dir, key) = (tempfile::tempdir().unwrap(), Key::generate());
    let stage = stage(dir.path());
    let out = dir.path().join("bucket");
    let identity = ReplayIdentity {
        exe_crc: 0x09E0_84C5,
        compatible_exe_crcs: vec![0x3B6F_B2CF, 0xF6A4_221B, 0xC418_1EB9],
        build_time: BuildTime::parse_iso("2026-11-23T18:57:51").unwrap(),
    };
    publish::publish(
        &Request {
            replay: Some(identity.clone()),
            store_plugins: &[],
            ..request(&stage, &out, "r1")
        },
        Some(&|data| key.sign(data)),
    )
    .unwrap();
    let manifest = fs::read_to_string(out.join("v1/releases/zerohour/r1/manifest.json")).unwrap();
    assert!(manifest.contains(r#""exe_crc": "09E084C5""#), "{manifest}");
    let installed_to = dir.path().join("zerohour");
    let installed = delivery::install(
        &DirBucket(&out),
        &ContentKeys::parse(&[key.public()]).unwrap(),
        Game::ZeroHour,
        Channel::Test,
        &Target {
            root: &installed_to,
            floor: 0,
            retail: None,
            inside_retail: false,
            space: &SystemFreeSpace,
        },
        &Cancel::new(),
        &|_, _| {},
    )
    .unwrap();
    let index = genonline_launcher::game::versions::Index::read(
        &installed_to.join("versions").join(&installed.version),
    )
    .unwrap();
    assert_eq!(index.replay, Some(identity));
}

/// What the pointer of a published release holds, as the launcher before the expiry and the
/// minimum launcher reads it.
#[derive(serde::Deserialize)]
struct Pointer1224 {
    format: u32,
    release: String,
    manifest_sha256: String,
    sequence: u64,
}

#[test]
fn the_expiry_and_the_minimum_launcher_are_in_the_pointer_only_when_asked_for() {
    let (dir, key) = (tempfile::tempdir().unwrap(), Key::generate());
    let stage = stage(dir.path());
    let sign = |data: &[u8]| key.sign(data);
    let pointer = |out: &Path| -> serde_json::Value {
        serde_json::from_slice(&fs::read(out.join("v1/channels/test/zerohour.json")).unwrap())
            .unwrap()
    };
    let plain = dir.path().join("plain");
    publish::publish(&request(&stage, &plain, "r1"), Some(&sign)).unwrap();
    let plain = pointer(&plain);
    assert!(plain.get("expires").is_none() && plain.get("min_launcher").is_none());

    let asked = dir.path().join("asked");
    let expires = chrono::Utc::now() + chrono::Days::new(30);
    publish::publish(
        &Request {
            expires: Some(expires),
            min_launcher: Some("2026.12.5"),
            ..request(&stage, &asked, "r1")
        },
        Some(&sign),
    )
    .unwrap();
    let asked_bytes = fs::read(asked.join("v1/channels/test/zerohour.json")).unwrap();
    let asked = pointer(&asked);
    assert_eq!(asked["min_launcher"], "2026.12.5");
    assert!(asked["expires"].as_str().is_some());
    // The launcher that does not know the fields still reads the pointer.
    let old: Pointer1224 = serde_json::from_slice(&asked_bytes).unwrap();
    assert_eq!(
        (old.format, old.release.as_str(), old.sequence),
        (1, "r1", 1)
    );
    assert_eq!(old.manifest_sha256.len(), 64);
}

#[test]
fn a_minimum_launcher_that_is_not_a_version_is_not_published() {
    let dir = tempfile::tempdir().unwrap();
    let stage = stage(dir.path());
    let result = publish::publish(
        &Request {
            min_launcher: Some("latest"),
            ..request(&stage, &dir.path().join("bucket"), "r1")
        },
        None,
    );
    assert!(
        matches!(result, Err(PublishError::Invalid(_))),
        "{result:?}"
    );
}

#[test]
fn the_sequence_goes_up_by_one_and_never_down() {
    let dir = tempfile::tempdir().unwrap();
    let stage = stage(dir.path());
    let out = dir.path().join("bucket");
    let publish = |release, sequence| {
        publish::publish(
            &Request {
                sequence,
                ..request(&stage, &out, release)
            },
            None,
        )
    };
    assert_eq!(publish("2026.11.0-rc.1", None).unwrap().sequence, 1);
    // A new build gets the next number, whatever its describe string sorts as.
    fs::write(stage.join("data/extra.txt"), "new").unwrap();
    assert_eq!(
        publish("2026.11.0-rc.1-14-g1344fe4de0", None)
            .unwrap()
            .sequence,
        2
    );
    fs::write(stage.join("data/extra.txt"), "newer").unwrap();
    assert_eq!(
        publish("2026.11.0-rc.1-15-gabcdef0123", Some(10))
            .unwrap()
            .sequence,
        10
    );
    // Equal and lower are refused and leave the pointer as it was.
    for wanted in [10, 9, 1] {
        fs::write(stage.join("data/extra.txt"), format!("x{wanted}")).unwrap();
        let result = publish("2026.11.0-rc.2", Some(wanted));
        assert!(
            matches!(result, Err(PublishError::Invalid(_))),
            "{wanted}: {result:?}"
        );
        assert_eq!(pointer_sequence(&out), 10);
    }
    assert_eq!(publish("2026.11.0-rc.2", None).unwrap().sequence, 11);
}

#[test]
fn a_release_id_is_never_published_twice_with_different_content() {
    let dir = tempfile::tempdir().unwrap();
    let stage = stage(dir.path());
    let out = dir.path().join("bucket");
    publish::publish(&request(&stage, &out, "2026.11.0-rc.1"), None).unwrap();
    // The same stage again is fine: the same manifest, one more sequence.
    let again = publish::publish(&request(&stage, &out, "2026.11.0-rc.1"), None).unwrap();
    assert_eq!((again.sequence, again.objects_written), (2, 0));
    fs::write(stage.join(Game::ZeroHour.client_exe()), vec![1u8; 9000]).unwrap();
    let result = publish::publish(&request(&stage, &out, "2026.11.0-rc.1"), None);
    assert!(
        matches!(result, Err(PublishError::Invalid(_))),
        "{result:?}"
    );
    assert_eq!(pointer_sequence(&out), 2);
}

#[test]
fn files_with_the_same_content_share_one_object() {
    let dir = tempfile::tempdir().unwrap();
    let stage = stage(dir.path());
    fs::write(stage.join("copy.exe"), vec![7u8; 9000]).unwrap();
    let out = dir.path().join("bucket");
    let published = publish::publish(&request(&stage, &out, "r1"), None).unwrap();
    assert_eq!((published.files, published.objects_written), (5, 4));
    assert_eq!(fs::read_dir(out.join("v1/store")).unwrap().count(), 4);
}

#[test]
fn unsigned_publishes_leave_no_signature_and_signed_ones_leave_two() {
    let (dir, key) = (tempfile::tempdir().unwrap(), Key::generate());
    let stage = stage(dir.path());
    let out = dir.path().join("bucket");
    let signatures = || {
        [
            "v1/releases/zerohour/r1/manifest.json.minisig",
            "v1/channels/test/zerohour.json.minisig",
        ]
        .iter()
        .filter(|path| out.join(path).is_file())
        .count()
    };
    publish::publish(&request(&stage, &out, "r1"), None).unwrap();
    assert_eq!(signatures(), 0);
    publish::publish(&request(&stage, &out, "r1"), Some(&|data| key.sign(data))).unwrap();
    assert_eq!(signatures(), 2);
    // A later unsigned publish must not leave a signature that no longer matches.
    publish::publish(&request(&stage, &out, "r1"), None).unwrap();
    assert_eq!(signatures(), 0);
}

#[test]
fn a_stage_that_cannot_be_published_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("bucket");

    let empty = dir.path().join("empty");
    fs::create_dir_all(&empty).unwrap();
    assert!(publish::publish(&request(&empty, &out, "r1"), None).is_err());

    let no_exe = dir.path().join("no_exe");
    fs::create_dir_all(&no_exe).unwrap();
    fs::write(no_exe.join("data.gpk"), "x").unwrap();
    assert!(publish::publish(&request(&no_exe, &out, "r1"), None).is_err());

    // Release ids that are not plain tokens.
    let stage = stage(dir.path());
    for bad in ["", ".hidden", "a/b", "a\\b", "a b", &"x".repeat(65)] {
        let result = publish::publish(&request(&stage, &out, bad), None);
        assert!(matches!(result, Err(PublishError::Invalid(_))), "{bad:?}");
    }
    assert!(!out.exists(), "nothing is written for a refused request");
}

#[test]
fn a_failing_signer_is_reported_and_the_pointer_is_not_left_unsigned() {
    let dir = tempfile::tempdir().unwrap();
    let stage = stage(dir.path());
    let out = dir.path().join("bucket");
    let result = publish::publish(
        &request(&stage, &out, "r1"),
        Some(&|_| Err("the key is locked".to_owned())),
    );
    assert!(matches!(result, Err(PublishError::Invalid(ref text)) if text.contains("locked")));
    // The manifest was written but the pointer, which a launcher follows, was not.
    assert!(!out.join("v1/channels/test/zerohour.json").exists());
}
