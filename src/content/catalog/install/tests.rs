use super::*;
use crate::content::catalog::{
    Kind,
    installed::tests::{item, place},
};
use std::io::Cursor;

fn no_progress() -> impl FnMut(Progress) {
    |_| {}
}

/// A zip with `(name, bytes)` entries; a name ending in `/` is a folder, `->` makes a link.
fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for (name, data) in entries {
        if let Some((link, target)) = name.split_once("->") {
            writer.add_symlink(link, target, options).unwrap();
        } else if name.ends_with('/') {
            writer.add_directory(*name, options).unwrap();
        } else {
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
    }
    writer.finish().unwrap().into_inner()
}

/// A 7z with `(name, bytes, Windows attributes)` entries; a name ending in `/` is a folder.
fn seven_zip(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut writer = sevenz_rust2::ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
    for (name, data, attributes) in entries {
        let mut entry = match name.strip_suffix('/') {
            Some(folder) => sevenz_rust2::ArchiveEntry::new_directory(folder),
            None => sevenz_rust2::ArchiveEntry::new_file(name),
        };
        if *attributes != 0 {
            entry.has_windows_attributes = true;
            entry.windows_attributes = *attributes;
        }
        let reader = (!entry.is_directory).then_some(*data);
        writer.push_archive_entry(entry, reader).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn vint(mut value: u64, out: &mut Vec<u8>) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// A RAR5 block: CRC32, size, then `body` (type, flags and fields).
fn rar_block(body: &[u8]) -> Vec<u8> {
    let mut data = Vec::new();
    vint(body.len() as u64, &mut data);
    data.extend_from_slice(body);
    let mut block = crc32fast::hash(&data).to_le_bytes().to_vec();
    block.extend(data);
    block
}

/// One member of a test RAR: host OS 0 is Windows, 1 Unix; `redirect` is a RAR5 redirection
/// type (1 Unix symlink, 3 junction) with its target.
struct RarMember<'a> {
    name: &'a str,
    data: &'a [u8],
    host: u64,
    attributes: u64,
    redirect: Option<(u64, &'a str)>,
}

fn member<'a>(name: &'a str, data: &'a [u8]) -> RarMember<'a> {
    RarMember {
        name,
        data,
        host: 0,
        attributes: 0x20,
        redirect: None,
    }
}

/// A stored (uncompressed) RAR5 archive, written here because no rar tool is at hand.
fn rar(members: &[RarMember]) -> Vec<u8> {
    let mut out = b"Rar!\x1a\x07\x01\x00".to_vec();
    out.extend(rar_block(&[1, 0, 0]));
    for member in members {
        let mut extra = Vec::new();
        if let Some((kind, target)) = member.redirect {
            let mut record = Vec::new();
            for value in [5, kind, 0, target.len() as u64] {
                vint(value, &mut record);
            }
            record.extend(target.as_bytes());
            vint(record.len() as u64, &mut extra);
            extra.extend(record);
        }
        let mut body = Vec::new();
        let flags = if extra.is_empty() { 2 } else { 3 };
        vint(2, &mut body);
        vint(flags, &mut body);
        if !extra.is_empty() {
            vint(extra.len() as u64, &mut body);
        }
        for value in [
            member.data.len() as u64,
            4,
            member.data.len() as u64,
            member.attributes,
        ] {
            vint(value, &mut body);
        }
        body.extend(crc32fast::hash(member.data).to_le_bytes());
        for value in [0, member.host, member.name.len() as u64] {
            vint(value, &mut body);
        }
        body.extend(member.name.as_bytes());
        body.extend(extra);
        out.extend(rar_block(&body));
        out.extend_from_slice(member.data);
    }
    out.extend(rar_block(&[5, 0, 0]));
    out
}

struct Fixture {
    _dir: tempfile::TempDir,
    game: PathBuf,
    archive: PathBuf,
}

fn fixture(bytes: &[u8]) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let game = dir.path().join("zerohour");
    let archive = dir.path().join("download");
    fs::write(&archive, bytes).unwrap();
    Fixture {
        _dir: dir,
        game,
        archive,
    }
}

fn install_bytes(bytes: &[u8], name: &str) -> (Fixture, Result<Installed, CatalogError>) {
    let fixture = fixture(bytes);
    let mod_item = item(Kind::Mod, "Rise Of The Reds", "1.87");
    let result = install_file(
        &fixture.game,
        &mod_item,
        &fixture.archive,
        name,
        &Cancel::new(),
        &mut no_progress(),
    );
    (fixture, result)
}

/// The files below `folder`, relative, with `/`, sorted.
fn tree(folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut pending = vec![folder.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            if entry.file_type().unwrap().is_dir() {
                pending.push(entry.path());
            } else {
                let relative = entry.path().strip_prefix(folder).unwrap().to_owned();
                found.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    found.sort();
    found
}

fn assert_installed(fixture: &Fixture, result: Result<Installed, CatalogError>, files: &[&str]) {
    let installed = result.unwrap();
    assert_eq!(installed.id, "rise-of-the-reds@1.87");
    assert_eq!(
        installed.folder,
        layout::mods_dir(&fixture.game).join(&installed.id)
    );
    let mut expected: Vec<String> = files.iter().map(|file| (*file).to_owned()).collect();
    expected.push(installed::RECORD.to_owned());
    expected.sort();
    assert_eq!(tree(&installed.folder), expected);
    assert_eq!(
        tree(&layout::mods_staging_dir(&fixture.game)),
        Vec::<String>::new(),
        "staging is clean"
    );
}

fn assert_refused(fixture: &Fixture, result: Result<Installed, CatalogError>) {
    assert!(matches!(result, Err(CatalogError::Unsafe(_))), "{result:?}");
    assert!(installed::list_installed(&fixture.game).is_empty());
    assert!(!fixture.game.parent().unwrap().join("evil.txt").exists());
    assert_eq!(
        tree(&layout::mods_staging_dir(&fixture.game)),
        Vec::<String>::new()
    );
}

#[test]
fn the_content_root_is_found_below_wrapper_folders() {
    let dir = tempfile::tempdir().unwrap();
    let make = |relative: &str| {
        let path = dir.path().join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "x").unwrap();
    };
    make("direct/a.BIG");
    make("gib/x/y/mod.gib");
    make("folders/w/readme.txt");
    make("folders/w/Data/INI/a.ini");
    make("deep/1/2/3/4/a.big");
    make("deeper/1/2/3/4/5/a.big");
    make("two/a/x.big");
    make("two/b/y.big");
    make("none/readme.txt");
    let root = |name: &str| content_root(&dir.path().join(name));
    assert_eq!(root("direct"), Some(dir.path().join("direct")));
    assert_eq!(root("gib"), Some(dir.path().join("gib/x/y")));
    assert_eq!(root("folders"), Some(dir.path().join("folders/w")));
    assert_eq!(root("deep"), Some(dir.path().join("deep/1/2/3/4")));
    assert_eq!(root("deeper"), None, "five wrappers are too many");
    assert_eq!(root("two"), None, "two folders are no wrapper");
    assert_eq!(root("none"), None);
}

#[test]
fn a_zip_installs_its_game_data_without_programs() {
    let (fixture, result) = install_bytes(
        &zip(&[
            ("RotR 1.87/", b""),
            ("RotR 1.87/!RotR_Art.gib", b"BIGF art"),
            ("RotR 1.87/Data/INI/a.ini", b"ini"),
            ("RotR 1.87/Launcher.EXE", b"MZ"),
            ("RotR 1.87/tools/fix.bat", b"del"),
        ]),
        "rotr.zip",
    );
    assert_installed(&fixture, result, &["!RotR_Art.big", "Data/INI/a.ini"]);
}

#[test]
fn every_kind_of_program_or_script_is_dropped() {
    for name in [
        "a.exe",
        "a.DLL",
        "a.asi",
        "a.CPL",
        "a.hta",
        "a.reg",
        "a.wsf",
        "a.wsh",
        "a.jse",
        "a.vbe",
        "a.pif",
        "a.msc",
        "a.jar",
        "a.url",
        "a.scf",
        "a.inf",
        "a.sys",
        "a.drv",
        "a.ocx",
        "a.chm",
        "a.application",
        "a.appref-ms",
        "a.SettingContent-ms",
        "a.library-ms",
        "a.msp",
        "a.psm1",
        "a.xll",
        "a.iso",
        "a.img",
        "a.vhd",
        "Sub/a.VHDX",
        "a.asi. ",
    ] {
        assert!(is_blocked(name), "{name}");
    }
    for name in ["a.big", "a.ini", "a.txt", "Data/a.str", "readme"] {
        assert!(!is_blocked(name), "{name}");
    }
}

#[test]
fn unsafe_zips_are_refused() {
    for entries in [
        &[("../evil.txt", &b"x"[..])][..],
        &[("a/../../evil.txt", b"x")],
        &[("C:/evil.txt", b"x")],
        &[("a.big:stream", b"x")],
        &[("a\u{1}.big", b"x")],
        &[("a.big", b"1"), ("A.BIG", b"2")],
        &[("a.big", b"1"), ("link.big->../../evil.txt", b"")],
        &[("a.big", b"1"), ("Data/CON.ini", b"x")],
        &[("a.big", b"1"), ("lpt1 .big", b"x")],
        &[("a.big", b"1"), ("Data./a.ini", b"x")],
        // Windows would write it as `fix.dll`, so it is refused rather than dropped.
        &[("a.big", b"1"), ("tools/fix.dll.", b"MZ")],
    ] {
        let (fixture, result) = install_bytes(&zip(entries), "x.zip");
        assert_refused(&fixture, result);
    }
}

/// An entry name reaches the log and the UI escaped: no line break or terminal escape of its own.
#[test]
fn bad_entry_names_are_shown_escaped() {
    let name = "a\r\nINFO forged\u{1b}[31m.big";
    let bare = |text: String| {
        assert!(!text.contains(['\r', '\n', '\u{1b}']), "{text}");
    };
    let (_fixture, result) = install_bytes(&zip(&[(name, b"x")]), "x.zip");
    bare(result.unwrap_err().to_string());
    let (_fixture, result) = install_bytes(
        &zip(&[("a.big", b"1"), (&format!("{name}->x"), b"")]),
        "x.zip",
    );
    bare(result.unwrap_err().to_string());
    let (_fixture, result) = install_bytes(&rar(&[member(name, b"x")]), "m.rar");
    bare(result.unwrap_err().to_string());
}

#[test]
fn a_7z_installs_and_its_links_are_refused() {
    let (fixture, result) = install_bytes(
        &seven_zip(&[
            ("Mod/", b"", 0),
            ("Mod/a.big", b"BIGF", 0x20),
            ("Mod/setup.msi", b"x", 0),
        ]),
        "m.7z",
    );
    assert_installed(&fixture, result, &["a.big"]);
    for entries in [
        &[("../evil.txt", &b"x"[..], 0u32)][..],
        &[("a.big", b"BIGF", 0), ("link", b"x", 0x420)],
        // A Unix symbolic link as 7-Zip stores it: the mode in the high word.
        &[
            ("a.big", b"BIGF", 0),
            ("link", b"x", 0x8000 | (0o120777 << 16)),
        ],
    ] {
        let (fixture, result) = install_bytes(&seven_zip(entries), "m.7z");
        assert_refused(&fixture, result);
    }
}

#[test]
fn a_rar_installs_and_its_links_are_refused() {
    let (fixture, result) = install_bytes(
        &rar(&[
            member("Mod/Data/a.ini", b"ini"),
            member("Mod/b.gib", b"BIGF"),
            member("Mod/run.cmd", b"x"),
        ]),
        "m.rar",
    );
    assert_installed(&fixture, result, &["Data/a.ini", "b.big"]);
    let unix_link = RarMember {
        host: 1,
        attributes: 0o120777,
        redirect: Some((1, "../../evil.txt")),
        ..member("link", b"")
    };
    let junction = RarMember {
        attributes: 0x410,
        redirect: Some((3, "C:/Windows")),
        ..member("junction", b"")
    };
    for members in [
        vec![member("../evil.txt", b"x")],
        vec![member("a.big", b"BIGF"), member("C:/evil.txt", b"x")],
        vec![member("a.big", b"BIGF"), unix_link],
        vec![member("a.big", b"BIGF"), junction],
        vec![member("a.big", b"1"), member("A.BIG", b"2")],
    ] {
        let (fixture, result) = install_bytes(&rar(&members), "m.rar");
        assert_refused(&fixture, result);
    }
}

#[test]
fn a_bare_big_file_is_the_mod() {
    let (fixture, result) = install_bytes(b"BIGF....data", "VCR%20v1.871.gib");
    assert_installed(&fixture, result, &["VCR%20v1.871.big"]);
    let (fixture, result) = install_bytes(b"BIG4....data", "uc");
    assert_installed(&fixture, result, &["rise-of-the-reds.big"]);
}

#[test]
fn web_pages_and_empty_archives_are_not_mods() {
    let (fixture, result) = install_bytes(b"<!DOCTYPE html><html>", "uc");
    assert!(
        matches!(result, Err(CatalogError::NotAnArchive)),
        "{result:?}"
    );
    assert!(installed::list_installed(&fixture.game).is_empty());
    let (_fixture, result) = install_bytes(&zip(&[("readme.txt", b"hi")]), "x.zip");
    assert!(matches!(result, Err(CatalogError::NoContent)), "{result:?}");
}

/// A second install of the same item fails fast while the first runs; other items still go.
#[test]
fn an_item_installs_once_at_a_time() {
    let fixture = fixture(&zip(&[("a.big", b"BIGF")]));
    let rotr = item(Kind::Mod, "Rise Of The Reds", "1.87");
    let running = Running::start(&fixture.game, &rotr.id()).unwrap();
    let again = install_file(
        &fixture.game,
        &rotr,
        &fixture.archive,
        "x.zip",
        &Cancel::new(),
        &mut no_progress(),
    );
    assert!(matches!(again, Err(CatalogError::Busy(_))), "{again:?}");
    let again = install(&fixture.game, &rotr, &mut no_progress(), &Cancel::new());
    assert!(matches!(again, Err(CatalogError::Busy(_))), "{again:?}");
    let other = install(
        &fixture.game,
        &item(Kind::Mod, "Other", "1"),
        &mut no_progress(),
        &Cancel::new(),
    );
    assert!(matches!(other, Err(CatalogError::NoDownload)), "{other:?}");
    drop(running);
    install_file(
        &fixture.game,
        &rotr,
        &fixture.archive,
        "x.zip",
        &Cancel::new(),
        &mut no_progress(),
    )
    .unwrap();
}

#[test]
fn an_installed_version_is_not_replaced() {
    let bytes = zip(&[("a.big", b"BIGF")]);
    let (fixture, result) = install_bytes(&bytes, "x.zip");
    result.unwrap();
    let again = install_file(
        &fixture.game,
        &item(Kind::Mod, "Rise Of The Reds", "1.87"),
        &fixture.archive,
        "x.zip",
        &Cancel::new(),
        &mut no_progress(),
    );
    assert!(
        matches!(again, Err(CatalogError::AlreadyInstalled(_))),
        "{again:?}"
    );
}

#[test]
fn unpacking_reports_progress_and_stops_when_cancelled() {
    let fixture = fixture(&zip(&[("a.big", &[1u8; 5000][..])]));
    let mut seen = Vec::new();
    unpack(
        &fixture.archive,
        &fixture.game.join("out"),
        &Cancel::new(),
        &mut |progress| seen.push(progress),
    )
    .unwrap();
    assert_eq!(
        seen.last(),
        Some(&Progress {
            phase: Phase::Unpacking,
            done: 5000,
            total: None
        })
    );
    let cancel = Cancel::new();
    cancel.cancel();
    assert!(matches!(
        unpack(
            &fixture.archive,
            &fixture.game.join("cancelled"),
            &cancel,
            &mut no_progress()
        ),
        Err(CatalogError::Cancelled)
    ));
}

fn test_location() -> super::super::S3Location {
    super::super::S3Location {
        host: "example.test".into(),
        bucket: "b".into(),
        folder: "f".into(),
        credentials: None,
    }
}

/// Files an earlier attempt left in the bucket folder that the listing no longer names are
/// deleted before the folder is installed; a link there is removed, never followed.
#[test]
fn a_bucket_folder_keeps_only_listed_files() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("x.bucket");
    let outside = dir.path().join("outside");
    fs::create_dir_all(folder.join("Data/old")).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep.txt"), b"keep").unwrap();
    fs::write(folder.join("Data/a.ini"), b"hello").unwrap();
    fs::write(folder.join("Data/old/stale.ini"), b"x").unwrap();
    fs::write(folder.join("stale.big"), b"x").unwrap();
    fs::write(folder.join("run.exe"), b"MZ").unwrap();
    let linked = crate::updater::testkit::make_dir_link(&folder.join("link"), &outside);
    let objects = [
        S3Object {
            key: "data/A.INI".into(),
            size: 5,
            md5: None,
        },
        S3Object {
            key: "run.exe".into(),
            size: 2,
            md5: None,
        },
    ];
    download_bucket(
        &source::client().unwrap(),
        &test_location(),
        &objects,
        &folder,
        &Cancel::new(),
        &mut no_progress(),
    )
    .unwrap();
    assert_eq!(tree(&folder), ["Data/a.ini"]);
    assert!(!folder.join("Data/old").exists() && !folder.join("link").exists());
    if linked {
        assert!(outside.join("keep.txt").exists());
    }
}

/// A partial download is resumed only from the link it came from.
#[test]
fn a_partial_download_of_another_link_is_discarded() {
    let dir = tempfile::tempdir().unwrap();
    let download = dir.path().join("x.download");
    let part = source::part_path(&download);
    let first = reqwest::Url::parse("https://example.test/a.zip").unwrap();
    let second = reqwest::Url::parse("https://example.test/b.zip").unwrap();
    fs::write(&part, b"partial").unwrap();
    discard_part_of_other_link(&download, &first).unwrap();
    assert!(!part.exists(), "a part of unknown origin is not resumed");
    fs::write(&part, b"partial").unwrap();
    discard_part_of_other_link(&download, &first).unwrap();
    assert!(part.exists(), "the same link resumes");
    discard_part_of_other_link(&download, &second).unwrap();
    assert!(!part.exists(), "another link starts over");
}

/// An archive with too many entries is refused before any entry is written.
#[test]
fn too_many_entries_are_refused_up_front() {
    let unpack_with_two = |bytes: &[u8], format: Format| {
        let fixture = fixture(bytes);
        let root = fixture.game.join("out");
        let (cancel, mut progress) = (Cancel::new(), no_progress());
        let mut unpacker = Unpacker::new(&root, &cancel, &mut progress).unwrap();
        unpacker.max_entries = 2;
        let result = match format {
            Format::Zip => unpack_zip(&fixture.archive, &mut unpacker),
            Format::SevenZip => unpack_7z(&fixture.archive, &mut unpacker),
            _ => unpack_rar(&fixture.archive, &mut unpacker),
        };
        assert!(matches!(result, Err(CatalogError::TooLarge)), "{result:?}");
        root.join("first").exists()
    };
    let zip = zip(&[("first/", b""), ("a.big", b"1"), ("b.big", b"2")]);
    assert!(!unpack_with_two(&zip, Format::Zip), "nothing is written");
    let seven_zip = seven_zip(&[("first/", b"", 0), ("a.big", b"1", 0), ("b.big", b"2", 0)]);
    assert!(
        !unpack_with_two(&seven_zip, Format::SevenZip),
        "nothing is written"
    );
    let rar = rar(&[
        member("first/x.big", b"0"),
        member("a.big", b"1"),
        member("b.big", b"2"),
    ]);
    // A RAR is read as a stream, so its first member may be written before the limit trips.
    unpack_with_two(&rar, Format::Rar);
}

/// Listed sizes that overflow when added up are too large, not a panic or a small total.
#[test]
fn a_listing_whose_sizes_overflow_is_too_large() {
    let dir = tempfile::tempdir().unwrap();
    let location = test_location();
    let objects: Vec<S3Object> = [u64::MAX, 2]
        .into_iter()
        .enumerate()
        .map(|(at, size)| S3Object {
            key: format!("{at}.big"),
            size,
            md5: None,
        })
        .collect();
    let result = download_bucket(
        &source::client().unwrap(),
        &location,
        &objects,
        &dir.path().join("bucket"),
        &Cancel::new(),
        &mut no_progress(),
    );
    assert!(matches!(result, Err(CatalogError::TooLarge)), "{result:?}");
}

#[test]
fn bucket_files_are_checked_by_md5_or_size() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.big");
    fs::write(&file, b"hello").unwrap();
    let md5 = |hex: &str| {
        let mut out = [0u8; 16];
        for (at, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[at * 2..at * 2 + 2], 16).unwrap();
        }
        Some(out)
    };
    let object = |size, md5| S3Object {
        key: "a.big".into(),
        size,
        md5,
    };
    assert!(matches_listing(&file, &object(5, md5("5d41402abc4b2a76b9719d911017c592"))).unwrap());
    assert!(!matches_listing(&file, &object(5, md5("00000000000000000000000000000000"))).unwrap());
    assert!(matches_listing(&file, &object(5, None)).unwrap());
    assert!(!matches_listing(&file, &object(6, None)).unwrap());
    assert!(!matches_listing(&dir.path().join("missing"), &object(5, None)).unwrap());
}

