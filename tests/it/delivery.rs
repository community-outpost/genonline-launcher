//! The delivery of the new clients: a signed release in an in-memory bucket installs into a game
//! folder, and anything that is not signed, not whole or not safe installs nothing.

use base64::Engine;
use genonline_launcher::{
    delivery::{self, Bucket, ContentKeys, DeliveryError, Target, format::Marker},
    game::detect::Game,
    game::layout,
    game::versions::{self, State, ViewState},
    settings::json::Channel,
    updater::{
        Cancel, UpdateError,
        diskspace::{FreeSpace, SystemFreeSpace},
    },
};
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::HashMap,
    io::Cursor,
    io::Read,
    path::{Path, PathBuf},
};

struct Key {
    secret: minisign::SecretKey,
    pk: minisign::PublicKey,
}

impl Key {
    fn generate() -> Self {
        let pair = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
            .unwrap();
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
    publish_release(bucket, signer, Channel::Test, RELEASE, 1, files);
}

/// The release `release` of Zero Hour as the pointer of `channel` names it with `sequence`.
fn publish_release(
    bucket: &FakeBucket,
    signer: &Key,
    channel: Channel,
    release: &str,
    sequence: u64,
    files: &[(&str, Vec<u8>)],
) {
    let entries: Vec<_> = files
        .iter()
        .map(|(path, content)| {
            bucket.put_object(content);
            serde_json::json!({ "path": path, "sha256": sha(content), "size": content.len() })
        })
        .collect();
    let manifest = serde_json::json!({
        "format": 1, "game": "zerohour", "release": release, "files": entries
    })
    .to_string();
    bucket.put_signed(
        &format!("v1/releases/zerohour/{release}/manifest.json"),
        manifest.as_bytes(),
        signer,
    );
    let pointer = serde_json::json!({
        "format": 1, "release": release, "manifest_sha256": sha(manifest.as_bytes()), "sequence": sequence
    })
    .to_string();
    let channel = delivery::format::channel_name(channel);
    bucket.put_signed(
        &format!("v1/channels/{channel}/zerohour.json"),
        pointer.as_bytes(),
        signer,
    );
}

/// The folder of a release of Zero Hour in `versions\` of the game folder `root`.
fn version_dir(root: &Path, release: &str) -> PathBuf {
    layout::versions_dir(root).join(versions::client_folder_name(Game::ZeroHour, release))
}

fn target(root: &Path, floor: u64) -> Target<'_> {
    Target {
        root,
        floor,
        retail: None,
        inside_retail: false,
        space: &SystemFreeSpace,
    }
}

/// One volume with this many bytes free, for every path.
struct Volume(u64);

impl FreeSpace for Volume {
    fn volume(&self, _: &Path) -> std::io::Result<PathBuf> {
        Ok(PathBuf::from("X:\\"))
    }

    fn free_bytes(&self, _: &Path) -> std::io::Result<u64> {
        Ok(self.0)
    }
}

/// The test pointer with `extra` fields added, signed again.
fn add_pointer_fields(bucket: &FakeBucket, key: &Key, extra: serde_json::Value) {
    let path = "v1/channels/test/zerohour.json";
    let mut pointer: serde_json::Value =
        serde_json::from_slice(&bucket.objects.borrow()[path]).unwrap();
    pointer
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    bucket.put_signed(path, pointer.to_string().as_bytes(), key);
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
        &target(folder, 0),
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
        &target(&folder, 0),
        &Cancel::new(),
        &|done, total| progress.borrow_mut().push((done, total)),
    )
    .unwrap();
    assert_eq!(installed.release, RELEASE);
    assert_eq!((installed.written, installed.copied), (4, 0));
    // The release is a whole folder of `versions\`, and no channel folder is touched.
    let version = version_dir(&folder, RELEASE);
    assert_eq!(
        version.file_name().unwrap().to_string_lossy(),
        installed.version
    );
    for (path, content) in files() {
        assert_eq!(
            std::fs::read(version.join(path)).unwrap(),
            content,
            "{path}"
        );
    }
    assert_eq!(versions::Index::read(&version).unwrap().files.len(), 4);
    assert!(!folder.join("live").join("genonline_zerohour.exe").exists());
    assert!(!folder.join("test").exists());
    assert!(folder.join("custom").is_dir());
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
        std::fs::read(version_dir(&folder, RELEASE).join(release[2].0)).unwrap(),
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
        &target(&dir.path().join("zerohour"), 0),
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
fn two_entries_that_differ_only_in_case_are_refused() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    let mut release = files();
    release.push(("Data/A.big", b"one".to_vec()));
    release.push(("data/a.BIG", b"two".to_vec()));
    publish(&bucket, &key, &release);
    let result = run(&bucket, &key, &dir.path().join("zerohour"));
    assert!(
        matches!(&result, Err(DeliveryError::Invalid(detail)) if detail.contains("listed twice")),
        "{result:?}"
    );
}

