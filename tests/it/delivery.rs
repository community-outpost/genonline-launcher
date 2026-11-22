//! The delivery of the new clients: a signed release in an in-memory bucket installs into a game
//! folder, and anything that is not signed, not whole or not safe installs nothing.

use base64::Engine;
use generals_online_prototype::{
    delivery::{self, Bucket, ContentKeys, DeliveryError, Marker, Target},
    detect::Game,
    settings::json::Channel,
    updater::Cancel,
};
use sha2::{Digest, Sha256};
use std::{cell::RefCell, collections::HashMap, io::Cursor, io::Read, path::Path};

struct Key {
    secret: minisign::SecretKey,
    pk: minisign::PublicKey,
}

impl Key {
    fn generate() -> Self {
        let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        Self {
            secret: pair.sk,
            pk: pair.pk,
        }
    }

    fn public(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(self.pk.to_box().unwrap().to_string())
    }

    fn sign(&self, data: &[u8]) -> Vec<u8> {
        minisign::sign(Some(&self.pk), &self.secret, Cursor::new(data), None, None)
            .unwrap()
            .to_string()
            .into_bytes()
    }
}

fn sha(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[derive(Default)]
struct FakeBucket {
    objects: RefCell<HashMap<String, Vec<u8>>>,
    opened: RefCell<Vec<String>>,
}

impl Bucket for FakeBucket {
    fn open(&self, key: &str) -> Result<Box<dyn Read>, DeliveryError> {
        self.opened.borrow_mut().push(key.to_owned());
        self.objects
            .borrow()
            .get(key)
            .map(|bytes| Box::new(Cursor::new(bytes.clone())) as Box<dyn Read>)
            .ok_or(DeliveryError::NotFound)
    }
}

impl FakeBucket {
    fn put(&self, key: &str, bytes: Vec<u8>) {
        self.objects.borrow_mut().insert(key.to_owned(), bytes);
    }

    fn put_signed(&self, key: &str, bytes: &[u8], signer: &Key) {
        self.put(key, bytes.to_vec());
        self.put(&format!("{key}.minisig"), signer.sign(bytes));
    }

    fn put_object(&self, content: &[u8]) {
        let packed =
            ruzstd::encoding::compress_to_vec(content, ruzstd::encoding::CompressionLevel::Fastest);
        self.put(&format!("v1/store/{}", sha(content)), packed);
    }
}

const RELEASE: &str = "2026.11.0-rc.1";

fn files() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("genonline_zerohour.exe", vec![7u8; 5000]),
        ("genonline_zerohour_protected.exe", vec![8u8; 3000]),
        (
            "data/genonline_zerohour@2026.11.0.gpk",
            (0..70_000u32).map(|n| (n % 251) as u8).collect(),
        ),
        ("plugins/genonline_eos/plugin.json", b"{}".to_vec()),
    ]
}

/// A release of Zero Hour on the test channel, signed by `signer`.
fn publish(bucket: &FakeBucket, signer: &Key, files: &[(&str, Vec<u8>)]) {
    let entries: Vec<_> = files
        .iter()
        .map(|(path, content)| {
            bucket.put_object(content);
            serde_json::json!({ "path": path, "sha256": sha(content), "size": content.len() })
        })
        .collect();
    let manifest = serde_json::json!({
        "format": 1, "game": "zerohour", "release": RELEASE, "files": entries
    })
    .to_string();
    bucket.put_signed(
        &format!("v1/releases/zerohour/{RELEASE}/manifest.json"),
        manifest.as_bytes(),
        signer,
    );
    let pointer = serde_json::json!({
        "format": 1, "release": RELEASE, "manifest_sha256": sha(manifest.as_bytes()), "sequence": 1
    })
    .to_string();
    bucket.put_signed("v1/channels/test/zerohour.json", pointer.as_bytes(), signer);
}

fn run(
    bucket: &FakeBucket,
    key: &Key,
    folder: &Path,
) -> Result<delivery::Installed, DeliveryError> {
    delivery::install(
        bucket,
        &ContentKeys::parse(&[key.public()]).unwrap(),
        Game::ZeroHour,
        Channel::Test,
        &Target { folder, floor: 0 },
        &Cancel::new(),
        &|_, _| {},
    )
}

