//! These tests compare the retail baseline against prepared retail snapshots. Set `GENONLINE_RETAIL_DIR`
//! to a folder holding them; the tests are ignored by default and fail when it is unset.

use std::path::PathBuf;

use genonline_launcher::inicheck::engine::{Exclusions, RETAIL_CHECKPOINT_CRC, RETAIL_CRC};
use genonline_launcher::inicheck::scan::{Fallback, ScanOptions, scan};

fn snapshot(dir: &str) -> PathBuf {
    let base = std::env::var("GENONLINE_RETAIL_DIR").expect("set GENONLINE_RETAIL_DIR");
    let p = PathBuf::from(base).join(dir);
    assert!(p.is_dir(), "{} is not a folder", p.display());
    p
}

#[test]
#[ignore = "needs the retail snapshots named by GENONLINE_RETAIL_DIR"]
fn zero_hour_retail_crc_and_engine_checkpoint() {
    let root = snapshot("generalsmd");
    let empty = std::env::temp_dir().join(format!("gic-empty-ud-{}", std::process::id()));
    std::fs::create_dir_all(&empty).ok();
    let s = scan(ScanOptions {
        game_dir: root,
        user_data: Some(empty),
        fallback: Fallback::None,
        pack_folder: None,
        mod_path: None,
        disable_patch_arg: false,
        client_json: None,
    });
    let c = s.setup.compute(&Exclusions::default());
    assert!(c.empty_steps.is_empty(), "{:?}", c.empty_steps);
    assert_eq!(c.crc, RETAIL_CRC, "{:08X}", c.crc);
    // GameEngine.cpp: `if (xferCRC.getCRC() == 0xA1E7F8E6)` after GameData+Water+Weather.
    assert_eq!(
        c.checkpoint_crc, RETAIL_CHECKPOINT_CRC,
        "{:08X}",
        c.checkpoint_crc
    );
}

/// The CRC of the files read up to and including load step `last` (the order of `c.files`).
fn crc_through_step(
    setup: &genonline_launcher::inicheck::engine::Setup,
    c: &genonline_launcher::inicheck::engine::Computation,
    last: &str,
) -> u32 {
    use genonline_launcher::inicheck::crc::{BlockCrc, add_ini_file};
    let end = c.files.iter().rposition(|f| f.step == last).unwrap() + 1;
    let mut crc = BlockCrc::new();
    for f in &c.files[..end] {
        add_ini_file(&mut crc, &setup.sources[f.winner].files[&f.key].bytes);
    }
    crc.value()
}

/// Generals' twin checks the retail CRC and both engine checkpoints in Generals' GameEngine.cpp load order.
#[test]
#[ignore = "needs the retail snapshots named by GENONLINE_RETAIL_DIR"]
fn generals_retail_crc_and_engine_checkpoints() {
    use genonline_launcher::inicheck::engine::{
        GENERALS_RETAIL_CHECKPOINT_CRC, GENERALS_RETAIL_CRC,
    };
    use genonline_launcher::inicheck::known_good::Reference;
    use genonline_launcher::inicheck::scan::scan_retail_for;
    let root = snapshot("generals");
    let s = scan_retail_for(Reference::Generals, &root, Fallback::None);
    let c = s.setup.compute(&Exclusions::default());
    assert!(c.empty_steps.is_empty(), "{:?}", c.empty_steps);
    assert_eq!(c.crc, GENERALS_RETAIL_CRC, "{:08X}", c.crc);
    assert_eq!(GENERALS_RETAIL_CRC, 0x98FA_8CC7);
    assert_eq!(
        c.checkpoint_crc, GENERALS_RETAIL_CHECKPOINT_CRC,
        "{:08X}",
        c.checkpoint_crc
    );
    assert_eq!(GENERALS_RETAIL_CHECKPOINT_CRC, 0x2E87_6341);
    let object = crc_through_step(&s.setup, &c, "Data\\INI\\Object");
    assert_eq!(object, 0xD9A7_4E13, "{object:08X}");
}

