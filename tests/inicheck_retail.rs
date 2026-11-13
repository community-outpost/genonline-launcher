//! INI check (`src/inicheck`): retail baseline reproduction against GenVersion's prepared
//! snapshot. Moved from gen-ini-check `tests/retail.rs`.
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