fn check_item(fixture: &Fixture, item: &Item) -> Result<(), CatalogError> {
    check::check(
        &fixture.game,
        &item.id(),
        &mut no_progress(),
        &Cancel::new(),
    )
}

/// Play compares a mod with the list saved at its install: missing and changed files are found,
/// what is not listed is deleted, and the good files and the record stay.
#[test]
fn the_check_finds_damaged_files_and_deletes_only_unlisted_ones() {
    let (_fixture, result) = install_bytes(
        &zip(&[
            ("RotR/gone.big", b"BIGF gone"),
            ("RotR/changed.big", b"BIGF good"),
            ("RotR/Data/INI/a.ini", b"ini"),
        ]),
        "rotr.zip",
    );
    let folder = result.unwrap().folder;
    let files = installed::saved_files(&folder).unwrap();
    fs::remove_file(folder.join("gone.big")).unwrap();
    fs::write(folder.join("changed.big"), b"BIGF evil").unwrap();
    fs::write(folder.join("Data/INI/extra.ini"), b"x").unwrap();

    let damaged =
        check::clean_and_compare(&folder, &files, &mut no_progress(), &Cancel::new()).unwrap();
    let mut damaged: Vec<&str> = damaged.iter().map(|file| file.name.as_str()).collect();
    damaged.sort_unstable();
    assert_eq!(damaged, ["changed.big", "gone.big"]);
    assert_eq!(
        tree(&folder),
        ["Data/INI/a.ini", "catalog.json", "changed.big"]
    );
}

