//! Reconciles the settings stores of the games and the launcher with each other.

use crate::{log, paths::AppPaths};
use std::{fs, path::PathBuf, time::SystemTime};

/// What asked for a reconciliation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    LauncherStart,
    GameEnded,
    WindowFocused,
    OptionsOpened,
    StoreChanged,
}

/// Reconciles the settings stores. For now it only logs why it was asked.
pub fn reconcile_now(_paths: &AppPaths, trigger: Trigger) {
    log::info("Settings", &format!("Reconcile ({trigger:?})"));
}

/// The settings files whose modification times are polled: both games' Options.ini, the legacy
/// client's settings.json, the new clients' settings.client.json and the launcher's own file.
pub fn store_files(paths: &AppPaths) -> Vec<PathBuf> {
    let mut files = vec![paths.options_ini()];
    files.extend(paths.generals_options_ini());
    files.extend([
        paths.settings_json(),
        paths.client_json(),
        paths.launcher_json(),
    ]);
    files
}

/// The modification times seen at the last poll.
#[derive(Debug, Default)]
pub struct Stamps(Option<Vec<Option<SystemTime>>>);

impl Stamps {
    /// Whether a file was created, changed or removed since the last call. The first call only
    /// records the times.
    pub fn changed(&mut self, files: &[PathBuf]) -> bool {
        let now: Vec<_> = files
            .iter()
            .map(|file| fs::metadata(file).and_then(|m| m.modified()).ok())
            .collect();
        self.0
            .replace(now.clone())
            .is_some_and(|before| before != now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_to_a_store_file_is_noticed_once() {
        let dir = tempfile::tempdir().unwrap();
        let files = [
            dir.path().join("Options.ini"),
            dir.path().join("settings.json"),
        ];
        let mut stamps = Stamps::default();
        assert!(!stamps.changed(&files), "the first poll only records");
        assert!(!stamps.changed(&files));
        fs::write(&files[0], "Resolution = 800 600\n").unwrap();
        assert!(stamps.changed(&files), "created");
        assert!(!stamps.changed(&files));
        let earlier = SystemTime::now() - std::time::Duration::from_secs(60);
        fs::File::options()
            .write(true)
            .open(&files[0])
            .unwrap()
            .set_modified(earlier)
            .unwrap();
        assert!(stamps.changed(&files), "modified");
        fs::remove_file(&files[0]).unwrap();
        assert!(stamps.changed(&files), "removed");
    }
}
