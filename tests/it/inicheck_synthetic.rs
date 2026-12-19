use std::path::{Path, PathBuf};

use genonline_launcher::inicheck::analysis::{CulpritKind, Verdict, analyze, analyze_against};
use genonline_launcher::inicheck::crc::{BlockCrc, add_ini_file};
use genonline_launcher::inicheck::engine::Exclusions;
use genonline_launcher::inicheck::fixtures;
use genonline_launcher::inicheck::known_good::{ArchiveFingerprint, Reference};
use genonline_launcher::inicheck::scan::{Fallback, Scan, ScanOptions, scan};
use genonline_launcher::inicheck::{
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
        pack_folder: None,
        mod_path,
        disable_patch_arg: disable_patch,
        client_json: None,
    })
}

fn crc(s: &Scan) -> String {
    format!("{:08X}", s.setup.compute(&Exclusions::default()).crc)
}

/// The retail checksum of these files read in this order.
fn crc_of(files: &[&[u8]]) -> String {
    let mut crc = BlockCrc::new();
    for file in files {
        add_ini_file(&mut crc, file);
    }
    format!("{:08X}", crc.value())
}

/// `fixtures::base_files` in the checksum order, with `Weapon.ini`, `Armor.ini`,
/// `Object\AmericaInfantry.ini` and `Upgrade.ini` replaced.
fn base_order<'a>(
    weapon: &'a [u8],
    armor: &'a [u8],
    infantry: &'a [u8],
    upgrade: &'a [u8],
) -> Vec<&'a [u8]> {
    let base = fixtures::base_files();
    vec![
        base[0].1, base[1].1, base[2].1, weapon, armor, infantry, base[6].1, upgrade,
    ]
}

/// The expected values come from an independent checksum tool run on the same fixtures made by `cargo run --example make_fixtures`.
#[test]
fn reference_parity_vectors() {
    let root = tmp("vectors");
    let f1 = root.join("f1").join("game");
    fixtures::zh_plain(&f1);
    assert_eq!(crc(&do_scan(&f1, None, false)), "185DEF05");

    let f2 = root.join("f2").join("game");
    fixtures::zh_layers(&f2);
    // The client ranks a.big and z.big above the retail INIZH.big, and a.big wins by name.
    let layers = |upgrade| {
        base_order(
            b"Weapon Gun\n  Damage = 99\nEnd\n",
            b"Armor Plate\n  Armor = 10%\nEnd\n",
            b"Object Ranger\n  BuildCost = 1\nEnd\n",
            upgrade,
        )
    };
    let upgrade = fixtures::base_files()[7].1;
    assert_eq!(crc(&do_scan(&f2, None, false)), crc_of(&layers(upgrade)));
    let m = Some(root.join("f2").join("mod.big"));
    assert_eq!(
        crc(&do_scan(&f2, m, false)),
        crc_of(&layers(b"Upgrade Up\n  BuildTime = 1\nEnd\n"))
    );

    let f3 = root.join("f3").join("game");
    fixtures::zh_go(&f3);
    // The reference tool always skips Data\INI\INIZH.big.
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
    // z.big sorts after INIZH.big, but the client ranks every archive that is not retail above it.
    assert!(titles.iter().any(|t| t.contains("z.big")), "{titles:?}");
    assert!(
        r.differential
            .iter()
            .any(|d| d.item == "z.big" && d.changes_crc)
    );
    // Neither culprit fixes the checksum alone.
    assert!(r.culprits.iter().all(|c| !c.fixes_alone));
    assert_eq!(r.all_removed_crc.as_deref(), Some("185DEF05"));
    // The loose file overrides INIZH.big in the load-order explanation.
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
    // GeneralsOnline ignores Data\INI\INIZH.big entirely.
    std::fs::write(g.join("Data\\INI\\INIZH.big"), &other).unwrap();
    let go = do_scan(&g, None, false);
    assert_eq!(crc(&go), clean);
    assert_eq!(go.skipped.len(), 1);
    std::fs::remove_file(g.join("Data\\INI\\INIZH.big")).unwrap();
    // A copy in another subfolder sorts before INIZH.big and wins.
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
    // A healthy GeneralsOnline install matches the expected value of INIZH plus the patch.
    let r = analyze(&do_scan(&g, None, false));
    assert_eq!(r.verdict, Verdict::Match, "{}", r.summary);
    let expected = r.crc.clone();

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

    // An archive that sorts before the patch overrides it.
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
    // An archive that sorts after the patch beats it too: the client ranks the archives of the
    // game folder that are not retail above the data packs.
    std::fs::remove_file(g.join("!Early.big")).unwrap();
    std::fs::write(
        g.join("zzz.big"),
        big::build(&[("Data\\INI\\Armor.ini", b"Armor Plate\n  Armor = 1%\nEnd\n")]),
    )
    .unwrap();
    let r = analyze(&do_scan(&g, None, false));
    assert_eq!(r.verdict, Verdict::Mismatch);
    assert!(
        r.culprits
            .iter()
            .any(|c| c.title.contains("zzz.big") && c.fixes_alone)
    );
    std::fs::remove_file(g.join("zzz.big")).unwrap();

    std::fs::remove_dir_all(root.join("userdata").join("GeneralsOnlineGameData")).unwrap();
    let r = analyze(&do_scan(&g, None, false));
    assert_eq!(r.verdict, Verdict::Unknown);
    assert_eq!(r.culprits[0].kind, CulpritKind::PatchMissing);
    std::fs::remove_dir_all(&root).ok();
}