#[test]
fn a_windows_device_name_as_a_path_is_refused() {
    for bad in ["NUL", "data/con.txt", "Aux.big", "com1.dll", "LPT\u{b2}"] {
        let (bucket, key, dir) = (
            FakeBucket::default(),
            Key::generate(),
            tempfile::tempdir().unwrap(),
        );
        let mut release = files();
        release.push((bad, b"x".to_vec()));
        publish(&bucket, &key, &release);
        let result = run(&bucket, &key, &dir.path().join("zerohour"));
        assert!(
            matches!(&result, Err(DeliveryError::Invalid(detail)) if detail.starts_with("bad entry")),
            "{bad}: {result:?}"
        );
    }
}

#[test]
fn a_release_that_does_not_fit_the_volume_is_refused_before_anything_is_written() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    let release = files();
    publish(&bucket, &key, &release);
    let folder = dir.path().join("zerohour");
    let keys = ContentKeys::parse(&[key.public()]).unwrap();
    let total: u64 = release.iter().map(|(_, bytes)| bytes.len() as u64).sum();
    // The largest file counts twice: its object lies next to its unpacked file.
    let needed = total + 70_000;
    let install = |free| {
        delivery::install(
            &bucket,
            &keys,
            Game::ZeroHour,
            Channel::Test,
            &Target {
                space: &Volume(free),
                ..target(&folder, 0)
            },
            &Cancel::new(),
            &|_, _| {},
        )
    };
    let short = install(needed - 1);
    assert!(
        matches!(&short, Err(DeliveryError::NotEnoughSpace { volume, needed: n, free })
            if volume == "X:" && *n == needed && *free == needed - 1),
        "{short:?}"
    );
    assert!(
        !bucket
            .opened
            .borrow()
            .iter()
            .any(|key| key.contains("/store/"))
    );
    assert!(leftovers(&folder).is_empty());
    assert!(install(needed).is_ok());
}

#[test]
fn a_full_volume_is_a_disk_full_error_in_both_error_types() {
    let full = DeliveryError::from(std::io::Error::from_raw_os_error(112));
    assert!(matches!(full, DeliveryError::DiskFull(_)), "{full:?}");
    let other = DeliveryError::from(std::io::Error::from_raw_os_error(5));
    assert!(matches!(other, DeliveryError::Io(_)), "{other:?}");
    assert!(matches!(UpdateError::from(full), UpdateError::DiskFull(_)));
    let short = DeliveryError::NotEnoughSpace {
        volume: "C:".into(),
        needed: 3,
        free: 2,
    };
    assert!(matches!(
        UpdateError::from(short),
        UpdateError::NotEnoughSpace {
            needed: 3,
            free: 2,
            ..
        }
    ));
}

#[test]
fn a_pointer_past_its_expiry_installs_nothing_and_one_before_it_does() {
    let keys = |key: &Key| ContentKeys::parse(&[key.public()]).unwrap();
    for (expires, expired) in [
        (None, false),
        (Some("2999-01-01T00:00:00Z"), false),
        (Some("2020-01-01T00:00:00Z"), true),
    ] {
        let (bucket, key, dir) = (
            FakeBucket::default(),
            Key::generate(),
            tempfile::tempdir().unwrap(),
        );
        publish(&bucket, &key, &files());
        if let Some(expires) = expires {
            add_pointer_fields(&bucket, &key, serde_json::json!({ "expires": expires }));
        }
        let latest = delivery::latest(&bucket, &keys(&key), Game::ZeroHour, Channel::Test);
        let installed = run(&bucket, &key, &dir.path().join("zerohour"));
        if expired {
            assert!(matches!(latest, Err(DeliveryError::Expired)), "{latest:?}");
            assert!(
                matches!(installed, Err(DeliveryError::Expired)),
                "{installed:?}"
            );
            assert!(
                !bucket
                    .opened
                    .borrow()
                    .iter()
                    .any(|key| key.contains("/store/"))
            );
        } else {
            assert!(latest.is_ok() && installed.is_ok(), "{expires:?}");
        }
    }
}

