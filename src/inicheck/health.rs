//! The Generals Online INI check as the launcher's health check uses it (S14, LAUNCHER_LIFECYCLE
//! §2.4); setup validates retail instead ([`crate::inicheck::retail`]).
//!
//! [`health`] runs the check on one Zero Hour folder and says whether its INI files give the
//! expected checksum and, when they do not, which files moving aside would fix. [`fix_now`] runs
//! the check again right before it moves anything and moves only what that fresh check names
//! (never a list from earlier), into the backup folder with undo ([`undo`]). The launcher's
//! Options › Troubleshooting can call these functions.

use std::path::{Path, PathBuf};

use crate::inicheck::{
    analysis::{Report, Verdict},
    check::{CheckRequest, movable_files, run_check, running_game},
    fix::{self, Move},
};

/// The INI files of one Zero Hour folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Health {
    /// They give the expected checksum.
    Ok,
    /// A mismatch that moving these files aside fixes.
    Fixable { files: Vec<PathBuf> },
    /// A mismatch with nothing to move (for example the community patch is turned off).
    Unfixable,
    /// No verdict: the check could not run or found no reference value (the reason).
    Unknown(String),
}

/// The check of `game_dir` as the game sees it (user data from Documents, the Generals folder
/// from the registry).
pub fn request(game_dir: &Path) -> CheckRequest {
    CheckRequest {
        game_dir: Some(game_dir.to_path_buf()),
        ..CheckRequest::default()
    }
}

/// The health of the INI files in `game_dir`.
pub fn health(game_dir: &Path) -> Health {
    health_with(&request(game_dir))
}

/// [`health`] for any request (tests pass their own user data and no registry fallback).
pub fn health_with(req: &CheckRequest) -> Health {
    match run_check(req) {
        Ok(outcome) => classify(&outcome.report),
        Err(error) => Health::Unknown(error.to_string()),
    }
}

fn classify(report: &Report) -> Health {
    match report.verdict {
        Verdict::Match => Health::Ok,
        Verdict::Unknown => Health::Unknown(report.summary.clone()),
        Verdict::Mismatch => {
            let files = movable_files(report);
            if files.is_empty() {
                Health::Unfixable
            } else {
                Health::Fixable { files }
            }
        }
    }
}

/// Runs the check again and moves aside exactly the files it names (with undo). Nothing is moved
/// when the files match or nothing can be moved; it refuses while the game runs from these
/// folders. Returns the moves made.
pub fn fix_now(req: &CheckRequest) -> Result<Vec<Move>, String> {
    let outcome = run_check(req).map_err(|error| error.to_string())?;
    if outcome.report.verdict != Verdict::Mismatch {
        return Ok(Vec::new());
    }
    let files = movable_files(&outcome.report);
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let running = running_game(&outcome);
    if !running.is_empty() {
        return Err(format!(
            "Close the game first ({} is running).",
            running.join(", ")
        ));
    }
    fix::move_out(&outcome.game_dir, &outcome.extra_roots, &files).map(|log| log.moves)
}

/// [`fix_now`] for `game_dir` as the game sees it.
pub fn fix_game_folder(game_dir: &Path) -> Result<Vec<Move>, String> {
    fix_now(&request(game_dir))
}

/// A backup of an earlier fix can be put back.
pub fn can_undo(game_dir: &Path) -> bool {
    fix::latest_log(game_dir).is_some()
}

/// Puts the files of the latest fix back (never overwrites).
pub fn undo(game_dir: &Path) -> Result<Vec<Move>, String> {
    fix::undo(game_dir)
}