fn leftovers(folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "gdl") {
                found.push(path.display().to_string());
            }
        }
    }
    found
}

#[test]
fn a_signed_release_installs_every_file_and_leaves_no_partial_download() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    publish(&bucket, &key, &files());
    let folder = dir.path().join("zerohour");
    let progress = RefCell::new(Vec::new());
    let installed = delivery::install(
        &bucket,
        &ContentKeys::parse(&[key.public()]).unwrap(),
        Game::ZeroHour,
        Channel::Test,
        &Target {
            folder: &folder,
            floor: 0,
        },
        &Cancel::new(),
        &|done, total| progress.borrow_mut().push((done, total)),
    )
    .unwrap();
    assert_eq!(installed.release, RELEASE);
    assert_eq!(installed.written, 4);
    for (path, content) in files() {
        assert_eq!(std::fs::read(folder.join(path)).unwrap(), content, "{path}");
    }
    assert!(leftovers(&folder).is_empty());
    let total: u64 = files()
        .iter()
        .map(|(_, content)| content.len() as u64)
        .sum();
    assert_eq!(progress.borrow().last(), Some(&(total, total)));
    // The client exe is the last object fetched, so a folder that has it is whole.
    let order: Vec<_> = bucket
        .opened
        .borrow()
        .iter()
        .filter(|key| key.starts_with("v1/store/"))
        .cloned()
        .collect();
    assert_eq!(
        order.last().unwrap(),
        &format!("v1/store/{}", sha(&files()[0].1))
    );
}

#[test]
fn a_second_install_downloads_only_what_changed() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    let mut release = files();
    publish(&bucket, &key, &release);
    let folder = dir.path().join("zerohour");
    run(&bucket, &key, &folder).unwrap();
    assert_eq!(run(&bucket, &key, &folder).unwrap().written, 0);
    release[2].1[10] ^= 0xFF;
    publish(&bucket, &key, &release);
    assert_eq!(run(&bucket, &key, &folder).unwrap().written, 1);
    assert_eq!(
        std::fs::read(folder.join(release[2].0)).unwrap(),
        release[2].1
    );
}

#[test]
fn a_release_signed_by_another_key_installs_nothing() {
    let (bucket, signer, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    publish(&bucket, &signer, &files());
    let trusted = Key::generate();
    let folder = dir.path().join("zerohour");
    assert!(matches!(
        run(&bucket, &trusted, &folder),
        Err(DeliveryError::Signature(_))
    ));
    assert!(!folder.exists() || std::fs::read_dir(&folder).unwrap().next().is_none());
}

#[test]
fn the_next_key_also_verifies() {
    let (bucket, next, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    publish(&bucket, &next, &files());
    let keys = ContentKeys::parse(&[Key::generate().public(), next.public()]).unwrap();
    let installed = delivery::install(
        &bucket,
        &keys,
        Game::ZeroHour,
        Channel::Test,
        &Target {
            folder: &dir.path().join("zerohour"),
            floor: 0,
        },
        &Cancel::new(),
        &|_, _| {},
    );
    assert!(installed.is_ok(), "{installed:?}");
}

#[test]
fn without_a_content_key_nothing_is_trusted() {
    assert!(matches!(ContentKeys::parse(&[]), Err(DeliveryError::NoKey)));
    assert!(matches!(
        ContentKeys::parse(&["not a key".to_owned()]),
        Err(DeliveryError::NoKey)
    ));
}

#[test]
fn a_manifest_that_is_not_the_one_the_pointer_names_is_refused() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    publish(&bucket, &key, &files());
    // A correctly signed manifest of an older, different build.
    let other = serde_json::json!({
        "format": 1, "game": "zerohour", "release": RELEASE,
        "files": [{ "path": "genonline_zerohour.exe", "sha256": sha(b"x"), "size": 1 }]
    })
    .to_string();
    bucket.put_signed(
        &format!("v1/releases/zerohour/{RELEASE}/manifest.json"),
        other.as_bytes(),
        &key,
    );
    let result = run(&bucket, &key, &dir.path().join("zerohour"));
    assert!(
        matches!(result, Err(DeliveryError::Invalid(_))),
        "{result:?}"
    );
}

#[test]
fn a_path_that_leaves_the_game_folder_or_hides_a_stream_is_refused() {
    for bad in [
        "../evil.dll",
        "data/../../evil.dll",
        "/evil.dll",
        "C:/evil.dll",
        "data\\evil.dll",
        "genonline_zerohour.exe:stream",
        "data/trailing.",
        "",
    ] {
        let (bucket, key, dir) = (
            FakeBucket::default(),
            Key::generate(),
            tempfile::tempdir().unwrap(),
        );
        let mut release = files();
        release.push((bad, b"x".to_vec()));
        publish(&bucket, &key, &release);
        let folder = dir.path().join("zerohour");
        let result = run(&bucket, &key, &folder);
        assert!(
            matches!(result, Err(DeliveryError::Invalid(_))),
            "{bad}: {result:?}"
        );
        assert!(!dir.path().join("evil.dll").exists());
    }
}

#[test]
fn a_release_without_the_client_exe_is_refused() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    publish(&bucket, &key, &files()[1..]);
    let result = run(&bucket, &key, &dir.path().join("zerohour"));
    assert!(
        matches!(result, Err(DeliveryError::Invalid(_))),
        "{result:?}"
    );
}

