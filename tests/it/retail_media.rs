//! The retail Miles and Bink files are reduced to a canonical form without their signature,
//! checked against pinned hashes and written into the client folder, and a release never
//! contains them.

use generals_online_prototype::{
    detect::Game,
    fsutil,
    publish::{self, Request},
    retail_media::{self, Known, MediaError},
    settings::json::Channel,
};
use std::{fs, path::Path};

/// A small 32 bit PE file. The body ends in a zero byte and its length is no multiple of 8. A
/// signed copy has the body padded to 8, a fake certificate table after it, the security data
/// directory pointing at it and another checksum.
fn pe(seed: u8, signed: bool) -> Vec<u8> {
    let mut file = vec![0u8; 0x200];
    file[..2].copy_from_slice(b"MZ");
    file[0x3C] = 0x40;
    file[0x40..0x44].copy_from_slice(b"PE\0\0");
    file[0x58..0x5A].copy_from_slice(&0x10bu16.to_le_bytes());
    file[0x98..0x9C].copy_from_slice(&(0x1234_0000 + u32::from(seed)).to_le_bytes());
    file.extend((0..1001u32).map(|n| (n as u8).wrapping_mul(seed | 1)));
    *file.last_mut().unwrap() = 0;
    if signed {
        file.resize(file.len().next_multiple_of(8), 0);
        let offset = file.len() as u32;
        file[0xD8..0xDC].copy_from_slice(&offset.to_le_bytes());
        file[0xDC..0xE0].copy_from_slice(&100u32.to_le_bytes());
        file[0x98..0x9C].copy_from_slice(&0xABCD_EF01u32.to_le_bytes());
        file.extend((0..100u8).map(|n| n ^ seed));
    }
    file
}

const NAMES: [&str; 4] = [
    "mss32.dll",
    "binkw32.dll",
    "MSS/mssds3d.m3d",
    "MSS/mssmp3.asi",
];

/// A retail folder with four PE files, each signed or not as `signed` says, and the pins of
/// their canonical forms.
fn retail(root: &Path, signed: [bool; 4]) -> (std::path::PathBuf, Vec<(String, String)>) {
    let retail = root.join("retail");
    fs::create_dir_all(retail.join("MSS")).unwrap();
    let mut pins = Vec::new();
    for (index, path) in NAMES.iter().enumerate() {
        let seed = index as u8 + 3;
        // The retail file is named in capitals, as the EA App copy of binkw32.dll is.
        let name = if *path == "binkw32.dll" {
            "BINKW32.DLL"
        } else {
            path
        };
        fs::write(retail.join(name), pe(seed, signed[index])).unwrap();
        let canonical = retail_media::canonical(&pe(seed, false)).unwrap();
        pins.push(((*path).to_owned(), fsutil::sha256_hex_upper(&canonical)));
    }
    (retail, pins)
}

fn known(pins: &[(String, String)]) -> Vec<Known<'_>> {
    pins.iter()
        .map(|(path, sha256)| Known {
            path,
            sha256,
            source: "Test store, build 1",
        })
        .collect()
}

#[test]
fn a_signed_and_an_unsigned_copy_have_the_same_canonical_form() {
    for seed in [3, 4, 200] {
        let (signed, unsigned) = (pe(seed, true), pe(seed, false));
        assert_ne!(signed, unsigned);
        let canonical = retail_media::canonical(&signed).unwrap();
        assert_eq!(canonical, retail_media::canonical(&unsigned).unwrap());
        // Zero bytes at the end stay: the unsigned length 1513 pads to 1520.
        assert_eq!(canonical.len(), 1520);
        // The checksum and the security data directory are zero, the rest is the file.
        assert_eq!(canonical[0x98..0x9C], [0; 4]);
        assert_eq!(canonical[0xD8..0xE0], [0; 8]);
        assert_eq!(canonical[..0x98], unsigned[..0x98]);
        assert_eq!(canonical[0x9C..0xD8], unsigned[0x9C..0xD8]);
        assert_eq!(canonical[0xE0..unsigned.len()], unsigned[0xE0..]);
        // It is stable.
        assert_eq!(retail_media::canonical(&canonical).unwrap(), canonical);
    }
}

#[test]
fn files_of_either_kind_are_written_in_the_canonical_form_and_the_retail_folder_is_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let (retail, pins) = retail(dir.path(), [true, false, true, false]);
    let before: Vec<_> = NAMES
        .iter()
        .map(|name| fs::read(retail.join(name)).unwrap())
        .collect();
    let client = dir.path().join("zerohour");
    assert_eq!(
        retail_media::sync_known(&known(&pins), &retail, &client).unwrap(),
        4
    );
    for (index, name) in NAMES.iter().enumerate() {
        let written = fs::read(client.join(name)).unwrap();
        assert_eq!(fsutil::sha256_hex_upper(&written), pins[index].1, "{name}");
        assert_eq!(
            fs::read(retail.join(name)).unwrap(),
            before[index],
            "{name}"
        );
    }
    // The client folder holds the lower case names the client loads.
    assert!(client.join("binkw32.dll").is_file());
    assert!(!client.join("mss32.dll.gdl").exists());
    assert_eq!(
        retail_media::sync_known(&known(&pins), &retail, &client).unwrap(),
        0
    );
}