/// The mods of older launchers have no saved list, which must never read as an empty one.
#[test]
fn a_mod_without_a_saved_list_is_left_alone() {
    let fixture = fixture(b"");
    let rotr = item(Kind::Mod, "Rise Of The Reds", "1.87");
    let folder = place(&fixture.game, &rotr);
    check_item(&fixture, &rotr).unwrap();
    assert_eq!(tree(&folder), ["a.big", "catalog.json"]);
}

/// A bucket mod fetches only its damaged file, by its name on the server. The good copy waits in
/// the staging folder as a finished download, so a request for any other file fails the test.
#[test]
fn a_bucket_repair_replaces_only_the_damaged_file() {
    let fixture = fixture(b"");
    let mut rotr = item(Kind::Mod, "Rise Of The Reds", "1.87");
    rotr.s3 = Some(test_location());
    let staging = staging(&fixture.game).unwrap();
    let bucket = staging.join("bucket");
    let server = [("RotR/art.gib", "BIGF art"), ("RotR/Data/a.ini", "ini")];
    fs::create_dir_all(bucket.join("RotR/Data")).unwrap();
    let files = server.map(|(key, text)| {
        fs::write(bucket.join(key), text).unwrap();
        (bucket.join(key), Some(key.to_owned()))
    });
    let root = prepare(
        &rotr,
        &bucket,
        files.to_vec(),
        &mut no_progress(),
        &Cancel::new(),
    )
    .unwrap();
    let folder = move_in(&fixture.game, &rotr, &root, false).unwrap().folder;
    check_item(&fixture, &rotr).unwrap();

    fs::write(folder.join("art.big"), "BIGF bad").unwrap();
    let repair = staging.join(format!("{}.repair/RotR", rotr.id()));
    fs::create_dir_all(&repair).unwrap();
    fs::write(repair.join("art.gib"), "BIGF art").unwrap();
    check_item(&fixture, &rotr).unwrap();
    assert_eq!(fs::read(folder.join("art.big")).unwrap(), b"BIGF art");
    assert_eq!(tree(&folder), ["Data/a.ini", "art.big", "catalog.json"]);
}

/// An archive mod is replaced as a whole, and only once the new copy is ready.
#[test]
fn a_failed_archive_repair_keeps_the_installed_folder() {
    let (fixture, result) = install_bytes(&zip(&[("a.big", b"BIGF old")]), "x.zip");
    let folder = result.unwrap().folder;
    let replace_with = |bytes: &[u8]| {
        fs::write(&fixture.archive, bytes).unwrap();
        install_file_running(
            &fixture.game,
            &item(Kind::Mod, "Rise Of The Reds", "1.87"),
            &fixture.archive,
            "x.zip",
            true,
            &Cancel::new(),
            &mut no_progress(),
        )
    };
    let failed = replace_with(&zip(&[("readme.txt", b"hi")]));
    assert!(matches!(failed, Err(CatalogError::NoContent)), "{failed:?}");
    assert_eq!(fs::read(folder.join("a.big")).unwrap(), b"BIGF old");

    replace_with(&zip(&[("a.big", b"BIGF new")])).unwrap();
    assert_eq!(fs::read(folder.join("a.big")).unwrap(), b"BIGF new");
}