#[test]
fn an_object_that_does_not_match_its_hash_leaves_the_old_file_and_no_partial_download() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    let release = files();
    publish(&bucket, &key, &release);
    let folder = dir.path().join("zerohour");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("genonline_zerohour.exe"), b"old").unwrap();
    // The object under the exe's hash holds other bytes of the same size.
    let packed = ruzstd::encoding::compress_to_vec(
        &[1u8; 5000][..],
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    bucket.put(&format!("v1/store/{}", sha(&release[0].1)), packed);
    let result = run(&bucket, &key, &folder);
    assert!(
        matches!(result, Err(DeliveryError::Invalid(_))),
        "{result:?}"
    );
    assert_eq!(
        std::fs::read(folder.join("genonline_zerohour.exe")).unwrap(),
        b"old"
    );
    assert!(leftovers(&folder).is_empty());
}

#[test]
fn an_object_larger_than_listed_is_refused() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    let release = files();
    publish(&bucket, &key, &release);
    let folder = dir.path().join("zerohour");
    let packed = ruzstd::encoding::compress_to_vec(
        &[7u8; 9000][..],
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    bucket.put(&format!("v1/store/{}", sha(&release[0].1)), packed);
    assert!(matches!(
        run(&bucket, &key, &folder),
        Err(DeliveryError::Invalid(_))
    ));
    assert!(leftovers(&folder).is_empty());
}

#[test]
fn a_cancelled_install_stops_and_leaves_no_partial_download() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    publish(&bucket, &key, &files());
    let cancel = Cancel::new();
    cancel.cancel();
    let folder = dir.path().join("zerohour");
    let result = delivery::install(
        &bucket,
        &ContentKeys::parse(&[key.public()]).unwrap(),
        Game::ZeroHour,
        Channel::Test,
        &Target {
            folder: &folder,
            floor: 0,
        },
        &cancel,
        &|_, _| {},
    );
    assert!(
        matches!(result, Err(DeliveryError::Cancelled)),
        "{result:?}"
    );
    assert!(leftovers(&folder).is_empty());
    assert!(!folder.join("genonline_zerohour.exe").exists());
}

#[test]
fn the_live_pointer_is_not_the_test_pointer() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    publish(&bucket, &key, &files());
    let result = delivery::install(
        &bucket,
        &ContentKeys::parse(&[key.public()]).unwrap(),
        Game::ZeroHour,
        Channel::Live,
        &Target {
            folder: &dir.path().join("zerohour"),
            floor: 0,
        },
        &Cancel::new(),
        &|_, _| {},
    );
    assert!(matches!(result, Err(DeliveryError::NotFound)), "{result:?}");
}

