//! The helper's report to the relaunched launcher: `%LOCALAPPDATA%\GeneralsOnline\Updates\
//! last-update-result.json`. New in the port: the C# helper shows a message box instead; here
//! the launcher home shows the outcome (for example "Update failed · installation restored"
//! with a retry button).

use crate::{fsutil, vcruntime::RuntimeReport};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub const RESULT_FILE: &str = "last-update-result.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateResult {
    pub ok: bool,
    pub version: String,
    /// The error, when `ok` is false.
    #[serde(default)]
    pub message: Option<String>,
    /// The installation is exactly as before the attempt (always true on success).
    #[serde(default)]
    pub restored: bool,
    #[serde(default)]
    pub restart_required: bool,
    /// The user chose "Update and play" and the update was installed: the relaunched launcher
    /// starts the game. Never true on a failure or rollback, nor for a repair. Absent in files
    /// of older helpers (false).
    #[serde(default)]
    pub play_after: bool,
    /// The Visual C++ runtime step of this run, when it had one (a game update that staged the
    /// runtime, or a runtime-only run). Its failure never undoes the game files.
    #[serde(default)]
    pub runtime: Option<RuntimeReport>,
    /// The run only installed the runtime: `ok` and `message` then describe that step alone and
    /// `version` is empty.
    #[serde(default)]
    pub runtime_only: bool,
}

impl UpdateResult {
    /// The relaunched launcher starts the game itself: the helper finished successfully and
    /// the update was started as "Update and play".
    pub fn should_auto_launch(&self) -> bool {
        self.ok && self.play_after && !self.runtime_only
    }
}

pub fn result_path(updates_root: &Path) -> PathBuf {
    updates_root.join(RESULT_FILE)
}

/// The `Updates` folder a staging directory lives in, if it is one (the helper only writes the
/// result there).
pub fn updates_root_of(staging: &Path) -> Option<PathBuf> {
    let parent = staging.parent()?;
    parent
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("Updates"))
        .then(|| parent.to_path_buf())
}

pub fn write(updates_root: &Path, result: &UpdateResult) -> std::io::Result<()> {
    let json = serde_json::to_vec_pretty(result).map_err(std::io::Error::other)?;
    fsutil::atomic_write(&result_path(updates_root), &json)
}

/// Reads and deletes the last result.
pub fn take(updates_root: &Path) -> Option<UpdateResult> {
    let path = result_path(updates_root);
    let bytes = fsutil::read_limited(&path, 64 * 1024).ok();
    let _ = fs::remove_file(&path);
    serde_json::from_slice(&bytes?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_take_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let result = UpdateResult {
            ok: false,
            version: "240117".into(),
            message: Some("disk full".into()),
            restored: true,
            restart_required: false,
            play_after: false,
            runtime: None,
            runtime_only: false,
        };
        write(dir.path(), &result).unwrap();
        assert_eq!(take(dir.path()), Some(result));
        assert_eq!(take(dir.path()), None);
    }

    fn report(ok: bool, play_after: bool) -> UpdateResult {
        UpdateResult {
            ok,
            version: "240117".into(),
            message: (!ok).then(|| "failed".into()),
            restored: true,
            restart_required: false,
            play_after,
            runtime: None,
            runtime_only: false,
        }
    }

    #[test]
    fn only_a_successful_update_and_play_starts_the_game() {
        assert!(report(true, true).should_auto_launch());
        // Plain update or repair: the user presses Play.
        assert!(!report(true, false).should_auto_launch());
        // A failure or rollback never launches, whatever the intent was.
        assert!(!report(false, true).should_auto_launch());
        assert!(!report(false, false).should_auto_launch());
    }

    #[test]
    fn the_intent_survives_the_file_and_old_files_mean_no() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), &report(true, true)).unwrap();
        assert!(take(dir.path()).unwrap().should_auto_launch());
        // A file written by a helper without the field.
        fs::write(
            result_path(dir.path()),
            r#"{"ok":true,"version":"240117","restored":true}"#,
        )
        .unwrap();
        let old = take(dir.path()).unwrap();
        assert!(old.ok && !old.play_after && !old.should_auto_launch());
    }

    #[test]
    fn the_runtime_report_survives_the_file_and_old_files_have_none() {
        use crate::vcruntime::{RuntimeOutcome, RuntimeReport};
        let dir = tempfile::tempdir().unwrap();
        let mut result = report(true, true);
        result.runtime = Some(RuntimeReport::from_outcome(RuntimeOutcome::Failed(1603)));
        write(dir.path(), &result).unwrap();
        assert_eq!(take(dir.path()), Some(result));
        fs::write(
            result_path(dir.path()),
            r#"{"ok":true,"version":"240117","restored":true}"#,
        )
        .unwrap();
        let old = take(dir.path()).unwrap();
        assert!(old.runtime.is_none() && !old.runtime_only);
        // A runtime-only run never starts the game.
        let mut runtime_only = report(true, true);
        runtime_only.runtime_only = true;
        assert!(!runtime_only.should_auto_launch());
    }

    #[test]
    fn only_staging_folders_below_updates_report() {
        assert_eq!(
            updates_root_of(Path::new(r"C:\L\GeneralsOnline\Updates\240117-abc")),
            Some(PathBuf::from(r"C:\L\GeneralsOnline\Updates"))
        );
        assert_eq!(updates_root_of(Path::new(r"C:\Temp\x")), None);
    }
}