#[test]
fn a_pointer_needs_a_launcher_at_least_its_minimum() {
    let running = genonline_launcher::updater::selfupdate::running_version().short();
    for (min, too_old) in [
        (None, false),
        (Some("2020.1.1".to_owned()), false),
        (Some(running), false),
        (Some("9999.0.0".to_owned()), true),
    ] {
        let (bucket, key, dir) = (
            FakeBucket::default(),
            Key::generate(),
            tempfile::tempdir().unwrap(),
        );
        publish(&bucket, &key, &files());
        if let Some(min) = &min {
            add_pointer_fields(&bucket, &key, serde_json::json!({ "min_launcher": min }));
        }
        let latest = delivery::latest(
            &bucket,
            &ContentKeys::parse(&[key.public()]).unwrap(),
            Game::ZeroHour,
            Channel::Test,
        );
        let installed = run(&bucket, &key, &dir.path().join("zerohour"));
        if too_old {
            assert!(
                matches!(latest, Err(DeliveryError::LauncherTooOld(_))),
                "{latest:?}"
            );
            assert!(matches!(installed, Err(DeliveryError::LauncherTooOld(_))));
        } else {
            assert!(latest.is_ok() && installed.is_ok(), "{min:?}");
        }
    }
}

#[test]
fn a_minimum_launcher_that_is_not_a_version_is_invalid() {
    let (bucket, key) = (FakeBucket::default(), Key::generate());
    publish(&bucket, &key, &files());
    add_pointer_fields(&bucket, &key, serde_json::json!({ "min_launcher": "soon" }));
    let latest = delivery::latest(
        &bucket,
        &ContentKeys::parse(&[key.public()]).unwrap(),
        Game::ZeroHour,
        Channel::Test,
    );
    assert!(
        matches!(latest, Err(DeliveryError::Invalid(_))),
        "{latest:?}"
    );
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
    let version = version_dir(&folder, RELEASE);
    std::fs::create_dir_all(&version).unwrap();
    std::fs::write(version.join("genonline_zerohour.exe"), b"old").unwrap();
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
        std::fs::read(version.join("genonline_zerohour.exe")).unwrap(),
        b"old"
    );
    assert!(leftovers(&folder).is_empty());
    assert!(
        versions::Index::read(&version).is_none(),
        "not a whole version"
    );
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
        &target(&folder, 0),
        &cancel,
        &|_, _| {},
    );
    assert!(
        matches!(result, Err(DeliveryError::Cancelled)),
        "{result:?}"
    );
    assert!(leftovers(&folder).is_empty());
    assert!(
        !version_dir(&folder, RELEASE)
            .join("genonline_zerohour.exe")
            .exists()
    );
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
        &target(&dir.path().join("zerohour"), 0),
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
fn a_pointer_of_a_newer_format_needs_a_newer_launcher() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    let keys = ContentKeys::parse(&[key.public()]).unwrap();
    let pointer = "v1/channels/test/zerohour.json";
    // A newer format may change every other field, so only its number is read.
    bucket.put_signed(pointer, br#"{"format":3,"releases":[]}"#, &key);
    assert!(matches!(
        delivery::latest(&bucket, &keys, Game::ZeroHour, Channel::Test),
        Err(DeliveryError::Unsupported(3))
    ));
    let folder = dir.path().join("zerohour");
    assert!(matches!(
        delivery::install(
            &bucket,
            &keys,
            Game::ZeroHour,
            Channel::Test,
            &target(&folder, 0),
            &Cancel::new(),
            &|_, _| {},
        ),
        Err(DeliveryError::Unsupported(3))
    ));
    // An unsigned newer pointer is still refused for its signature.
    let other = ContentKeys::parse(&[Key::generate().public()]).unwrap();
    assert!(matches!(
        delivery::latest(&bucket, &other, Game::ZeroHour, Channel::Test),
        Err(DeliveryError::Signature(_))
    ));
    bucket.put_signed(pointer, br#"{"format":0}"#, &key);
    assert!(matches!(
        delivery::latest(&bucket, &keys, Game::ZeroHour, Channel::Test),
        Err(DeliveryError::Invalid(_))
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
            &target(&folder, floor),
            &Cancel::new(),
            &|_, _| {},
        )
    };
    // The pointer's sequence is 1: a floor of 2 means a newer release is already installed.
    assert!(matches!(install(2), Err(DeliveryError::Invalid(_))));
    assert!(!version_dir(&folder, RELEASE).exists());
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
fn the_state_keeps_the_release_of_each_channel_and_a_damaged_one_reads_as_empty() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("zerohour.install.json");
    assert_eq!(State::read(&path), State::default());
    let mut state = State::default();
    state.set(
        Channel::Test,
        Marker {
            release: RELEASE.to_owned(),
            sequence: 3,
        },
    );
    state.write(&path).unwrap();
    let read = State::read(&path);
    assert_eq!(read, state);
    assert_eq!(read.get(Channel::Test).unwrap().sequence, 3);
    assert!(read.get(Channel::Live).is_none());
    std::fs::write(&path, "{not json").unwrap();
    assert_eq!(State::read(&path), State::default());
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
    // The record lives in state.json, not a file of its own.
    assert!(!path.exists());
    let state = dir.path().join("state.json");
    std::fs::write(&state, "garbage").unwrap();
    assert!(delivery::read_live_games(&path).is_empty());
    // An older launcher's file is still read, and moves in.
    std::fs::remove_file(&state).unwrap();
    std::fs::write(&path, serde_json::to_vec(&[Game::ZeroHour]).unwrap()).unwrap();
    assert_eq!(delivery::read_live_games(&path), [Game::ZeroHour]);
    assert!(!path.exists() && state.is_file());
}

/// What the launcher does after a download: the state, the channel folder and the pruning.
fn install_and_show(
    bucket: &FakeBucket,
    key: &Key,
    root: &Path,
    channel: Channel,
    state_file: &Path,
) -> Result<delivery::Installed, DeliveryError> {
    let mut state = State::read(state_file);
    let installed = delivery::install(
        bucket,
        &ContentKeys::parse(&[key.public()]).unwrap(),
        Game::ZeroHour,
        channel,
        &target(root, state.floor(channel)),
        &Cancel::new(),
        &|_, _| {},
    )?;
    state.set(
        channel,
        Marker {
            release: installed.release.clone(),
            sequence: installed.sequence,
        },
    );
    state.write(state_file)?;
    versions::point_channel(root, Game::ZeroHour, channel, &installed.version).unwrap();
    versions::prune(root, Game::ZeroHour, &state).unwrap();
    Ok(installed)
}

#[test]
fn a_file_a_kept_version_has_is_copied_and_not_downloaded() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    let root = dir.path().join("zerohour");
    let mut release = files();
    publish_release(&bucket, &key, Channel::Test, "r1", 1, &release);
    let state_file = dir.path().join("state.json");
    let first = install_and_show(&bucket, &key, &root, Channel::Test, &state_file).unwrap();
    assert_eq!((first.written, first.copied), (4, 0));

    release[0].1[0] ^= 0xFF;
    publish_release(&bucket, &key, Channel::Test, "r2", 2, &release);
    bucket.opened.borrow_mut().clear();
    let second = install_and_show(&bucket, &key, &root, Channel::Test, &state_file).unwrap();
    assert_eq!((second.written, second.copied), (1, 3));
    let fetched: Vec<_> = bucket
        .opened
        .borrow()
        .iter()
        .filter(|key| key.starts_with("v1/store/"))
        .cloned()
        .collect();
    assert_eq!(fetched, [format!("v1/store/{}", sha(&release[0].1))]);

    // Both versions are whole, and a copied file is a file of its own.
    let (one, two) = (version_dir(&root, "r1"), version_dir(&root, "r2"));
    for (path, content) in files().iter().skip(1) {
        assert_eq!(std::fs::read(two.join(path)).unwrap(), *content, "{path}");
    }
    assert_ne!(
        std::fs::read(one.join("genonline_zerohour.exe")).unwrap(),
        std::fs::read(two.join("genonline_zerohour.exe")).unwrap()
    );
    let shared = "data/genonline_zerohour@2026.11.0.gpk";
    let mut through = std::fs::OpenOptions::new()
        .write(true)
        .open(one.join(shared))
        .unwrap();
    std::io::Write::write_all(&mut through, b"X").unwrap();
    drop(through);
    assert_eq!(std::fs::read(two.join(shared)).unwrap(), files()[2].1);
}

