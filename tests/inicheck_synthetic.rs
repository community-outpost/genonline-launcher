//! INI check (`src/inicheck`) on synthetic installs: GenVersion parity vectors and
//! differential analysis. Moved from gen-ini-check `tests/synthetic.rs`.

use std::path::{Path, PathBuf};

use generals_online_prototype::inicheck::analysis::{
    CulpritKind, Verdict, analyze, analyze_against,
};
use generals_online_prototype::inicheck::engine::Exclusions;
use generals_online_prototype::inicheck::fixtures;
use generals_online_prototype::inicheck::scan::{Fallback, Scan, ScanOptions, scan};
use generals_online_prototype::inicheck::{big, fix};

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