#[test]
fn the_latest_release_is_read_from_the_signed_pointer() {
    let (bucket, key, _dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    publish(&bucket, &key, &files());
    let keys = ContentKeys::parse(&[key.public()]).unwrap();
    let latest = delivery::latest(&bucket, &keys, Game::ZeroHour, Channel::Test).unwrap();
    assert_eq!((latest.release.as_str(), latest.sequence), (RELEASE, 1));
    let other = ContentKeys::parse(&[Key::generate().public()]).unwrap();
    assert!(matches!(
        delivery::latest(&bucket, &other, Game::ZeroHour, Channel::Test),
        Err(DeliveryError::Signature(_))
    ));
}

#[test]
fn a_pointer_older_than_the_installed_release_is_refused() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    publish(&bucket, &key, &files());
    let folder = dir.path().join("zerohour");
    let keys = ContentKeys::parse(&[key.public()]).unwrap();
    let install = |floor| {
        delivery::install(
            &bucket,
            &keys,
            Game::ZeroHour,
            Channel::Test,
            &Target {
                folder: &folder,
                floor,
            },
            &Cancel::new(),
            &|_, _| {},
        )
    };
    // The pointer's sequence is 1: a floor of 2 means a newer release is already installed.
    assert!(matches!(install(2), Err(DeliveryError::Invalid(_))));
    assert!(!folder.join("genonline_zerohour.exe").exists());
    assert_eq!(install(1).unwrap().sequence, 1);
}

#[test]
fn an_update_is_offered_for_a_newer_sequence_or_an_install_without_a_marker() {
    let latest = delivery::Latest {
        release: "b".to_owned(),
        sequence: 5,
    };
    let marker = |sequence| Marker {
        release: "a".to_owned(),
        sequence,
    };
    assert!(delivery::update_available(&latest, None));
    assert!(delivery::update_available(&latest, Some(&marker(4))));
    assert!(!delivery::update_available(&latest, Some(&marker(5))));
    assert!(!delivery::update_available(&latest, Some(&marker(6))));
}

#[test]
fn the_marker_round_trips_and_a_damaged_one_reads_as_none() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("zerohour.release.json");
    assert_eq!(Marker::read(&path), None);
    let marker = Marker {
        release: RELEASE.to_owned(),
        sequence: 3,
    };
    marker.write(&path).unwrap();
    assert_eq!(Marker::read(&path), Some(marker));
    std::fs::write(&path, "{not json").unwrap();
    assert_eq!(Marker::read(&path), None);
}

/// A bucket that does not answer at all, like a player without a network.
struct Offline;

impl Bucket for Offline {
    fn open(&self, _key: &str) -> Result<Box<dyn Read>, DeliveryError> {
        Err(DeliveryError::Fetch("no network".to_owned()))
    }
}

#[test]
fn the_live_channel_follows_the_new_feed_only_while_its_pointer_is_published() {
    let (bucket, key) = (FakeBucket::default(), Key::generate());
    let keys = ContentKeys::parse(&[key.public()]).unwrap();
    // Nothing is published for live: the legacy feed, whatever was known.
    assert!(!delivery::resolve_live(
        &bucket,
        &keys,
        Game::ZeroHour,
        false
    ));
    assert!(!delivery::resolve_live(
        &bucket,
        &keys,
        Game::ZeroHour,
        true
    ));
    // Publishing the live pointer is the switch, and only for its game.
    publish(&bucket, &key, &files());
    let live = bucket
        .objects
        .borrow()
        .get("v1/channels/test/zerohour.json")
        .cloned()
        .unwrap();
    bucket.put_signed("v1/channels/live/zerohour.json", &live, &key);
    assert!(delivery::resolve_live(
        &bucket,
        &keys,
        Game::ZeroHour,
        false
    ));
    assert!(!delivery::resolve_live(
        &bucket,
        &keys,
        Game::Generals,
        false
    ));
    // A pointer signed by another key is no switch, and without a network the last answer holds.
    let stranger = ContentKeys::parse(&[Key::generate().public()]).unwrap();
    assert!(!delivery::resolve_live(
        &bucket,
        &stranger,
        Game::ZeroHour,
        false
    ));
    assert!(delivery::resolve_live(
        &Offline,
        &keys,
        Game::ZeroHour,
        true
    ));
    assert!(!delivery::resolve_live(
        &Offline,
        &keys,
        Game::ZeroHour,
        false
    ));
}

#[test]
fn the_games_on_the_new_feed_are_kept_between_starts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live-feed.json");
    assert!(delivery::read_live_games(&path).is_empty());
    delivery::write_live_games(&path, &[Game::ZeroHour]).unwrap();
    assert_eq!(delivery::read_live_games(&path), [Game::ZeroHour]);
    std::fs::write(&path, "garbage").unwrap();
    assert!(delivery::read_live_games(&path).is_empty());
}
