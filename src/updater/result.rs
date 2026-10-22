//! The helper's report to the relaunched launcher: `%LOCALAPPDATA%\GeneralsOnline\Updates\
//! last-update-result.json`. New in the port: the C# helper shows a message box instead; here
//! the launcher home shows the outcome (for example "Update failed · installation restored"
//! with a retry button).

use crate::fsutil;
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
        };
        write(dir.path(), &result).unwrap();
        assert_eq!(take(dir.path()), Some(result));
        assert_eq!(take(dir.path()), None);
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
