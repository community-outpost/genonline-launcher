//! Control Bar Pro cleanup (porting spec 6.2, `ControlBarProService`).
//!
//! The install and download feature is removed for now: the package at `gentool.net` has no
//! published hash or signature, so the launcher no longer fetches or installs it. What stays is
//! the removal of files that an earlier launcher version installed itself, recorded in
//! `control-bar-pro.json`. The updater removes them before an update (`managed_files` and
//! `forget`), and `remove_managed` deletes them directly. Only files listed in the ownership
//! file are touched, they must be contained in the game folder, and paths that pass through a
//! file-system link are skipped.

use crate::{fsutil, log};
use serde::Deserialize;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// `control-bar-pro.json`. The C# serializer writes PascalCase names.
#[derive(Deserialize)]
struct Management {
    #[serde(rename = "InstallDirectory", alias = "installDirectory")]
    install_directory: String,
    #[serde(rename = "Files", alias = "files", default)]
    files: Vec<String>,
}

fn clear_readonly(path: &Path) {
    if let Ok(metadata) = fs::metadata(path) {
        let mut permissions = metadata.permissions();
        if permissions.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            let _ = fs::set_permissions(path, permissions);
        }
    }
}

fn same_directory(a: &Path, b: &Path) -> bool {
    let key = |p: &Path| {
        fsutil::normalize_lexical(p)
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_lowercase()
    };
    key(a) == key(b)
}

pub struct ControlBarPro {
    state_file: PathBuf,
}

impl ControlBarPro {
    /// `state_file` is `%LOCALAPPDATA%\GeneralsOnline\control-bar-pro.json`.
    pub fn new(state_file: PathBuf) -> Self {
        Self { state_file }
    }

    fn load_management(&self, install_dir: &Path) -> Option<Management> {
        let bytes = fsutil::read_limited(&self.state_file, 1024 * 1024).ok()?;
        let state: Management = serde_json::from_slice(&bytes).ok()?;
        same_directory(Path::new(&state.install_directory), install_dir).then_some(state)
    }

    /// `RemoveManaged`: deletes only the files in the management file (contained in the game
    /// folder), then the management file. Returns how many files were removed.
    pub fn remove_managed(&self, install_dir: &Path) -> io::Result<usize> {
        let Some(management) = self.load_management(install_dir) else {
            return Ok(0);
        };
        let mut removed = 0;
        for name in &management.files {
            let Ok(path) = fsutil::resolve_below(install_dir, name) else {
                continue;
            };
            if fsutil::ensure_no_reparse_below(install_dir, &path).is_err() || !path.is_file() {
                continue;
            }
            clear_readonly(&path);
            fs::remove_file(&path)?;
            removed += 1;
        }
        let _ = fs::remove_file(&self.state_file);
        Ok(removed)
    }

    /// The files `remove_managed` would delete (contained in the game folder, not through a
    /// link, existing), or `None` when no management file belongs to this folder. The updater
    /// removes them through its rollback journal and then calls `forget`.
    pub fn managed_files(&self, install_dir: &Path) -> Option<Vec<PathBuf>> {
        let management = self.load_management(install_dir)?;
        Some(
            management
                .files
                .iter()
                .filter_map(|name| fsutil::resolve_below(install_dir, name).ok())
                .filter(|path| {
                    fsutil::ensure_no_reparse_below(install_dir, path).is_ok() && path.is_file()
                })
                .collect(),
        )
    }

    /// Deletes the management file (the end of `RemoveManaged`).
    pub fn forget(&self) {
        let _ = fs::remove_file(&self.state_file);
    }

    /// `CleanupManagedInstallation`: best effort, for before an update.
    pub fn cleanup_managed_installation(&self, install_dir: &Path) {
        if let Err(error) = self.remove_managed(install_dir) {
            log::warning(
                "Control Bar Pro",
                &format!("Managed files could not be removed: {error}"),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Env {
        game: tempfile::TempDir,
        scratch: tempfile::TempDir,
        service: ControlBarPro,
        state_file: PathBuf,
    }

    /// A game folder with two launcher-managed files, one foreign file and an ownership file.
    fn env() -> Env {
        let game = tempfile::tempdir().unwrap();
        for name in [
            "340_ControlBarProZH.big",
            "340_ControlBarPro1080ZH.big",
            "other.big",
        ] {
            fs::write(game.path().join(name), "x").unwrap();
        }
        let scratch = tempfile::tempdir().unwrap();
        let state_file = scratch.path().join("state").join("control-bar-pro.json");
        fs::create_dir_all(state_file.parent().unwrap()).unwrap();
        let state = serde_json::json!({
            "InstallDirectory": game.path().to_string_lossy(),
            "Files": ["340_ControlBarProZH.big", "340_ControlBarPro1080ZH.big", "missing.big"],
        });
        fs::write(&state_file, state.to_string()).unwrap();
        Env {
            service: ControlBarPro::new(state_file.clone()),
            game,
            scratch,
            state_file,
        }
    }

    #[test]
    fn remove_deletes_only_listed_contained_files() {
        let env = env();
        // A tampered state file listing an escape out of the game folder.
        let outside = env.scratch.path().join("outside.txt");
        fs::write(&outside, "outside").unwrap();
        let state = serde_json::json!({
            "InstallDirectory": env.game.path().to_string_lossy(),
            "Files": ["340_ControlBarProZH.big", "..\\..\\outside.txt"],
        });
        fs::write(&env.state_file, state.to_string()).unwrap();
        assert_eq!(env.service.remove_managed(env.game.path()).unwrap(), 1);
        assert!(!env.game.path().join("340_ControlBarProZH.big").exists());
        assert!(env.game.path().join("340_ControlBarPro1080ZH.big").exists());
        assert!(env.game.path().join("other.big").exists());
        assert!(outside.exists());
        assert!(!env.state_file.exists());
        // Nothing managed any more: a second call is a no-op.
        assert_eq!(env.service.remove_managed(env.game.path()).unwrap(), 0);
    }

    #[test]
    fn managed_files_lists_existing_files_and_forget_drops_ownership() {
        let env = env();
        let files = env.service.managed_files(env.game.path()).unwrap();
        assert_eq!(files.len(), 2, "the missing file is not listed");
        env.service.forget();
        assert!(env.service.managed_files(env.game.path()).is_none());
    }

    #[test]
    fn ownership_is_per_game_folder() {
        let env = env();
        let other = tempfile::tempdir().unwrap();
        fs::write(other.path().join("340_ControlBarProZH.big"), "other").unwrap();
        assert!(env.service.managed_files(other.path()).is_none());
        assert_eq!(env.service.remove_managed(other.path()).unwrap(), 0);
        assert!(other.path().join("340_ControlBarProZH.big").exists());
        // A damaged state file means "not ours".
        fs::write(&env.state_file, "{").unwrap();
        assert!(env.service.managed_files(env.game.path()).is_none());
    }
}
