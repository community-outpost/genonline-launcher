//! INI checksum check for Zero Hour with the GeneralsOnline rules: explains why the game
//! reports an INI checksum mismatch and which files cause it.
//!
//! Moved from the standalone gen-ini-check tool (commit 6066582, MIT, same authors); the
//! launcher is now its home. The engine has no UI. Setup validates retail with [`retail`] (no
//! GeneralsOnline files needed, Zero Hour and Generals); the launcher's health check calls
//! [`health`] (built on [`run_check`], with the community patch). Both fixes check again and move
//! aside only what that fresh check names, with [`undo`]. How it works: `docs/INI_CHECK.md`.

pub mod analysis;
pub mod big;
pub mod check;
pub mod crc;
pub mod engine;
pub mod fix;
/// Synthetic installs for the tests (public so the integration tests can build them).
#[doc(hidden)]
pub mod fixtures;
pub mod health;
pub mod install;
pub mod known_good;
pub mod paths;
pub mod retail;
pub mod scan;
pub mod win;

pub use analysis::{
    Culprit, CulpritKind, Expected, Report, Verdict, analyze, analyze_against, hex,
};
pub use check::{
    CheckError, CheckOutcome, CheckRequest, movable_files, resolve_install, run_check, running_game,
};
pub use fix::{Move, MoveLog, latest_log, move_out, undo};
pub use health::{Health, can_undo, fix_game_folder, fix_now, health, health_with};
pub use retail::{RetailHealth, RetailReference, RetailRequest};
pub use scan::{Fallback, Scan, ScanOptions, scan};

#[cfg(test)]
mod tests {
    use super::*;

    /// The public API gives the same verdict and checksums as calling the engine directly.
    #[test]
    fn run_check_matches_the_engine_on_a_synthetic_install() {
        let root = std::env::temp_dir().join(format!("gic-api-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let game = root.join("game");
        let user_data = root.join("userdata");
        fixtures::zh_go(&game);

        let outcome = run_check(&CheckRequest {
            game_dir: Some(game.clone()),
            user_data: Some(user_data.clone()),
            fallback: Fallback::None,
            ..Default::default()
        })
        .expect("GeneralsOnline is set up in the fixture");
        let direct = analyze(&scan(ScanOptions {
            game_dir: game.clone(),
            user_data: Some(user_data.clone()),
            fallback: Fallback::None,
            mod_path: None,
            disable_patch_arg: false,
        }));

        let report = &outcome.report;
        // GenVersion parity vector for this fixture (tests/inicheck_synthetic.rs).
        assert_eq!(report.crc, "0E51AB83");
        assert_eq!(report.crc, direct.crc);
        assert_eq!(report.checkpoint_crc, direct.checkpoint_crc);
        assert_eq!(report.verdict, direct.verdict);
        let crcs = |r: &Report| r.expected.iter().map(|e| e.crc.clone()).collect::<Vec<_>>();
        assert_eq!(crcs(report), crcs(&direct));
        let kinds = |r: &Report| r.culprits.iter().map(|c| c.kind).collect::<Vec<_>>();
        assert_eq!(kinds(report), kinds(&direct));
        assert_eq!(movable_files(report), movable_files(&direct));
        assert_eq!(outcome.game_dir, game);
        assert_eq!(outcome.extra_roots, vec![user_data]);
        std::fs::remove_dir_all(&root).ok();
    }
}