#[test]
fn a_repair_of_the_installed_sequence_replaces_a_damaged_plugin_and_removes_unlisted_plugin_files()
{
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    let mut release = files();
    release.push(("plugins/genonline_eos/genonline_eos.dll", vec![3u8; 4000]));
    release.push(("plugins/readme.txt", b"kept".to_vec()));
    publish(&bucket, &key, &release);
    let folder = dir.path().join("zerohour");
    run(&bucket, &key, &folder).unwrap();
    let version = version_dir(&folder, RELEASE);
    let plugin = version.join("plugins/genonline_eos");
    std::fs::write(plugin.join("genonline_eos.dll"), vec![9u8; 4000]).unwrap();
    std::fs::write(plugin.join("genonline_eos.dll.old"), b"old").unwrap();
    std::fs::create_dir_all(plugin.join("extra")).unwrap();
    std::fs::write(plugin.join("extra/stray.dll"), b"stray").unwrap();
    std::fs::write(version.join("plugins/other.txt"), b"outside").unwrap();
    // The floor is the installed sequence, as the install state records it after an install.
    let repaired = delivery::install(
        &bucket,
        &ContentKeys::parse(&[key.public()]).unwrap(),
        Game::ZeroHour,
        Channel::Test,
        &target(&folder, 1),
        &Cancel::new(),
        &|_, _| {},
    )
    .unwrap();
    assert_eq!(repaired.written, 1);
    assert_eq!(
        std::fs::read(plugin.join("genonline_eos.dll")).unwrap(),
        vec![3u8; 4000]
    );
    assert!(!plugin.join("genonline_eos.dll.old").exists());
    assert!(!plugin.join("extra/stray.dll").exists());
    assert!(plugin.join("plugin.json").exists());
    // Only the folders of the plugins are checked by the game, so a file beside them stays.
    assert!(version.join("plugins/other.txt").exists());
    assert!(version.join("plugins/readme.txt").exists());
}