/// A Generals folder the client takes holds its five retail archives and no Zero Hour ones.
fn generals_data(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    for name in [
        "INI.big",
        "Textures.big",
        "W3D.big",
        "Terrain.big",
        "Maps.big",
    ] {
        std::fs::write(dir.join(name), big::build(&[("Art\\readme.txt", b"x")])).unwrap();
    }
}

#[test]
fn generals_folder_archive_beats_retail_zero_hour() {
    let root = tmp("fallback");
    let g = root.join("game");
    let gdir = root.join("generals");
    std::fs::create_dir_all(&g).unwrap();
    generals_data(&gdir);
    std::fs::write(g.join("INIZH.big"), big::build(&fixtures::base_files())).unwrap();
    // The client ranks a Generals archive that is not retail above the retail INIZH.big.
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
        pack_folder: None,
        mod_path: None,
        disable_patch_arg: false,
        client_json: None,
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
    assert_eq!(
        s.setup.sources[w.winner].label,
        "Generals folder: !Hotkeys.big"
    );

    // A folder without the whole Generals data is never read.
    std::fs::remove_file(gdir.join("Maps.big")).unwrap();
    let s = scan(opts(Fallback::Dir(gdir.clone())));
    assert!(s.generals_root.is_none());
    assert_eq!(s.setup.compute(&Exclusions::default()).crc, clean);

    // ZH_Generals is taken before the registry's folder, and its map archives are left to the map.
    std::fs::write(
        gdir.join("Maps.big"),
        big::build(&[("Art\\readme.txt", b"x")]),
    )
    .unwrap();
    let own = g.join("ZH_Generals");
    generals_data(&own);
    let map = big::build(&[("Data\\INI\\Weapon.ini", b"map weapon\n")]);
    std::fs::create_dir_all(own.join("Maps").join("Mine")).unwrap();
    std::fs::write(own.join("Maps").join("Mine").join("map.big"), &map).unwrap();
    std::fs::create_dir_all(g.join("Maps").join("Mine")).unwrap();
    std::fs::write(g.join("Maps").join("Mine").join("map.big"), &map).unwrap();
    let s = scan(opts(Fallback::Dir(gdir.clone())));
    assert!(s.generals_root.is_none());
    assert_eq!(s.setup.compute(&Exclusions::default()).crc, clean);
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn fix_then_undo_on_copy_restores_crc() {
    let root = tmp("fixundo");
    let g = root.join("game");
    fixtures::zh_layers(&g);
    let before = crc(&do_scan(&g, None, false));
    let r = analyze_against(&do_scan(&g, None, false), 0x185D_EF05);
    let files = genonline_launcher::inicheck::check::movable_files(&r);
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
    use genonline_launcher::inicheck::check::{CheckError, CheckRequest, run_check};
    let root = tmp("nogo");
    let g = root.join("game");
    fixtures::zh_plain(&g);
    let req = CheckRequest {
        game_dir: Some(g.clone()),
        user_data: Some(root.join("userdata")),
        // Tests never read the machine's registry or Generals folder.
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
    std::fs::write(g.join("genonline_zerohour.exe"), b"MZ").unwrap();
    assert!(run_check(&req).is_ok());
    std::fs::write(g.join("genonline_zerohour_test.exe"), b"MZ").unwrap();
    let info = genonline_launcher::inicheck::install::generals_online_info(&g, &root, None);
    assert_eq!(
        info.client_exes,
        ["genonline_zerohour.exe", "genonline_zerohour_test.exe"],
        "the renamed client is listed first"
    );
    // A folder without INIZH.big is not a Zero Hour folder.
    let empty = root.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let req = CheckRequest {
        game_dir: Some(empty),
        ..Default::default()
    };
    assert!(matches!(run_check(&req), Err(CheckError::NoInstall(_))));
    std::fs::remove_dir_all(&root).ok();
}

/// Builds a check request for a fixture folder, with its own user data and never the machine's registry.
fn go_request(game: &Path) -> genonline_launcher::inicheck::CheckRequest {
    genonline_launcher::inicheck::CheckRequest {
        game_dir: Some(game.to_path_buf()),
        user_data: Some(game.parent().unwrap().join("userdata")),
        fallback: Fallback::None,
        ..Default::default()
    }
}

/// The health function that setup and the launcher share reports a GeneralsOnline folder with extra archives as a fixable mismatch, and does not judge a folder without GeneralsOnline.
#[test]
fn health_names_the_files_to_move_aside() {
    use genonline_launcher::inicheck::{Health, health_with};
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

/// S14 (L32): the fix checks again right before moving and moves exactly what that fresh check names.
#[test]
fn the_fix_moves_only_the_freshly_found_files_and_undo_restores_them() {
    use genonline_launcher::inicheck::{Health, can_undo, fix_now, health::undo, health_with};
    let root = tmp("fresh");
    let g = root.join("game");
    fixtures::zh_go(&g);
    let Health::Fixable { files: stale } = health_with(&go_request(&g)) else {
        panic!("expected a fixable mismatch");
    };
    // After the earlier check, one culprit is gone and a new one appeared.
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
    // The moved files no longer count, so a second fix moves nothing.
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

/// A5: junctions in the Zero Hour folder lead to outside folders, so nothing behind them is listed by the check or moved by the fix.
#[test]
fn nothing_behind_a_junction_is_listed_or_moved() {
    use genonline_launcher::inicheck::{Health, fix_now, health_with};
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

/// Builds the retail check request for a synthetic folder, judged against the synthetic base files as the reference, with no registry fallback.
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
            // The base files hold no Weather file, so Generals' load order gives the same value.
            zero_hour_crc: 0x185D_EF05,
            generals_crc: 0x185D_EF05,
            zero_hour: fingerprint,
            generals: fingerprint,
        },
        client_json: None,
    }
}

/// Writes a plain synthetic retail folder of one game.
type MakeFolder = fn(&Path);

const RETAIL_GAMES: [(Reference, MakeFolder); 2] = [
    (Reference::ZeroHour, fixtures::zh_plain),
    (Reference::Generals, fixtures::generals_plain),
];

/// A clean retail Zero Hour and a clean retail Generals are Retail, and the Generals Online check cannot judge the same folder.
#[test]
fn clean_retail_folders_are_retail_without_generals_online() {
    use genonline_launcher::inicheck::{Health, health_with};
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

/// Extra archives and loose INI files that change what the game loads are Movable, and an archive with only retail content is not listed.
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
        // Same bytes as retail, so the file is harmless and never listed.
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

/// A changed standard retail archive is reported as ArchiveChanged and never moved, even with a loose file next to it.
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

/// Regression guard: the launcher keeps the Generals Online health check, which judges with the community patch and reads the user data, unlike the retail check.
#[test]
fn the_generals_online_health_check_is_unchanged() {
    use genonline_launcher::inicheck::{Health, health_with};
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

/// The retail fix checks again right before moving and moves exactly what that fresh check names.
#[test]
fn the_retail_fix_moves_only_freshly_found_files_and_undo_restores_them() {
    use genonline_launcher::inicheck::{can_undo, health::undo};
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
        // After that check, the culprit is gone and a loose file appeared.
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

/// The client ranks an archive that is not retail above `INI.big`, so one that sorts after it still
/// changes the checksum and is moved aside.
#[test]
fn generals_extra_archive_sorting_after_ini_big_is_movable() {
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
        RetailHealth::Movable {
            files: vec![dir.join("zz_Late.big")]
        }
    );
    std::fs::remove_dir_all(&root).ok();
}

/// Generals has no Weather step, so Weather files in an extra archive or loose do not change its checksum.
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

/// Retail Generals has no `Data\INI\INIZH.big` skip, so such an archive sorts before `INI.big`, wins, and is Movable.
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

/// The Generals checksum uses Generals' load order, which is Zero Hour's without Weather, so a Weather file in `INI.big` changes only the Zero Hour checksum.
#[test]
fn generals_checksum_skips_the_weather_steps() {
    use genonline_launcher::inicheck::scan::{scan_retail, scan_retail_for};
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

/// A Generals mismatch that no extra or loose file explains, with an unchanged `INI.big`, is Unknown.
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

/// Moves the Documents copy of the community patch into the data pack the launcher installs, and returns the game folder that holds `versions`.
fn move_patch_into_pack(root: &Path, game: &Path, version: &str) -> PathBuf {
    use genonline_launcher::game::datapacks::{COMMUNITY_PATCH, PackName, pack_archive};
    let legacy = root
        .join("userdata")
        .join("GeneralsOnlineGameData")
        .join(genonline_launcher::inicheck::install::PATCH_FILE);
    let pack_folder = root.join("genonline");
    let archive = pack_archive(
        &pack_folder,
        &PackName {
            name: COMMUNITY_PATCH.to_owned(),
            version: version.to_owned(),
        },
    );
    std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
    std::fs::rename(&legacy, &archive).unwrap();
    assert!(game.is_dir());
    pack_folder
}

/// The patch installed as a data pack gives the same expected value as the Documents copy, and the Documents copy still works alone.
#[test]
fn the_installed_pack_is_the_community_patch_and_documents_is_the_fallback() {
    use genonline_launcher::inicheck::{CheckRequest, run_check};
    let root = tmp("packpatch");
    let g = root.join("game");
    fixtures::zh_go(&g);
    let crcs = |req: &CheckRequest| {
        let r = run_check(req).unwrap().report;
        (
            r.verdict,
            r.expected.iter().map(|e| e.crc.clone()).collect::<Vec<_>>(),
        )
    };
    let legacy = crcs(&go_request(&g));
    assert_ne!(legacy.0, Verdict::Unknown);

    let pack_folder = move_patch_into_pack(&root, &g, "1.2.3");
    let packed = crcs(&CheckRequest {
        pack_folder: Some(pack_folder.clone()),
        ..go_request(&g)
    });
    assert_eq!(packed, legacy, "the pack holds the same bytes");

    // Without the pack folder and without the Documents copy nothing is left to compute from.
    let missing = run_check(&go_request(&g)).unwrap().report;
    assert!(
        missing
            .culprits
            .iter()
            .any(|c| c.kind == CulpritKind::PatchMissing)
    );
    std::fs::remove_dir_all(&root).ok();
}

/// A missing patch is a typed health result, not an English summary.
#[test]
fn a_missing_patch_is_its_own_health_result() {
    use genonline_launcher::inicheck::{Health, health_with};
    let root = tmp("nopatch");
    let g = root.join("game");
    fixtures::zh_go(&g);
    let _ = move_patch_into_pack(&root, &g, "1.0.0");
    assert_eq!(health_with(&go_request(&g)), Health::PatchMissing);
    std::fs::remove_dir_all(&root).ok();
}

/// A `settings.client.json` with these data settings, next to `root`'s game folder.
fn client_json(root: &Path, exclude: &[&str], generals: Option<&Path>) -> PathBuf {
    let mut data = serde_json::json!({ "exclude": exclude });
    if let Some(folder) = generals {
        data["game_folders"] = serde_json::json!({ "generals": folder.to_string_lossy() });
    }
    let path = root.join("settings.client.json");
    std::fs::write(&path, serde_json::json!({ "data": data }).to_string()).unwrap();
    path
}

fn client_scan(game_dir: &Path, fallback: Fallback, client_json: Option<PathBuf>) -> Scan {
    let ud = game_dir.parent().unwrap().join("userdata");
    std::fs::create_dir_all(&ud).unwrap();
    scan(ScanOptions {
        game_dir: game_dir.into(),
        user_data: Some(ud),
        fallback,
        pack_folder: None,
        mod_path: None,
        disable_patch_arg: false,
        client_json,
    })
}

#[test]
fn data_exclude_hides_extra_archives_and_loose_files_but_never_retail() {
    let root = tmp("exclude");
    let g = root.join("game");
    fixtures::zh_layers(&g);
    let layered = crc(&client_scan(&g, Fallback::None, None));
    assert_ne!(layered, "185DEF05");

    // A bare entry is in the game folder, and a trailing slash takes the folder.
    let json = client_json(&root, &["a.big", "game:Z.BIG", "Data/INI/Object/"], None);
    assert_eq!(
        crc(&client_scan(&g, Fallback::None, Some(json))),
        "185DEF05"
    );

    // `*` takes every archive and loose file that is not retail, and INIZH.big stays.
    let json = client_json(&root, &["*"], None);
    let s = client_scan(&g, Fallback::None, Some(json));
    assert_eq!(crc(&s), "185DEF05");
    let r = analyze_against(&s, 0x185D_EF05);
    // Nothing excluded is named as a file to move aside.
    assert!(
        r.culprits.iter().all(|c| c.movable.is_empty()),
        "{:?}",
        r.culprits
    );

    // Excluding the retail archive changes nothing, as do entries the client rejects.
    for entry in ["INIZH.big", "user:*", "game:..\\*", "relative\\..\\a.big"] {
        let json = client_json(&root, &[entry], None);
        assert_eq!(
            crc(&client_scan(&g, Fallback::None, Some(json))),
            layered,
            "{entry}"
        );
    }
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn data_exclude_leaves_game_data_to_the_reads_before_load_mods() {
    let root = tmp("exclude-gamedata");
    let g = root.join("game");
    fixtures::zh_plain(&g);
    std::fs::write(
        g.join("Extra.big"),
        big::build(&[("Data\\INI\\GameData.ini", b"GameData\n  Extra = 3\nEnd\n")]),
    )
    .unwrap();
    let loose = g.join("Data").join("INI").join("Default");
    std::fs::create_dir_all(&loose).unwrap();
    std::fs::write(loose.join("GameData.ini"), b"GameData\n  Value = 2\nEnd\n").unwrap();
    let with_extras = crc(&client_scan(&g, Fallback::None, None));
    assert_ne!(with_extras, "185DEF05");
    let json = client_json(&root, &["*"], None);
    assert_eq!(
        crc(&client_scan(&g, Fallback::None, Some(json))),
        with_extras
    );
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn the_generals_folder_in_settings_comes_before_the_registry() {
    let root = tmp("settings-generals");
    let g = root.join("game");
    std::fs::create_dir_all(&g).unwrap();
    std::fs::write(g.join("INIZH.big"), big::build(&fixtures::base_files())).unwrap();
    let chosen = root.join("chosen");
    let registry = root.join("registry");
    generals_data(&chosen);
    generals_data(&registry);
    let hotkeys = chosen.join("!Hotkeys.big");
    std::fs::write(&hotkeys, big::build(&[("Data\\INI\\Weapon.ini", b"x\n")])).unwrap();
    let clean = crc(&client_scan(&g, Fallback::None, None));

    let json = client_json(&root, &[], Some(&chosen));
    let s = client_scan(&g, Fallback::Dir(registry.clone()), Some(json));
    assert_eq!(s.generals_root.as_deref(), Some(chosen.as_path()));
    assert_ne!(crc(&s), clean);

    // An absolute entry unmounts an archive of the Generals folder.
    let entry = hotkeys.to_string_lossy().into_owned();
    let json = client_json(&root, &[&entry], Some(&chosen));
    assert_eq!(crc(&client_scan(&g, Fallback::None, Some(json))), clean);

    // A folder without the whole Generals data is skipped for the registry's.
    std::fs::remove_file(chosen.join("Terrain.big")).unwrap();
    let json = client_json(&root, &[], Some(&chosen));
    let s = client_scan(&g, Fallback::Dir(registry.clone()), Some(json));
    assert_eq!(s.generals_root.as_deref(), Some(registry.as_path()));

    // The game's own ZH_Generals comes first.
    generals_data(&chosen);
    generals_data(&g.join("ZH_Generals"));
    let json = client_json(&root, &[], Some(&chosen));
    assert!(
        client_scan(&g, Fallback::None, Some(json))
            .generals_root
            .is_none()
    );
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn the_retail_check_applies_data_exclude_in_both_games() {
    let root = tmp("retail-exclude");
    let fp = fixtures::fingerprint(&fixtures::base_files());
    for (game, plain) in RETAIL_GAMES {
        let dir = root.join(format!("{game:?}")).join("game");
        plain(&dir);
        std::fs::write(
            dir.join("!Early.big"),
            big::build(&[("Data\\INI\\Armor.ini", b"Armor Plate\n  Armor = 1%\nEnd\n")]),
        )
        .unwrap();
        let request = retail_request(game, &dir, &fp);
        assert!(
            matches!(retail::check_with(&request), RetailHealth::Movable { .. }),
            "{game:?}"
        );
        let json = client_json(&dir, &["!Early.big"], None);
        let request = RetailRequest {
            client_json: Some(json),
            ..request
        };
        assert_eq!(
            retail::check_with(&request),
            RetailHealth::Retail,
            "{game:?}"
        );
    }
    std::fs::remove_dir_all(&root).ok();
}