/// S5, read-only: a real Generals install named by `GENERALS_STEAM_DIR` is retail with the retail checksum, and nothing is written into it.
#[test]
#[ignore = "reads a real Generals install named by GENERALS_STEAM_DIR"]
fn real_generals_install_is_retail() {
    use genonline_launcher::inicheck::engine::GENERALS_RETAIL_CRC;
    use genonline_launcher::inicheck::known_good::Reference;
    use genonline_launcher::inicheck::retail::{self, RetailHealth};
    use genonline_launcher::inicheck::scan::scan_retail_for;
    let dir = PathBuf::from(
        std::env::var("GENERALS_STEAM_DIR").expect("set GENERALS_STEAM_DIR to a Generals folder"),
    );
    let s = scan_retail_for(Reference::Generals, &dir, Fallback::None);
    let c = s.setup.compute(&Exclusions::default());
    println!("Generals INI CRC of {}: {:08X}", dir.display(), c.crc);
    assert_eq!(c.crc, GENERALS_RETAIL_CRC, "{:08X}", c.crc);
    assert_eq!(
        retail::check(&dir, Reference::Generals),
        RetailHealth::Retail
    );
}

/// The real retail snapshots pass the retail check against `data/known_good.json`, with no Generals Online files and no Generals fallback.
#[test]
#[ignore = "needs the retail snapshots named by GENONLINE_RETAIL_DIR"]
fn retail_snapshots_pass_the_retail_check() {
    use genonline_launcher::inicheck::known_good::Reference;
    use genonline_launcher::inicheck::retail::{
        self, RetailHealth, RetailReference, RetailRequest,
    };
    for (dir, game) in [
        ("generalsmd", Reference::ZeroHour),
        ("generals", Reference::Generals),
    ] {
        let root = snapshot(dir);
        let req = RetailRequest {
            game,
            game_dir: root,
            fallback: Fallback::None,
            reference: RetailReference::known_good(),
            client_json: None,
        };
        assert_eq!(retail::check_with(&req), RetailHealth::Retail, "{dir}");
    }
}

/// The INI CRC of each data set a replay can name, read from real installs, in both flavours (the values of `content::replays::DATA_SETS`).
#[test]
#[ignore = "reads real installs named by GENONLINE_ZH_DIR, GENERALS_STEAM_DIR and GENONLINE_PATCH_DIRS"]
fn ini_crcs_of_the_replay_data_sets() {
    use genonline_launcher::inicheck::crc::CrcFlavor;
    use genonline_launcher::inicheck::engine::GENERALS_RETAIL_CRC;
    use genonline_launcher::inicheck::known_good::Reference;
    use genonline_launcher::inicheck::scan::scan_retail_for;
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
    let zero_hour = PathBuf::from(var("GENONLINE_ZH_DIR"));
    let empty = std::env::temp_dir().join(format!("gic-crc-ud-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    let mut sets = vec![(
        "Zero Hour retail".to_owned(),
        empty.clone(),
        (RETAIL_CRC, 0xDDF3_1B10),
    )];
    for entry in var("GENONLINE_PATCH_DIRS").split(';') {
        let (version, folder) = entry.split_once('=').unwrap();
        let expected = match version {
            "1.0.0" => (0xCF56_8FE6, 0xE212_5B44),
            "1.0.1" => (0x81FB_5632, 0x9769_B2B3),
            "1.1.0-rc.2" => (0x6B79_80C8, 0x76C1_BA36),
            other => panic!("no recorded value for {other}"),
        };
        sets.push((
            format!("Zero Hour + patch {version}"),
            PathBuf::from(folder),
            expected,
        ));
    }
    for (name, user_data, expected) in sets {
        let s = scan(ScanOptions {
            game_dir: zero_hour.clone(),
            user_data: Some(user_data),
            fallback: Fallback::None,
            pack_folder: None,
            mod_path: None,
            disable_patch_arg: false,
            client_json: None,
        });
        let retail = s.setup.compute(&Exclusions::default()).crc;
        let genonline = s
            .setup
            .compute_with(&Exclusions::default(), CrcFlavor::GenOnline)
            .crc;
        println!("{name}: retail {retail:08X}, GenOnline {genonline:08X}");
        // A replay of the new client (2026.11.0, baseline pack, no community patch) recorded the
        // GenOnline value of retail.
        assert_eq!((retail, genonline), expected, "{name}");
    }
    let generals = scan_retail_for(
        Reference::Generals,
        &PathBuf::from(var("GENERALS_STEAM_DIR")),
        Fallback::None,
    );
    let retail = generals.setup.compute(&Exclusions::default()).crc;
    let genonline = generals
        .setup
        .compute_with(&Exclusions::default(), CrcFlavor::GenOnline)
        .crc;
    println!("Generals retail: retail {retail:08X}, GenOnline {genonline:08X}");
    assert_eq!(retail, GENERALS_RETAIL_CRC);
    std::fs::remove_dir_all(&empty).ok();
}