#[test]
fn the_plugin_cleanup_refuses_a_linked_plugins_folder_or_plugin_folder() {
    let junction = |link: &Path, target: &Path| {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap()
            .status;
        assert!(status.success(), "mklink /J failed");
    };
    let repair = |bucket: &FakeBucket, key: &Key, folder: &Path| {
        delivery::install(
            bucket,
            &ContentKeys::parse(&[key.public()]).unwrap(),
            Game::ZeroHour,
            Channel::Test,
            &target(folder, 1),
            &Cancel::new(),
            &|_, _| {},
        )
    };
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    // No plugin file is listed, so only the cleanup walks the plugins folder.
    let release: Vec<_> = files()
        .into_iter()
        .filter(|(path, _)| !path.starts_with("plugins/"))
        .collect();
    publish(&bucket, &key, &release);
    let folder = dir.path().join("zerohour");
    run(&bucket, &key, &folder).unwrap();
    let version = version_dir(&folder, RELEASE);
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(outside.join("genonline_eos")).unwrap();
    std::fs::write(outside.join("genonline_eos/stray.dll"), b"keep").unwrap();

    junction(&version.join("plugins"), &outside);
    assert!(repair(&bucket, &key, &folder).is_err());
    assert!(outside.join("genonline_eos/stray.dll").exists());

    std::fs::remove_dir(version.join("plugins")).unwrap();
    std::fs::create_dir_all(version.join("plugins")).unwrap();
    junction(
        &version.join("plugins").join("genonline_eos"),
        &outside.join("genonline_eos"),
    );
    assert!(repair(&bucket, &key, &folder).is_err());
    assert!(outside.join("genonline_eos/stray.dll").exists());
}

#[test]
fn a_file_that_is_damaged_in_a_kept_version_is_downloaded_again() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    let root = dir.path().join("zerohour");
    let release = files();
    publish_release(&bucket, &key, Channel::Test, "r1", 1, &release);
    let state_file = dir.path().join("state.json");
    install_and_show(&bucket, &key, &root, Channel::Test, &state_file).unwrap();
    // The same bytes are named again in the next release, but the kept copy was changed on disk.
    std::fs::write(
        version_dir(&root, "r1").join("plugins/genonline_eos/plugin.json"),
        b"[]",
    )
    .unwrap();
    publish_release(&bucket, &key, Channel::Test, "r2", 2, &release);
    let second = install_and_show(&bucket, &key, &root, Channel::Test, &state_file).unwrap();
    assert_eq!((second.written, second.copied), (1, 3));
    assert_eq!(
        std::fs::read(version_dir(&root, "r2").join("plugins/genonline_eos/plugin.json")).unwrap(),
        b"{}"
    );
}

#[test]
fn the_channel_folders_show_their_own_version_and_a_switch_changes_nothing_on_disk() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    let root = dir.path().join("zerohour");
    let state_file = dir.path().join("state.json");
    let mut release = files();
    publish_release(&bucket, &key, Channel::Test, "t81", 81, &release);
    release[0].1[0] ^= 0xFF;
    publish_release(&bucket, &key, Channel::Live, "l10", 10, &release);

    install_and_show(&bucket, &key, &root, Channel::Test, &state_file).unwrap();
    assert_eq!(
        versions::view_state(&root, Game::ZeroHour, Channel::Test),
        ViewState::Ready
    );
    assert_eq!(
        versions::view_state(&root, Game::ZeroHour, Channel::Live),
        ViewState::Missing
    );
    // The live pointer has a lower number than the test one: its own channel decides.
    let live = install_and_show(&bucket, &key, &root, Channel::Live, &state_file).unwrap();
    assert_eq!(live.sequence, 10);
    let state = State::read(&state_file);
    assert_eq!(state.get(Channel::Test).unwrap().sequence, 81);
    assert_eq!(state.get(Channel::Live).unwrap().sequence, 10);
    assert_ne!(
        std::fs::read(root.join("live/genonline_zerohour.exe")).unwrap(),
        std::fs::read(root.join("test/genonline_zerohour.exe")).unwrap()
    );
    // The test channel is still refused an older pointer of its own.
    publish_release(&bucket, &key, Channel::Test, "t80", 80, &files());
    let refused = install_and_show(&bucket, &key, &root, Channel::Test, &state_file);
    assert!(matches!(refused, Err(DeliveryError::Invalid(_))));
    assert_eq!(
        State::read(&state_file).get(Channel::Test).unwrap().release,
        "t81"
    );
}

