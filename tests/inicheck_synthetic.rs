//! INI check (`src/inicheck`) on synthetic installs: GenVersion parity vectors and
//! differential analysis.

use std::path::{Path, PathBuf};

use generals_online_prototype::inicheck::analysis::{
    CulpritKind, Verdict, analyze, analyze_against,
};
use generals_online_prototype::inicheck::engine::Exclusions;
use generals_online_prototype::inicheck::fixtures;
use generals_online_prototype::inicheck::known_good::{ArchiveFingerprint, Reference};
use generals_online_prototype::inicheck::scan::{Fallback, Scan, ScanOptions, scan};
use generals_online_prototype::inicheck::{
    RetailHealth, RetailReference, RetailRequest, big, fix, retail,
};

fn tmp(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("gic-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn do_scan(game_dir: &Path, mod_path: Option<PathBuf>, disable_patch: bool) -> Scan {
    let ud = game_dir.parent().unwrap().join("userdata");
    std::fs::create_dir_all(&ud).unwrap();
    scan(ScanOptions {
        game_dir: game_dir.into(),
        user_data: Some(ud),
        fallback: Fallback::None,
        mod_path,
        disable_patch_arg: disable_patch,
    })
}

fn crc(s: &Scan) -> String {
    format!("{:08X}", s.setup.compute(&Exclusions::default()).crc)
}

/// Values produced by GenVersion's `gencrc` on the same fixtures
/// (`cargo run --example make_fixtures`, then `gencrc --installpath ...`).
#[test]
fn genversion_parity_vectors() {
    let root = tmp("vectors");
    let f1 = root.join("f1").join("game");
    fixtures::zh_plain(&f1);
    assert_eq!(crc(&do_scan(&f1, None, false)), "185DEF05");

    let f2 = root.join("f2").join("game");
    fixtures::zh_layers(&f2);
    assert_eq!(crc(&do_scan(&f2, None, false)), "CA2401DF");
    let m = Some(root.join("f2").join("mod.big"));
    assert_eq!(crc(&do_scan(&f2, m, false)), "CA24F9DE");

    let f3 = root.join("f3").join("game");
    fixtures::zh_go(&f3);
    // gencrc --sideload <patch> (GenVersion always skips Data\INI\INIZH.big)
    assert_eq!(crc(&do_scan(&f3, None, false)), "0E51AB83");
    assert_eq!(crc(&do_scan(&f3, None, true)), "FE50AB83");

    let f4 = root.join("f4").join("game");
    fixtures::zh_edge(&f4);
    assert_eq!(crc(&do_scan(&f4, None, false)), "A07587BA");
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn extra_archive_and_loose_file_are_found() {
    let root = tmp("layers");
    let g = root.join("game");
    fixtures::zh_layers(&g);
    let s = do_scan(&g, None, false);
    let r = analyze_against(&s, 0x185D_EF05);
    assert_eq!(r.verdict, Verdict::Mismatch);
    let titles: Vec<&str> = r.culprits.iter().map(|c| c.title.as_str()).collect();
    assert!(titles.iter().any(|t| t.contains("a.big")), "{titles:?}");
    assert!(
        titles.iter().any(|t| t.contains("AmericaInfantry.ini")),
        "{titles:?}"
    );
    // z.big sorts after INIZH.big, so all its files are hidden: not a culprit.
    assert!(!titles.iter().any(|t| t.contains("z.big")), "{titles:?}");
    assert!(
        r.differential
            .iter()
            .any(|d| d.item == "z.big" && !d.changes_crc)
    );
    // neither alone fixes it, both together do
    assert!(r.culprits.iter().all(|c| !c.fixes_alone));
    assert_eq!(r.all_removed_crc.as_deref(), Some("185DEF05"));
    // loose file overrides INIZH.big in the load-order explanation
    let loose = r
        .sources
        .iter()
        .find(|s| s.label.starts_with("loose"))
        .unwrap();
    assert_eq!(
        loose.overrides[0].file,
        "Data\\INI\\Object\\AmericaInfantry.ini"
    );
    assert_eq!(loose.overrides[0].instead_of, vec!["INIZH.big".to_string()]);
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn data_ini_inizh_copy_is_ignored_and_subfolder_copy_is_a_culprit() {
    let root = tmp("stale");
    let g = root.join("game");
    std::fs::create_dir_all(g.join("Data\\INI")).unwrap();
    std::fs::write(g.join("INIZH.big"), big::build(&fixtures::base_files())).unwrap();
    let clean = crc(&do_scan(&g, None, false));
    let other = big::build(&[("Data\\INI\\Weapon.ini", b"Weapon Gun\n  Damage = 5\nEnd\n")]);
    // GeneralsOnline ignores Data\INI\INIZH.big entirely
    std::fs::write(g.join("Data\\INI\\INIZH.big"), &other).unwrap();
    let go = do_scan(&g, None, false);
    assert_eq!(crc(&go), clean);
    assert_eq!(go.skipped.len(), 1);
    std::fs::remove_file(g.join("Data\\INI\\INIZH.big")).unwrap();
    // a copy in another subfolder sorts before INIZH.big and wins
    std::fs::create_dir_all(g.join("Backup")).unwrap();
    std::fs::write(g.join("Backup\\INIZH.big"), &other).unwrap();
    let dup = do_scan(&g, None, false);
    assert_ne!(crc(&dup), clean);
    let r = analyze_against(&dup, u32::from_str_radix(&clean, 16).unwrap());
    let c = &r.culprits[0];
    assert_eq!(c.kind, CulpritKind::DuplicateIniZh);
    assert!(c.fixes_alone);
    assert_eq!(c.movable, vec![g.join("Backup\\INIZH.big")]);
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn community_patch_disabled_missing_and_overridden() {
    let root = tmp("patch");
    let g = root.join("game");
    fixtures::zh_go(&g);
    for f in ["990_Decals.big", "!Early.big"] {
        std::fs::remove_file(g.join(f)).unwrap();
    }
    // healthy GO install: expected value = INIZH + patch, which matches
    let r = analyze(&do_scan(&g, None, false));
    assert_eq!(r.verdict, Verdict::Match, "{}", r.summary);
    let expected = r.crc.clone();

    // disabled via settings.json
    let settings = root
        .join("userdata")
        .join("GeneralsOnlineData")
        .join("settings.json");
    std::fs::write(
        &settings,
        r#"{"data_packs":{"use_community_data_patch":false}}"#,
    )
    .unwrap();
    let r = analyze(&do_scan(&g, None, false));
    assert_eq!(r.verdict, Verdict::Mismatch);
    assert_eq!(r.expected[0].crc.as_deref(), Some(expected.as_str()));
    assert_eq!(r.culprits[0].kind, CulpritKind::PatchDisabled);
    assert!(r.culprits[0].fixes_alone);
    std::fs::remove_file(&settings).unwrap();

    // archive sorting before the patch overrides it
    std::fs::write(
        g.join("!Early.big"),
        big::build(&[("Data\\INI\\Armor.ini", b"Armor Plate\n  Armor = 1%\nEnd\n")]),
    )
    .unwrap();
    let r = analyze(&do_scan(&g, None, false));
    assert_eq!(r.verdict, Verdict::Mismatch);
    let c = r
        .culprits
        .iter()
        .find(|c| c.title.contains("!Early.big"))
        .unwrap();
    assert!(
        c.fixes_alone && c.why.contains("overrides 1 file of the community patch"),
        "{}",
        c.why
    );
    // an archive sorting after the patch does not beat it
    std::fs::remove_file(g.join("!Early.big")).unwrap();
    std::fs::write(
        g.join("zzz.big"),
        big::build(&[("Data\\INI\\Armor.ini", b"Armor Plate\n  Armor = 1%\nEnd\n")]),
    )
    .unwrap();
    let r = analyze(&do_scan(&g, None, false));
    assert_eq!(r.verdict, Verdict::Match);
    std::fs::remove_file(g.join("zzz.big")).unwrap();

    // missing patch file
    std::fs::remove_dir_all(root.join("userdata").join("GeneralsOnlineGameData")).unwrap();
    let r = analyze(&do_scan(&g, None, false));
    assert_eq!(r.verdict, Verdict::Unknown);
    assert_eq!(r.culprits[0].kind, CulpritKind::PatchMissing);
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn generals_folder_archive_adds_unique_files_only() {
    let root = tmp("fallback");
    let g = root.join("game");
    let gdir = root.join("generals");
    std::fs::create_dir_all(&g).unwrap();
    std::fs::create_dir_all(&gdir).unwrap();
    std::fs::write(g.join("INIZH.big"), big::build(&fixtures::base_files())).unwrap();
    // same file as ZH (hidden) + one new file (added)
    std::fs::write(
        gdir.join("!Hotkeys.big"),
        big::build(&[
            ("Data\\INI\\Weapon.ini", b"x\n"),
            ("Data\\INI\\Object\\NewUnit.ini", b"Object New\nEnd\n"),
        ]),
    )
    .unwrap();
    let ud = root.join("userdata");
    std::fs::create_dir_all(&ud).unwrap();
    let opts = |fb| ScanOptions {
        game_dir: g.clone(),
        user_data: Some(ud.clone()),
        fallback: fb,
        mod_path: None,
        disable_patch_arg: false,
    };
    let clean = scan(opts(Fallback::None))
        .setup
        .compute(&Exclusions::default())
        .crc;
    let s = scan(opts(Fallback::Dir(gdir.clone())));
    let r = analyze_against(&s, clean);
    let c = &r.culprits[0];
    assert_eq!(c.kind, CulpritKind::GeneralsFolderArchive);
    assert!(c.fixes_alone);
    let f = s.setup.compute(&Exclusions::default());
    let w = f
        .files
        .iter()
        .find(|f| f.key == "data\\ini\\weapon.ini")
        .unwrap();
    assert_eq!(s.setup.sources[w.winner].label, "INIZH.big");
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn fix_then_undo_on_copy_restores_crc() {
    let root = tmp("fixundo");
    let g = root.join("game");
    fixtures::zh_layers(&g);
    let before = crc(&do_scan(&g, None, false));
    let r = analyze_against(&do_scan(&g, None, false), 0x185D_EF05);
    let files = generals_online_prototype::inicheck::check::movable_files(&r);
    fix::move_out(&g, &[], &files).unwrap();
    assert_eq!(crc(&do_scan(&g, None, false)), "185DEF05");
    fix::undo(&g).unwrap();
    assert_eq!(crc(&do_scan(&g, None, false)), before);
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn corrupt_and_empty_archives_are_reported() {
    let root = tmp("corrupt");
    let g = root.join("game");
    fixtures::zh_plain(&g);
    std::fs::write(g.join("broken.big"), b"BIGFxxxx").unwrap();
    std::fs::write(g.join("empty.big"), b"").unwrap();
    let s = do_scan(&g, None, false);
    assert_eq!(crc(&s), "185DEF05");
    let errs: Vec<_> = s
        .setup
        .sources
        .iter()
        .filter(|x| x.error.is_some())
        .map(|x| x.label.clone())
        .collect();
    assert_eq!(
        errs,
        vec!["broken.big".to_string(), "empty.big".to_string()]
    );
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn missing_generals_online_is_reported_instead_of_retail_rules() {
    use generals_online_prototype::inicheck::check::{CheckError, CheckRequest, run_check};
    let root = tmp("nogo");
    let g = root.join("game");
    fixtures::zh_plain(&g);
    let req = CheckRequest {
        game_dir: Some(g.clone()),
        user_data: Some(root.join("userdata")),
        // never read the machine's registry or Generals folder in a test
        fallback: Fallback::None,
        ..Default::default()
    };
    match run_check(&req) {
        Err(e @ CheckError::NoGeneralsOnline(_)) => {
            assert!(
                e.to_string()
                    .starts_with("GeneralsOnline isn't installed in this Zero Hour folder")
            );
        }
        other => panic!("expected NoGeneralsOnline, got {other:?}"),
    }
    // the same folder with a GeneralsOnline client present is checked
    std::fs::write(g.join("GeneralsOnlineZH.exe"), b"MZ").unwrap();
    assert!(run_check(&req).is_ok());
    // ... and so is a folder with only the renamed client (odd/tasks/client-rename.md S1)
    std::fs::remove_file(g.join("GeneralsOnlineZH.exe")).unwrap();
    std::fs::write(g.join("genonline_zerohour.exe"), b"MZ").unwrap();
    assert!(run_check(&req).is_ok());
    std::fs::write(g.join("GeneralsOnlineZH_60.exe"), b"MZ").unwrap();
    let info = generals_online_prototype::inicheck::install::generals_online_info(&g, &root);
    assert_eq!(
        info.client_exes,
        ["genonline_zerohour.exe", "GeneralsOnlineZH_60.exe"],
        "the renamed client is listed first"
    );
    // a folder without INIZH.big is not a Zero Hour folder
    let empty = root.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let req = CheckRequest {
        game_dir: Some(empty),
        ..Default::default()
    };
    assert!(matches!(run_check(&req), Err(CheckError::NoInstall(_))));
    std::fs::remove_dir_all(&root).ok();
}

/// The check of a fixture folder: its own user data, never the machine's registry.
fn go_request(game: &Path) -> generals_online_prototype::inicheck::CheckRequest {
    generals_online_prototype::inicheck::CheckRequest {
        game_dir: Some(game.to_path_buf()),
        user_data: Some(game.parent().unwrap().join("userdata")),
        fallback: Fallback::None,
        ..Default::default()
    }
}

/// S14: the health function setup and the launcher share: a GeneralsOnline folder with extra
/// archives is a fixable mismatch naming them; a folder without GeneralsOnline is not judged.
#[test]
fn health_names_the_files_to_move_aside() {
    use generals_online_prototype::inicheck::{Health, health_with};
    let root = tmp("health");
    let g = root.join("game");
    fixtures::zh_go(&g);
    let Health::Fixable { files } = health_with(&go_request(&g)) else {
        panic!(
            "expected a fixable mismatch: {:?}",
            health_with(&go_request(&g))
        );
    };
    let names: Vec<String> = files
        .iter()
        .map(|f| f.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert!(names.contains(&"990_Decals.big".to_owned()), "{names:?}");
    assert!(files.iter().all(|f| f.starts_with(&g)), "{files:?}");
    let plain = root.join("plain").join("game");
    fixtures::zh_plain(&plain);
    assert!(matches!(
        health_with(&go_request(&plain)),
        Health::Unknown(reason) if reason.contains("GeneralsOnline isn't installed")
    ));
    std::fs::remove_dir_all(&root).ok();
}

/// S14 (L32): the fix checks again right before moving and moves exactly what that fresh check
/// names, not an older list; undo puts every moved file back.
#[test]
fn the_fix_moves_only_the_freshly_found_files_and_undo_restores_them() {
    use generals_online_prototype::inicheck::{
        Health, can_undo, fix_now, health::undo, health_with,
    };
    let root = tmp("fresh");
    let g = root.join("game");
    fixtures::zh_go(&g);
    let Health::Fixable { files: stale } = health_with(&go_request(&g)) else {
        panic!("expected a fixable mismatch");
    };
    // After the earlier check: one culprit is gone, a new one appeared.
    let gone = stale[0].clone();
    std::fs::remove_file(&gone).unwrap();
    let added = g.join("Data").join("INI").join("Armor.ini");
    std::fs::create_dir_all(added.parent().unwrap()).unwrap();
    std::fs::write(&added, b"Armor Plate\n  Armor = 3%\nEnd\n").unwrap();
    let Health::Fixable { files: fresh } = health_with(&go_request(&g)) else {
        panic!("expected a fixable mismatch after the change");
    };
    assert!(
        fresh.contains(&added) && !fresh.contains(&gone),
        "{fresh:?}"
    );
    let moves = fix_now(&go_request(&g)).unwrap();
    let mut moved: Vec<PathBuf> = moves.iter().map(|m| m.from.clone()).collect();
    let mut expected = fresh.clone();
    moved.sort();
    expected.sort();
    assert_eq!(moved, expected);
    for m in &moves {
        assert!(!m.from.exists() && m.to.exists());
        assert!(m.to.starts_with(g.join(fix::BACKUP_DIR)), "{:?}", m.to);
    }
    assert!(can_undo(&g));
    // The moved files no longer count; a second fix moves nothing more.
    assert!(!matches!(
        health_with(&go_request(&g)),
        Health::Fixable { .. }
    ));
    assert!(fix_now(&go_request(&g)).unwrap().is_empty());
    let restored = undo(&g).unwrap();
    assert_eq!(restored.len(), moves.len());
    for file in &fresh {
        assert!(file.exists(), "{file:?} not restored");
    }
    assert!(!can_undo(&g));
    std::fs::remove_dir_all(&root).ok();
}

/// A5: junctions inside the Zero Hour folder to outside folders holding a culprit INI (below
/// `Data\INI\Object`) and an archive that would sort first: nothing outside is listed by the
/// check or moved by the fix; the plain tree's culprits are found as before.
#[test]
fn nothing_behind_a_junction_is_listed_or_moved() {
    use generals_online_prototype::inicheck::{Health, fix_now, health_with};
    let root = tmp("junction");
    let g = root.join("game");
    fixtures::zh_go(&g);
    let outside_ini = root.join("outside-ini");
    std::fs::create_dir_all(&outside_ini).unwrap();
    let ini = outside_ini.join("Planted.ini");
    std::fs::write(&ini, b"Object Planted\n  BuildCost = 1\nEnd\n").unwrap();
    let outside_big = root.join("outside-big");
    std::fs::create_dir_all(&outside_big).unwrap();
    let archive = outside_big.join("000_Outside.big");
    std::fs::write(
        &archive,
        big::build(&[(r"Data\INI\Armor.ini", b"Armor Plate\n  Armor = 7%\nEnd\n")]),
    )
    .unwrap();
    let Health::Fixable { files: plain } = health_with(&go_request(&g)) else {
        panic!("expected a fixable mismatch");
    };
    let links = [
        (
            g.join("Data").join("INI").join("Object").join("Linked"),
            &outside_ini,
        ),
        (g.join("!Linked"), &outside_big),
    ];
    for (link, target) in &links {
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .is_ok_and(|o| o.status.success());
        if !made {
            eprintln!("skipped: cannot create a directory junction here");
            return;
        }
    }
    let Health::Fixable { files } = health_with(&go_request(&g)) else {
        panic!("expected a fixable mismatch");
    };
    assert_eq!(files, plain, "the junctions add nothing");
    let moves = fix_now(&go_request(&g)).unwrap();
    assert!(
        moves
            .iter()
            .all(|m| links.iter().all(|(link, _)| !m.from.starts_with(link))),
        "{moves:?}"
    );
    assert!(ini.exists() && archive.exists());
    for (link, _) in &links {
        std::fs::remove_dir(link).unwrap();
    }
    std::fs::remove_dir_all(&root).ok();
}

/// The retail check (S14) of a synthetic folder, judged against the synthetic base files as the
/// retail reference (both games share them here); no registry fallback.
fn retail_request<'a>(
    game: Reference,
    dir: &Path,
    fingerprint: &'a ArchiveFingerprint,
) -> RetailRequest<'a> {
    RetailRequest {
        game,
        game_dir: dir.to_path_buf(),
        fallback: Fallback::None,
        reference: RetailReference {
            // GenVersion parity vector of the plain fixture (f1); the base files hold no Weather
            // file, so Generals' load order gives the same value.
            zero_hour_crc: 0x185D_EF05,
            generals_crc: 0x185D_EF05,
            zero_hour: fingerprint,
            generals: fingerprint,
        },
    }
}

/// Writes a plain synthetic retail folder of one game.
type MakeFolder = fn(&Path);

/// Both games' plain synthetic retail folders.
const RETAIL_GAMES: [(Reference, MakeFolder); 2] = [
    (Reference::ZeroHour, fixtures::zh_plain),
    (Reference::Generals, fixtures::generals_plain),
];

/// S14: a clean retail Zero Hour and a clean retail Generals are Retail, with no Generals Online
/// files anywhere (the Generals Online check of the same Zero Hour folder cannot judge it).
#[test]
fn clean_retail_folders_are_retail_without_generals_online() {
    use generals_online_prototype::inicheck::{Health, health_with};
    let root = tmp("retail-clean");
    let fp = fixtures::fingerprint(&fixtures::base_files());
    for (game, plain) in RETAIL_GAMES {
        let dir = root.join(format!("{game:?}")).join("game");
        plain(&dir);
        assert_eq!(
            retail::check_with(&retail_request(game, &dir, &fp)),
            RetailHealth::Retail,
            "{game:?}"
        );
        assert!(!dir.join(fix::BACKUP_DIR).exists());
    }
    let zh = root.join("ZeroHour").join("game");
    assert!(matches!(
        health_with(&go_request(&zh)),
        Health::Unknown(reason) if reason.contains("GeneralsOnline isn't installed")
    ));
    std::fs::remove_dir_all(&root).ok();
}

/// S14: extra archives and loose INI files that change what the game loads are Movable, exactly
/// those files; an extra archive with only retail content changes nothing and is not listed.
#[test]
fn extra_and_loose_overrides_are_movable_exactly() {
    let root = tmp("retail-movable");
    let fp = fixtures::fingerprint(&fixtures::base_files());
    for (game, plain) in RETAIL_GAMES {
        let dir = root.join(format!("{game:?}")).join("game");
        plain(&dir);
        let extra = dir.join("!Early.big");
        std::fs::write(
            &extra,
            big::build(&[("Data\\INI\\Armor.ini", b"Armor Plate\n  Armor = 1%\nEnd\n")]),
        )
        .unwrap();
        let loose = dir.join("Data").join("INI").join("Weapon.ini");
        std::fs::create_dir_all(loose.parent().unwrap()).unwrap();
        std::fs::write(&loose, b"Weapon Gun\n  Damage = 99\nEnd\n").unwrap();
        // Same bytes as retail: harmless, never listed.
        std::fs::write(
            dir.join("zz_Same.big"),
            big::build(&[("Data\\INI\\Upgrade.ini", fixtures::base_files()[7].1)]),
        )
        .unwrap();
        let health = retail::check_with(&retail_request(game, &dir, &fp));
        let RetailHealth::Movable { mut files } = health else {
            panic!("{game:?}: {health:?}");
        };
        files.sort();
        let mut expected = vec![extra.clone(), loose.clone()];
        expected.sort();
        assert_eq!(files, expected, "{game:?}");
        assert!(extra.exists() && loose.exists(), "the check moves nothing");
    }
    std::fs::remove_dir_all(&root).ok();
}

/// S14: a changed standard retail archive (INIZH.big, INI.big) is ArchiveChanged naming it and is
/// never moved, even with a loose file next to it (the fix moves nothing then).
#[test]
fn a_changed_retail_archive_is_reported_not_moved() {
    let root = tmp("retail-changed");
    let fp = fixtures::fingerprint(&fixtures::base_files());
    let mut changed = fixtures::base_files();
    changed[3] = ("Data\\INI\\Weapon.ini", b"Weapon Gun\n  Damage = 11\nEnd\n");
    for (game, name) in [
        (Reference::ZeroHour, "INIZH.big"),
        (Reference::Generals, "INI.big"),
    ] {
        let dir = root.join(format!("{game:?}")).join("game");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), big::build(&changed)).unwrap();
        let loose = dir.join("Data").join("INI").join("Armor.ini");
        std::fs::create_dir_all(loose.parent().unwrap()).unwrap();
        std::fs::write(&loose, b"Armor Plate\n  Armor = 2%\nEnd\n").unwrap();
        let req = retail_request(game, &dir, &fp);
        assert_eq!(
            retail::check_with(&req),
            RetailHealth::ArchiveChanged {
                archive: dir.join(name)
            },
            "{game:?}"
        );
        assert!(retail::fix_with(&req).unwrap().is_empty());
        assert!(dir.join(name).exists() && loose.exists());
        assert!(!dir.join(fix::BACKUP_DIR).exists());
    }
    std::fs::remove_dir_all(&root).ok();
}

/// Regression guard (S14: the launcher keeps the Generals Online check): the health function
/// judges with the community patch and reads the user data, unlike the retail check.
#[test]
fn the_generals_online_health_check_is_unchanged() {
    use generals_online_prototype::inicheck::{Health, health_with};
    let root = tmp("go-health");
    let g = root.join("game");
    fixtures::zh_go(&g);
    assert_eq!(
        health_with(&go_request(&g)),
        Health::Fixable {
            files: vec![g.join("!Early.big"), g.join("990_Decals.big")]
        }
    );
    // The same folder under the retail check: no community patch, so a different verdict.
    let fp = fixtures::fingerprint(&fixtures::base_files());
    assert_ne!(
        retail::check_with(&retail_request(Reference::ZeroHour, &g, &fp)),
        RetailHealth::Retail
    );
    std::fs::remove_dir_all(&root).ok();
}

/// S14: the retail fix checks again right before moving and moves exactly what that fresh check
/// names (not an older list); undo puts every moved file back.
#[test]
fn the_retail_fix_moves_only_freshly_found_files_and_undo_restores_them() {
    use generals_online_prototype::inicheck::{can_undo, health::undo};
    let root = tmp("retail-fix");
    let fp = fixtures::fingerprint(&fixtures::base_files());
    for (game, plain) in RETAIL_GAMES {
        let dir = root.join(format!("{game:?}")).join("game");
        plain(&dir);
        let req = retail_request(game, &dir, &fp);
        let stale = dir.join("!Early.big");
        std::fs::write(
            &stale,
            big::build(&[("Data\\INI\\Armor.ini", b"Armor Plate\n  Armor = 1%\nEnd\n")]),
        )
        .unwrap();
        assert_eq!(
            retail::check_with(&req),
            RetailHealth::Movable {
                files: vec![stale.clone()]
            },
            "{game:?}"
        );
        // After that check: the culprit is gone, a loose file appeared.
        std::fs::remove_file(&stale).unwrap();
        let added = dir
            .join("Data")
            .join("INI")
            .join("Object")
            .join("Planted.ini");
        std::fs::create_dir_all(added.parent().unwrap()).unwrap();
        std::fs::write(&added, b"Object Planted\n  BuildCost = 1\nEnd\n").unwrap();
        let moves = retail::fix_with(&req).unwrap();
        assert_eq!(
            moves.iter().map(|m| m.from.clone()).collect::<Vec<_>>(),
            vec![added.clone()],
            "{game:?}"
        );
        assert!(!added.exists() && moves[0].to.exists());
        assert!(moves[0].to.starts_with(dir.join(fix::BACKUP_DIR)));
        assert_eq!(retail::check_with(&req), RetailHealth::Retail);
        assert!(retail::fix_with(&req).unwrap().is_empty());
        assert!(can_undo(&dir));
        assert_eq!(undo(&dir).unwrap().len(), 1);
        assert!(added.exists());
        assert!(!can_undo(&dir));
    }
    std::fs::remove_dir_all(&root).ok();
}

/// S2/S3: Generals is judged by its checksum, so an extra archive that sorts after `INI.big` loses
/// every file it shares with it and changes nothing: Retail (per file it used to be Movable).
#[test]
fn generals_extra_archive_sorting_after_ini_big_is_retail() {
    let root = tmp("generals-after");
    let fp = fixtures::fingerprint(&fixtures::base_files());
    let dir = root.join("game");
    fixtures::generals_plain(&dir);
    std::fs::write(
        dir.join("zz_Late.big"),
        big::build(&[("Data\\INI\\Weapon.ini", b"Weapon Gun\n  Damage = 99\nEnd\n")]),
    )
    .unwrap();
    assert_eq!(
        retail::check_with(&retail_request(Reference::Generals, &dir, &fp)),
        RetailHealth::Retail
    );
    std::fs::remove_dir_all(&root).ok();
}

/// S2: Generals has no Weather step, so Weather files (in an extra archive or loose) do not
/// change its checksum: Retail.
#[test]
fn generals_weather_only_extras_are_retail() {
    let root = tmp("generals-weather");
    let fp = fixtures::fingerprint(&fixtures::base_files());
    let dir = root.join("game");
    fixtures::generals_plain(&dir);
    std::fs::write(
        dir.join("!Weather.big"),
        big::build(&[(
            "Data\\INI\\Default\\Weather.ini",
            b"Weather\n  SnowEnabled = Yes\nEnd\n",
        )]),
    )
    .unwrap();
    let loose = dir.join("Data").join("INI").join("Weather.ini");
    std::fs::create_dir_all(loose.parent().unwrap()).unwrap();
    std::fs::write(&loose, b"Weather\n  SnowEnabled = No\nEnd\n").unwrap();
    assert_eq!(
        retail::check_with(&retail_request(Reference::Generals, &dir, &fp)),
        RetailHealth::Retail
    );
    std::fs::remove_dir_all(&root).ok();
}

/// S2: retail Generals has no `Data\INI\INIZH.big` skip: such an archive sorts before `INI.big`,
/// wins and is Movable like any other extra archive.
#[test]
fn generals_does_not_skip_a_data_ini_inizh_copy() {
    let root = tmp("generals-inizh");
    let fp = fixtures::fingerprint(&fixtures::base_files());
    let dir = root.join("game");
    fixtures::generals_plain(&dir);
    let copy = dir.join("Data").join("INI").join("INIZH.big");
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    std::fs::write(
        &copy,
        big::build(&[("Data\\INI\\Weapon.ini", b"Weapon Gun\n  Damage = 5\nEnd\n")]),
    )
    .unwrap();
    assert_eq!(
        retail::check_with(&retail_request(Reference::Generals, &dir, &fp)),
        RetailHealth::Movable { files: vec![copy] }
    );
    std::fs::remove_dir_all(&root).ok();
}

/// S1/S2: the Generals checksum uses Generals' load order (Zero Hour's minus Weather). The base
/// fixture has no Weather files, so it gives the Zero Hour vector `185DEF05`; a Weather file in
/// `INI.big` changes the Zero Hour checksum but not the Generals one.
#[test]
fn generals_checksum_skips_the_weather_steps() {
    use generals_online_prototype::inicheck::scan::{scan_retail, scan_retail_for};
    let root = tmp("generals-crc");
    let dir = root.join("game");
    fixtures::generals_plain(&dir);
    let generals = |dir: &Path| {
        let s = scan_retail_for(Reference::Generals, dir, Fallback::None);
        assert!(s.skipped.is_empty());
        assert!(s.generals_root.is_none());
        format!("{:08X}", s.setup.compute(&Exclusions::default()).crc)
    };
    let zero_hour = |dir: &Path| crc(&scan_retail(dir, Fallback::None));
    assert_eq!(generals(&dir), "185DEF05");
    let mut files = fixtures::base_files();
    files.push((
        "Data\\INI\\Weather.ini",
        b"Weather\n  SnowEnabled = Yes\nEnd\n",
    ));
    std::fs::write(dir.join("INI.big"), big::build(&files)).unwrap();
    assert_eq!(generals(&dir), "185DEF05");
    assert_ne!(zero_hour(&dir), "185DEF05");
    std::fs::remove_dir_all(&root).ok();
}

/// S3: a Generals mismatch that no extra or loose file explains, with an unchanged `INI.big`, is
/// Unknown (here: the reference checksum is not the folder's).
#[test]
fn generals_mismatch_without_a_movable_cause_is_unknown() {
    let root = tmp("generals-unknown");
    let fp = fixtures::fingerprint(&fixtures::base_files());
    let dir = root.join("game");
    fixtures::generals_plain(&dir);
    let mut req = retail_request(Reference::Generals, &dir, &fp);
    req.reference.generals_crc = 0x1234_5678;
    let health = retail::check_with(&req);
    assert!(
        matches!(&health, RetailHealth::Unknown { reason } if reason.contains("12345678")),
        "{health:?}"
    );
    std::fs::remove_dir_all(&root).ok();
}