#[test]
fn a_damaged_copy_in_the_client_folder_is_repaired() {
    let dir = tempfile::tempdir().unwrap();
    let (retail, pins) = retail(dir.path(), [true; 4]);
    let client = dir.path().join("zerohour");
    retail_media::sync_known(&known(&pins), &retail, &client).unwrap();
    fs::write(client.join("MSS/mssmp3.asi"), b"tampered").unwrap();
    fs::remove_file(client.join("mss32.dll")).unwrap();
    assert_eq!(
        retail_media::sync_known(&known(&pins), &retail, &client).unwrap(),
        2
    );
    assert_eq!(
        fsutil::sha256_file_hex_upper(&client.join("MSS/mssmp3.asi")).unwrap(),
        pins[3].1
    );
}

#[test]
fn a_tampered_file_writes_nothing_and_the_message_names_it_and_the_known_versions() {
    let dir = tempfile::tempdir().unwrap();
    let (retail, pins) = retail(dir.path(), [true; 4]);
    let path = retail.join("MSS/mssmp3.asi");
    let mut bytes = fs::read(&path).unwrap();
    bytes[0x300] ^= 1;
    fs::write(&path, bytes).unwrap();
    let client = dir.path().join("zerohour");
    let error = retail_media::sync_known(&known(&pins), &retail, &client).unwrap_err();
    assert!(matches!(&error, MediaError::Unknown { file, .. } if file == "MSS/mssmp3.asi"));
    let text = error.to_string();
    assert!(
        text.contains("MSS/mssmp3.asi") && text.contains("Test store, build 1"),
        "{text}"
    );
    assert!(
        !client.exists(),
        "nothing is written when one file is unknown"
    );
}

#[test]
fn a_different_signature_is_not_a_different_file() {
    let dir = tempfile::tempdir().unwrap();
    let (retail, pins) = retail(dir.path(), [true; 4]);
    let path = retail.join("mss32.dll");
    let mut bytes = fs::read(&path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xFF;
    fs::write(&path, bytes).unwrap();
    assert!(retail_media::sync_known(&known(&pins), &retail, &dir.path().join("c")).is_ok());
}

#[test]
fn a_file_that_is_no_pe_file_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (retail, pins) = retail(dir.path(), [false; 4]);
    fs::write(retail.join("mss32.dll"), b"not a program").unwrap();
    let error =
        retail_media::sync_known(&known(&pins), &retail, &dir.path().join("c")).unwrap_err();
    assert!(
        matches!(&error, MediaError::Unknown { file, .. } if file == "mss32.dll"),
        "{error}"
    );
}

#[test]
fn a_missing_retail_file_is_reported_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let (retail, pins) = retail(dir.path(), [false; 4]);
    fs::remove_file(retail.join("MSS/mssds3d.m3d")).unwrap();
    let error =
        retail_media::sync_known(&known(&pins), &retail, &dir.path().join("c")).unwrap_err();
    assert!(
        matches!(&error, MediaError::Missing(file) if file == "MSS/mssds3d.m3d"),
        "{error}"
    );
}

#[test]
fn a_link_in_the_client_folder_is_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let (retail, pins) = retail(dir.path(), [false; 4]);
    let (client, outside) = (dir.path().join("zerohour"), dir.path().join("outside"));
    fs::create_dir_all(&client).unwrap();
    fs::create_dir_all(&outside).unwrap();
    // A junction stands in for the MSS folder.
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(client.join("MSS"))
        .arg(&outside)
        .output()
        .unwrap()
        .status;
    assert!(status.success());
    assert!(retail_media::sync_known(&known(&pins), &retail, &client).is_err());
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

#[test]
fn the_publisher_leaves_the_retail_files_out_and_says_which() {
    let dir = tempfile::tempdir().unwrap();
    let stage = dir.path().join("stage");
    fs::create_dir_all(stage.join("MSS")).unwrap();
    fs::create_dir_all(stage.join("data")).unwrap();
    fs::write(stage.join("genonline_zerohour.exe"), vec![7u8; 100]).unwrap();
    fs::write(stage.join("data/a.gpk"), b"pack").unwrap();
    for path in ["mss32.dll", "BINKW32.DLL", "MSS/mssds3d.m3d"] {
        fs::write(stage.join(path), b"retail").unwrap();
    }
    let out = dir.path().join("bucket");
    let published = publish::publish(
        &Request {
            game: Game::ZeroHour,
            release: "r1",
            channel: Channel::Test,
            stage: &stage,
            out: &out,
            sequence: None,
            replay: None,
        },
        None,
    )
    .unwrap();
    assert_eq!(published.files, 2);
    let mut excluded = published.excluded.clone();
    excluded.sort();
    assert_eq!(excluded, ["BINKW32.DLL", "MSS/mssds3d.m3d", "mss32.dll"]);
    let manifest = fs::read_to_string(out.join("v1/releases/zerohour/r1/manifest.json")).unwrap();
    for name in ["mss32", "BINKW32", "MSS/", "binkw32"] {
        assert!(!manifest.contains(name), "{name} is in the manifest");
    }
    // Their bytes are not in the store either.
    assert_eq!(fs::read_dir(out.join("v1/store")).unwrap().count(), 2);
}

/// Reads the retail installs named by `GENONLINE_RETAIL_DIRS`, folders separated by `;`, and
/// checks that each one yields the pinned files. Run it with `--ignored`.
#[test]
#[ignore = "needs retail installs on this machine"]
fn the_retail_installs_on_this_machine_yield_the_pinned_files() {
    let dirs = std::env::var("GENONLINE_RETAIL_DIRS").expect("GENONLINE_RETAIL_DIRS");
    for dir in dirs.split(';').filter(|dir| !dir.is_empty()) {
        let scratch = tempfile::tempdir().unwrap();
        let written = retail_media::sync(Game::ZeroHour, Path::new(dir), scratch.path());
        assert_eq!(written.unwrap(), 11, "{dir}");
    }
}