#[test]
fn an_update_that_stopped_is_finished_from_the_kept_version_with_no_network() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    let root = dir.path().join("zerohour");
    let state_file = dir.path().join("state.json");
    let mut release = files();
    publish_release(&bucket, &key, Channel::Test, "r1", 1, &release);
    install_and_show(&bucket, &key, &root, Channel::Test, &state_file).unwrap();
    release[0].1[0] ^= 0xFF;
    release[3].1 = b"{\"v\":2}".to_vec();
    publish_release(&bucket, &key, Channel::Test, "r2", 2, &release);
    let installed = delivery::install(
        &bucket,
        &ContentKeys::parse(&[key.public()]).unwrap(),
        Game::ZeroHour,
        Channel::Test,
        &target(&root, 1),
        &Cancel::new(),
        &|_, _| {},
    )
    .unwrap();
    // The power goes after the old copy is removed and before the new one is in place.
    let test = root.join("test");
    std::fs::write(
        versions::pending_file(&root, Channel::Test),
        format!("{{\"target\":\"{}\"}}", installed.version),
    )
    .unwrap();
    std::fs::remove_dir_all(&test).unwrap();
    assert!(!test.exists());
    assert_eq!(
        versions::view_state(&root, Game::ZeroHour, Channel::Test),
        ViewState::Interrupted
    );

    // Offline: the version is on disk, so the repair needs no bucket.
    assert!(versions::repair_view(&root, Game::ZeroHour, Channel::Test).unwrap());
    assert_eq!(
        versions::view_state(&root, Game::ZeroHour, Channel::Test),
        ViewState::Ready
    );
    assert_eq!(
        std::fs::read(test.join("genonline_zerohour.exe")).unwrap()[0],
        7 ^ 0xFF
    );
    assert_eq!(
        std::fs::read(test.join("plugins/genonline_eos/plugin.json")).unwrap(),
        b"{\"v\":2}"
    );
    assert_eq!(
        std::fs::read(version_dir(&root, "r1").join("genonline_zerohour.exe")).unwrap()[0],
        7
    );
}

#[test]
fn no_file_is_one_file_in_two_version_folders() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    let root = dir.path().join("zerohour");
    let state_file = dir.path().join("state.json");
    let mut release = files();
    publish_release(&bucket, &key, Channel::Test, "r1", 1, &release);
    install_and_show(&bucket, &key, &root, Channel::Test, &state_file).unwrap();
    // The next release changes only a plugin file: both exes are the same bytes.
    release[3].1 = b"{\"v\":2}".to_vec();
    publish_release(&bucket, &key, Channel::Test, "r2", 2, &release);
    bucket.opened.borrow_mut().clear();
    let second = install_and_show(&bucket, &key, &root, Channel::Test, &state_file).unwrap();
    assert_eq!((second.written, second.copied), (1, 3));
    let (one, two) = (version_dir(&root, "r1"), version_dir(&root, "r2"));
    // Nothing was downloaded for the exe: it was copied from the kept version.
    assert_eq!(
        std::fs::read(two.join("genonline_zerohour.exe")).unwrap(),
        release[0].1
    );
    let write_through = |path: std::path::PathBuf| {
        let mut file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        std::io::Write::write_all(&mut file, b"X").unwrap();
    };
    write_through(one.join("genonline_zerohour.exe"));
    assert_eq!(
        std::fs::read(two.join("genonline_zerohour.exe")).unwrap(),
        release[0].1,
        "the client exe is a file of its own"
    );
    // Windows keeps the first path of a loaded image, so a DLL shared by two versions loads under
    // the path of the other version and Easy Anti-Cheat refuses it there.
    for (path, content) in files().iter().skip(1).take(2) {
        write_through(one.join(path));
        assert_eq!(
            std::fs::read(two.join(path)).unwrap(),
            *content,
            "{path} is a file of its own"
        );
    }
}

#[test]
fn five_installs_keep_the_pointed_versions_and_at_most_three_in_all() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    let root = dir.path().join("zerohour");
    let state_file = dir.path().join("state.json");
    let mut release = files();
    // Live is installed first, on release l1, and stays there.
    publish_release(&bucket, &key, Channel::Live, "l1", 1, &release);
    install_and_show(&bucket, &key, &root, Channel::Live, &state_file).unwrap();
    for n in 2..=6u64 {
        release[0].1[0] = n as u8;
        publish_release(&bucket, &key, Channel::Test, &format!("t{n}"), n, &release);
        install_and_show(&bucket, &key, &root, Channel::Test, &state_file).unwrap();
    }
    let kept: Vec<String> = versions::list(&root, Game::ZeroHour)
        .into_iter()
        .map(|version| version.release)
        .collect();
    assert_eq!(kept, ["t6", "t5", "l1"]);
    assert_eq!(
        std::fs::read(root.join("live/genonline_zerohour.exe")).unwrap()[0],
        7
    );
    assert_eq!(
        std::fs::read(root.join("test/genonline_zerohour.exe")).unwrap()[0],
        6
    );
}

