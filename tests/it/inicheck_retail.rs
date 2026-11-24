//! INI check (`src/inicheck`): retail baseline reproduction against GenVersion's prepared
//! snapshot.
//! Skipped (passes trivially) when the snapshot is not present.

use std::path::PathBuf;

use generals_online_prototype::inicheck::engine::{Exclusions, RETAIL_CHECKPOINT_CRC, RETAIL_CRC};
use generals_online_prototype::inicheck::scan::{Fallback, ScanOptions, scan};

fn snapshot(dir: &str) -> Option<PathBuf> {
    let base = std::env::var("GENVERSION_RETAIL")
        .unwrap_or_else(|_| r"D:\Projects\GenVersion\worker\retail".into());
    let p = PathBuf::from(base).join(dir);
    p.is_dir().then_some(p)
}

#[test]
fn zero_hour_retail_crc_and_engine_checkpoint() {
    let Some(root) = snapshot("generalsmd") else {
        return;
    };
    let empty = std::env::temp_dir().join(format!("gic-empty-ud-{}", std::process::id()));
    std::fs::create_dir_all(&empty).ok();
    let s = scan(ScanOptions {
        game_dir: root,
        user_data: Some(empty),
        fallback: Fallback::None,
        mod_path: None,
        disable_patch_arg: false,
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
    setup: &generals_online_prototype::inicheck::engine::Setup,
    c: &generals_online_prototype::inicheck::engine::Computation,
    last: &str,
) -> u32 {
    use generals_online_prototype::inicheck::crc::{BlockCrc, add_ini_file};
    let end = c.files.iter().rposition(|f| f.step == last).unwrap() + 1;
    let mut crc = BlockCrc::new();
    for f in &c.files[..end] {
        add_ini_file(&mut crc, &setup.sources[f.winner].files[&f.key].bytes);
    }
    crc.value()
}

/// Generals' twin (S1, S2, S5): the retail Generals snapshot gives `GENERALS_RETAIL_CRC` in
/// Generals' load order, the engine's checkpoint after GameData + Water, and `D9A74E13` after
/// Object (Generals GameEngine.cpp).
#[test]
fn generals_retail_crc_and_engine_checkpoints() {
    use generals_online_prototype::inicheck::engine::{
        GENERALS_RETAIL_CHECKPOINT_CRC, GENERALS_RETAIL_CRC,
    };
    use generals_online_prototype::inicheck::known_good::Reference;
    use generals_online_prototype::inicheck::scan::scan_retail_for;
    let Some(root) = snapshot("generals") else {
        return;
    };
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

/// S5, read-only: a real Generals install (`GENERALS_STEAM_DIR`, for example the Steam folder) is
/// Retail with the retail checksum. Nothing is written into the folder.
#[test]
#[ignore = "reads a real Generals install named by GENERALS_STEAM_DIR"]
fn real_generals_install_is_retail() {
    use generals_online_prototype::inicheck::engine::GENERALS_RETAIL_CRC;
    use generals_online_prototype::inicheck::known_good::Reference;
    use generals_online_prototype::inicheck::retail::{self, RetailHealth};
    use generals_online_prototype::inicheck::scan::scan_retail_for;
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

/// S14: the real retail snapshots pass the retail check under the real reference (`RETAIL_CRC`,
/// `data/known_good.json`), with no Generals Online files and no Generals fallback.
#[test]
fn retail_snapshots_pass_the_retail_check() {
    use generals_online_prototype::inicheck::known_good::Reference;
    use generals_online_prototype::inicheck::retail::{
        self, RetailHealth, RetailReference, RetailRequest,
    };
    for (dir, game) in [
        ("generalsmd", Reference::ZeroHour),
        ("generals", Reference::Generals),
    ] {
        let Some(root) = snapshot(dir) else {
            continue;
        };
        let req = RetailRequest {
            game,
            game_dir: root,
            fallback: Fallback::None,
            reference: RetailReference::known_good(),
        };
        assert_eq!(retail::check_with(&req), RetailHealth::Retail, "{dir}");
    }
}

/// The INI CRC of each data set a replay can name, in both `XferCRC` flavours, from real installs
/// (read only): `GO_ZH_DIR` (Zero Hour), `GENERALS_STEAM_DIR` (Generals) and `GO_PATCH_DIRS`, a
/// `;`-separated list of `<version>=<user data folder>` whose `GeneralsOnlineGameData` holds that
/// community patch. The retail flavour is checked against the values replays recorded; the
/// GenOnline flavour is printed.
#[test]
#[ignore = "reads real installs named by GO_ZH_DIR, GENERALS_STEAM_DIR and GO_PATCH_DIRS"]
fn ini_crcs_of_the_replay_data_sets() {
    use generals_online_prototype::inicheck::crc::CrcFlavor;
    use generals_online_prototype::inicheck::engine::GENERALS_RETAIL_CRC;
    use generals_online_prototype::inicheck::known_good::Reference;
    use generals_online_prototype::inicheck::scan::scan_retail_for;
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
    let zero_hour = PathBuf::from(var("GO_ZH_DIR"));
    let empty = std::env::temp_dir().join(format!("gic-crc-ud-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    let mut sets = vec![("Zero Hour retail".to_owned(), empty.clone(), RETAIL_CRC)];
    for entry in var("GO_PATCH_DIRS").split(';') {
        let (version, folder) = entry.split_once('=').unwrap();
        let expected = match version {
            "1.0.0" => 0xCF56_8FE6,
            "1.0.1" => 0x81FB_5632,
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
            mod_path: None,
            disable_patch_arg: false,
        });
        let retail = s.setup.compute(&Exclusions::default()).crc;
        let genonline = s
            .setup
            .compute_with(&Exclusions::default(), CrcFlavor::GenOnline)
            .crc;
        println!("{name}: retail {retail:08X}, GenOnline {genonline:08X}");
        assert_eq!(retail, expected, "{name}: {retail:08X}");
        // A replay of the new client (2026.11.0, the baseline pack and no community patch)
        // recorded this value.
        if name == "Zero Hour retail" {
            assert_eq!(genonline, 0xDDF3_1B10, "{genonline:08X}");
        }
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
