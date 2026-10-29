//! The content patch packer (`updater::pack`, `examples/patch_pack.rs`): what it writes is what
//! the launcher's updater accepts, byte for byte reproducible, and bad input is refused.

use generals_online_prototype::{
    config::UpdaterSettings,
    fsutil,
    updater::{
        Cancel, UpdateManifest, extract,
        pack::{PackRequest, pack, validate_entry_name},
        plan,
    },
};
use std::{fs, path::Path, process::Command};

fn fixture(root: &Path) {
    for (path, bytes) in [
        ("W3DZH_patch.big", &b"BIGF patch data"[..]),
        ("Data/INI/Weapon.ini", b"; weapon tweaks"),
        ("Maps/Tiny Map/Tiny Map.map", b"map bytes"),
    ] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
}

fn request(input: &Path, out: &Path) -> PackRequest {
    PackRequest {
        input: input.to_owned(),
        version: "250101".into(),
        url_base: Some("https://cdn.example.com/patches".into()),
        notes: Some("https://example.com/notes/250101".into()),
        name: None,
        out: out.to_owned(),
        required: false,
    }
}

#[test]
fn the_launcher_accepts_the_manifest_and_the_zip() {
    let settings = UpdaterSettings::load_validated().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in");
    fixture(&input);
    let report = pack(&request(&input, &dir.path().join("out")), &settings).unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(report.files, 3);

    let manifest = UpdateManifest::parse(&fs::read(&report.manifest).unwrap()).unwrap();
    assert_eq!(manifest.version, "250101");
    assert_eq!(
        manifest.download_url,
        "https://cdn.example.com/patches/GeneralsOnline_portable_250101.zip"
    );
    assert_eq!(manifest.size, fs::metadata(&report.zip).unwrap().len());
    assert_eq!(
        manifest.sha256,
        fsutil::sha256_file_hex_upper(&report.zip).unwrap()
    );
    assert_eq!(manifest.release_identity(&settings), "250101");

    // Independent of the packer's own self-check: extract and plan the zip here.
    let payload = dir.path().join("payload");
    let extracted = extract::extract_safely(&report.zip, &payload, &Cancel::new()).unwrap();
    assert_eq!(extracted, 3);
    let (game, documents) = (dir.path().join("game"), dir.path().join("docs"));
    fs::create_dir_all(&game).unwrap();
    let planned = plan::plan_files(&payload, &game, &documents, &settings, true).unwrap();
    assert_eq!(planned.len(), 3);
    // `Maps` is re-rooted into Documents by the configured path overrides.
    assert!(
        planned
            .iter()
            .any(|p| p.destination.starts_with(&documents))
    );
    assert!(planned.iter().any(|p| p.destination.starts_with(&game)));
}

#[test]
fn required_is_written_only_when_asked() {
    let settings = UpdaterSettings::load_validated().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in");
    fixture(&input);
    let plain = pack(&request(&input, &dir.path().join("plain")), &settings).unwrap();
    let json = fs::read_to_string(&plain.manifest).unwrap();
    assert!(!json.contains("required"), "{json}");
    assert!(!UpdateManifest::parse(json.as_bytes()).unwrap().required);

    let mut required = request(&input, &dir.path().join("required"));
    required.required = true;
    let report = pack(&required, &settings).unwrap();
    let json = fs::read_to_string(&report.manifest).unwrap();
    assert!(json.contains("\"required\": true"), "{json}");
    assert!(UpdateManifest::parse(json.as_bytes()).unwrap().required);
    assert_eq!(report.sha256, plain.sha256);
}

#[test]
fn output_is_deterministic() {
    let settings = UpdaterSettings::load_validated().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in");
    fixture(&input);
    let first = pack(&request(&input, &dir.path().join("out1")), &settings).unwrap();
    // File modification times must not leak into the zip.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    for path in ["W3DZH_patch.big", "Data/INI/Weapon.ini"] {
        let path = input.join(path);
        let bytes = fs::read(&path).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let second = pack(&request(&input, &dir.path().join("out2")), &settings).unwrap();
    assert_eq!(
        fs::read(&first.zip).unwrap(),
        fs::read(&second.zip).unwrap()
    );
    assert_eq!(
        fs::read(&first.manifest).unwrap(),
        fs::read(&second.manifest).unwrap()
    );
    assert_eq!(first.sha256, second.sha256);
}

#[test]
fn invalid_input_is_refused() {
    let settings = UpdaterSettings::load_validated().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in");
    fixture(&input);
    let out = dir.path().join("out");
    let fails = |change: &dyn Fn(&mut PackRequest)| {
        let mut request = request(&input, &out);
        change(&mut request);
        pack(&request, &settings).is_err()
    };
    assert!(fails(&|r| r.version = " ".into()));
    assert!(fails(
        &|r| r.url_base = Some("http://cdn.example.com/".into())
    ));
    assert!(fails(&|r| r.name = Some("..\\evil.zip".into())));
    assert!(fails(&|r| r.name = Some("package.exe".into())));
    assert!(fails(&|r| r.input = dir.path().join("missing")));
    assert!(fails(&|r| r.out = input.join("out")));
    let empty = dir.path().join("empty");
    fs::create_dir_all(&empty).unwrap();
    assert!(fails(&|r| r.input = empty.clone()));
    assert!(!out.join("manifest.json").exists());
}

#[test]
fn names_the_launcher_rejects_are_refused() {
    for bad in [
        "../evil.txt",
        "a/../../b",
        "/abs.txt",
        "C:/abs.txt",
        "f.txt:stream",
        "./",
    ] {
        assert!(validate_entry_name(bad).is_err(), "{bad}");
    }
    for good in [
        "a.txt",
        "Data/INI/Weapon.ini",
        "Maps\\Tiny Map\\Tiny Map.map",
    ] {
        assert!(validate_entry_name(good).is_ok(), "{good}");
    }
}

#[test]
fn a_folder_with_a_link_is_refused() {
    let settings = UpdaterSettings::load_validated().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in");
    fixture(&input);
    let outside = dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.txt"), b"x").unwrap();
    // A directory junction needs no administrator rights; skip where it cannot be made.
    let linked = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(input.join("link"))
        .arg(&outside)
        .output()
        .is_ok_and(|o| o.status.success());
    if !linked {
        return;
    }
    let error = pack(&request(&input, &dir.path().join("out")), &settings).unwrap_err();
    assert!(error.contains("link"), "{error}");
}