#[test]
fn the_players_custom_folder_is_never_touched() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    let root = dir.path().join("zerohour");
    let custom = root.join("custom");
    std::fs::create_dir_all(custom.join("mod~a")).unwrap();
    std::fs::write(custom.join("mod~a/pack.gpk"), b"mine").unwrap();
    std::fs::write(custom.join("partial.gdl"), b"mine").unwrap();
    let state_file = dir.path().join("state.json");
    let mut release = files();
    for n in 1..=5u64 {
        release[0].1[0] = n as u8;
        publish_release(&bucket, &key, Channel::Test, &format!("r{n}"), n, &release);
        install_and_show(&bucket, &key, &root, Channel::Test, &state_file).unwrap();
    }
    assert_eq!(layout::remove_leftovers(&root), 0);
    assert_eq!(
        std::fs::read(custom.join("mod~a/pack.gpk")).unwrap(),
        b"mine"
    );
    assert_eq!(std::fs::read(custom.join("partial.gdl")).unwrap(), b"mine");
    let mut names: Vec<_> = std::fs::read_dir(&custom)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["mod~a", "partial.gdl"]);
}

#[test]
fn nothing_below_versions_may_be_a_big_archive_inside_the_retail_folder() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    let mut release = files();
    release.push(("data/extra.BIG", b"archive".to_vec()));
    publish(&bucket, &key, &release);
    let keys = ContentKeys::parse(&[key.public()]).unwrap();
    let retail_root = dir.path().join("retail").join("genonline");
    let inside = delivery::install(
        &bucket,
        &keys,
        Game::ZeroHour,
        Channel::Test,
        &Target {
            inside_retail: true,
            ..target(&retail_root, 0)
        },
        &Cancel::new(),
        &|_, _| {},
    );
    assert!(
        matches!(inside, Err(DeliveryError::Invalid(_))),
        "{inside:?}"
    );
    assert!(!version_dir(&retail_root, RELEASE).exists());
    // Outside a retail folder the same release installs.
    let outside = run(&bucket, &key, &dir.path().join("zerohour"));
    assert!(outside.is_ok(), "{outside:?}");
}

#[test]
fn a_retail_folder_without_the_media_files_stops_before_any_download() {
    let (bucket, key, dir) = (
        FakeBucket::default(),
        Key::generate(),
        tempfile::tempdir().unwrap(),
    );
    publish(&bucket, &key, &files());
    let retail = dir.path().join("retail");
    std::fs::create_dir_all(&retail).unwrap();
    let root = dir.path().join("zerohour");
    let result = delivery::install(
        &bucket,
        &ContentKeys::parse(&[key.public()]).unwrap(),
        Game::ZeroHour,
        Channel::Test,
        &Target {
            retail: Some(&retail),
            ..target(&root, 0)
        },
        &Cancel::new(),
        &|_, _| {},
    );
    assert!(
        matches!(result, Err(DeliveryError::RetailFiles(_))),
        "{result:?}"
    );
    assert!(
        !bucket
            .opened
            .borrow()
            .iter()
            .any(|key| key.starts_with("v1/store/"))
    );
    assert!(versions::Index::read(&version_dir(&root, RELEASE)).is_none());
}

/// Bytes that zstd cannot shrink, so a cut in the object is a cut in the middle of the file.
fn noise(len: usize) -> Vec<u8> {
    let mut state = 0x2545_f491_u32;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect()
}

/// A reader that fails like a dropped connection after `left` bytes.
struct Dropped {
    inner: Cursor<Vec<u8>>,
    left: usize,
}

impl Read for Dropped {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.left == 0 {
            return Err(std::io::Error::other("connection reset"));
        }
        let wanted = buffer.len().min(self.left);
        let read = self.inner.read(&mut buffer[..wanted])?;
        self.left -= read;
        Ok(read)
    }
}

/// A content host that answers Range requests. `cut` drops the connection of the next object
/// download after that many bytes, `ignore_range` sends every object whole and `wrong_tail` sends
/// the bytes of another object after the requested offset.
#[derive(Default)]
struct RangeBucket {
    inner: FakeBucket,
    cut: RefCell<Option<(String, usize)>>,
    ignore_range: bool,
    wrong_tail: Option<Vec<u8>>,
    offsets: RefCell<Vec<(String, u64)>>,
}

impl Bucket for RangeBucket {
    fn open(&self, key: &str) -> Result<Box<dyn Read>, DeliveryError> {
        self.open_from(key, 0).map(|(reader, _)| reader)
    }

    fn open_from(&self, key: &str, offset: u64) -> Result<(Box<dyn Read>, u64), DeliveryError> {
        if key.contains("/store/") {
            self.offsets.borrow_mut().push((key.to_owned(), offset));
        }
        let mut bytes = self
            .inner
            .objects
            .borrow()
            .get(key)
            .cloned()
            .ok_or(DeliveryError::NotFound)?;
        let start = if self.ignore_range { 0 } else { offset };
        if start > 0
            && let Some(tail) = &self.wrong_tail
        {
            bytes = tail.clone();
        }
        let bytes = bytes[start as usize..].to_vec();
        let cut = self.cut.borrow_mut().take_if(|(cut_key, _)| cut_key == key);
        let reader: Box<dyn Read> = match cut {
            Some((_, left)) => Box::new(Dropped {
                inner: Cursor::new(bytes),
                left,
            }),
            None => Box::new(Cursor::new(bytes)),
        };
        Ok((reader, start))
    }
}

fn run_ranged(bucket: &RangeBucket, key: &Key, folder: &Path) -> Result<(), DeliveryError> {
    delivery::install(
        bucket,
        &ContentKeys::parse(&[key.public()]).unwrap(),
        Game::ZeroHour,
        Channel::Test,
        &target(folder, 0),
        &Cancel::new(),
        &|_, _| {},
    )
    .map(|_| ())
}

/// A release whose client exe, the file downloaded last, is 200 kB of noise, published in a bucket that answers Range requests.
fn ranged_release(bucket: &RangeBucket, key: &Key) -> (Vec<(&'static str, Vec<u8>)>, String) {
    let mut release = files();
    release[0].1 = noise(200_000);
    publish(&bucket.inner, key, &release);
    let object = format!("v1/store/{}", sha(&release[0].1));
    (release, object)
}

#[test]
fn an_interrupted_download_continues_with_a_range_request_and_keeps_the_finished_files() {
    let (key, dir) = (Key::generate(), tempfile::tempdir().unwrap());
    let bucket = RangeBucket::default();
    let (release, object) = ranged_release(&bucket, &key);
    let folder = dir.path().join("zerohour");
    *bucket.cut.borrow_mut() = Some((object.clone(), 120_000));
    let first = run_ranged(&bucket, &key, &folder);
    assert!(matches!(first, Err(DeliveryError::Fetch(_))), "{first:?}");
    let finished = bucket.offsets.borrow().len();
    bucket.offsets.borrow_mut().clear();
    run_ranged(&bucket, &key, &folder).unwrap();
    // Only the cut file is asked for again, from the byte the first try stopped at.
    let asked = bucket.offsets.borrow().clone();
    assert_eq!(asked.iter().filter(|(k, _)| *k == object).count(), 1);
    assert_eq!(asked.iter().find(|(k, _)| *k == object).unwrap().1, 120_000);
    assert!(asked.len() < finished, "{asked:?}");
    let version = version_dir(&folder, RELEASE);
    for (path, content) in &release {
        assert_eq!(
            &std::fs::read(version.join(path)).unwrap(),
            content,
            "{path}"
        );
    }
}

#[test]
fn a_host_that_ignores_the_range_sends_the_whole_object_again() {
    let (key, dir) = (Key::generate(), tempfile::tempdir().unwrap());
    let bucket = RangeBucket {
        ignore_range: true,
        ..RangeBucket::default()
    };
    let (release, object) = ranged_release(&bucket, &key);
    let folder = dir.path().join("zerohour");
    *bucket.cut.borrow_mut() = Some((object.clone(), 120_000));
    assert!(run_ranged(&bucket, &key, &folder).is_err());
    run_ranged(&bucket, &key, &folder).unwrap();
    assert_eq!(
        std::fs::read(version_dir(&folder, RELEASE).join(release[0].0)).unwrap(),
        release[0].1
    );
}

#[test]
fn a_resumed_file_that_does_not_match_its_hash_downloads_again_from_zero() {
    let (key, dir) = (Key::generate(), tempfile::tempdir().unwrap());
    let bucket = RangeBucket {
        wrong_tail: Some(noise(400_000)),
        ..RangeBucket::default()
    };
    let (release, object) = ranged_release(&bucket, &key);
    let folder = dir.path().join("zerohour");
    *bucket.cut.borrow_mut() = Some((object.clone(), 120_000));
    assert!(run_ranged(&bucket, &key, &folder).is_err());
    bucket.offsets.borrow_mut().clear();
    run_ranged(&bucket, &key, &folder).unwrap();
    let asked: Vec<u64> = bucket
        .offsets
        .borrow()
        .iter()
        .filter(|(k, _)| *k == object)
        .map(|(_, offset)| *offset)
        .collect();
    assert_eq!(asked, [120_000, 0]);
    assert_eq!(
        std::fs::read(version_dir(&folder, RELEASE).join(release[0].0)).unwrap(),
        release[0].1
    );
}
