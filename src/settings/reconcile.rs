//! Reconciles the settings stores of the games and the launcher with each other.
//!
//! Zero Hour and Generals share their game options (S16): a key changed in either game's
//! Options.ini is carried to the other one. A remembered snapshot of the last reconciled values
//! tells which side changed a key. When both changed it, or there is no snapshot yet, the file
//! written last wins.

use super::ini::IniDocument;
use crate::{detect::Game, fsutil, log, paths::AppPaths};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// What asked for a reconciliation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    LauncherStart,
    GameEnded,
    WindowFocused,
    OptionsOpened,
    StoreChanged,
}

/// Reconciles both games' Options.ini. The caller makes sure no game runs, because a game
/// rewrites its file when it exits.
pub fn reconcile_now(paths: &AppPaths, trigger: Trigger) {
    let result = reconcile_options_ini(
        &paths.for_game(Game::ZeroHour).options_ini(),
        &paths.for_game(Game::Generals).options_ini(),
        &paths.options_snapshot(),
    );
    match result {
        Ok(0) => {}
        Ok(carried) => log::info(
            "Settings",
            &format!("Reconcile ({trigger:?}) carried {carried} Options.ini values"),
        ),
        Err(error) => log::warning(
            "Settings",
            &format!("Reconcile ({trigger:?}) of Options.ini failed: {error}"),
        ),
    }
}

/// Makes both Options.ini hold the same keys and values and returns how many values were
/// carried. Nothing happens unless both games' user data folders exist.
pub fn reconcile_options_ini(
    zero_hour: &Path,
    generals: &Path,
    snapshot: &Path,
) -> io::Result<usize> {
    let files = [zero_hour, generals];
    if !files
        .iter()
        .all(|file| file.parent().is_some_and(Path::is_dir))
    {
        return Ok(0);
    }
    let mut documents = [IniDocument::read(zero_hour)?, IniDocument::read(generals)?];
    let values = documents.each_ref().map(IniDocument::values);
    let modified = files.map(|file| fs::metadata(file).and_then(|m| m.modified()).ok());
    // Equal times give Zero Hour the win, so a tie still ends with one value.
    let newest = usize::from(modified[1] > modified[0]);
    let before: BTreeMap<String, String> = fs::read(snapshot)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let mut after = BTreeMap::new();
    let mut updates: [Vec<(&str, String)>; 2] = Default::default();
    for (key, _) in values[0].iter().chain(values[1].iter()) {
        let id = key.to_ascii_lowercase();
        if after.contains_key(&id) {
            continue;
        }
        let winner = match (values[0].get(key), values[1].get(key)) {
            (Some(a), Some(b)) if a == b => 0,
            (Some(a), Some(b)) => match before.get(&id) {
                Some(old) if old == a => 1,
                Some(old) if old == b => 0,
                _ => newest,
            },
            (Some(_), None) => 0,
            (None, _) => 1,
        };
        let value = values[winner].get(key).unwrap_or_default().to_owned();
        if values[1 - winner].get(key) != Some(value.as_str()) {
            updates[1 - winner].push((key, value.clone()));
        }
        after.insert(id, value);
    }
    let mut carried = 0;
    for ((document, file), updates) in documents.iter_mut().zip(files).zip(&updates) {
        if !updates.is_empty() {
            document.apply(updates);
            document.write(file)?;
            carried += updates.len();
        }
    }
    if after != before {
        if let Some(parent) = snapshot.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_vec_pretty(&after).map_err(io::Error::other)?;
        fsutil::atomic_write(snapshot, &text)?;
    }
    Ok(carried)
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

    fn ini(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    fn age(path: &Path, seconds: u64) {
        let when = SystemTime::now() - std::time::Duration::from_secs(seconds);
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    struct Games {
        _dir: tempfile::TempDir,
        zero_hour: PathBuf,
        generals: PathBuf,
        snapshot: PathBuf,
    }

    fn games(zero_hour: &str, generals: &str) -> Games {
        let dir = tempfile::tempdir().unwrap();
        let zero_hour_path = dir.path().join("zh").join("Options.ini");
        let generals_path = dir.path().join("gen").join("Options.ini");
        for (path, text) in [(&zero_hour_path, zero_hour), (&generals_path, generals)] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        Games {
            snapshot: dir.path().join("options.reconciled.json"),
            _dir: dir,
            zero_hour: zero_hour_path,
            generals: generals_path,
        }
    }

    fn run(games: &Games) -> usize {
        reconcile_options_ini(&games.zero_hour, &games.generals, &games.snapshot).unwrap()
    }

    #[test]
    fn a_key_changed_in_either_game_is_carried_to_the_other() {
        let games = games(
            "; mine\r\nScrollFactor = 50\r\nMusicVolume = 40\r\n",
            "scrollfactor = 50\r\nMusicVolume = 40\r\nOnlyGenerals = 1\r\n",
        );
        assert_eq!(
            run(&games),
            1,
            "the key only Generals has goes to Zero Hour"
        );
        assert_eq!(
            ini(&games.zero_hour),
            "; mine\r\nScrollFactor = 50\r\nMusicVolume = 40\r\nOnlyGenerals = 1\r\n"
        );
        assert_eq!(run(&games), 0, "equal files stay as they are");

        fs::write(
            &games.generals,
            "scrollfactor = 90\r\nMusicVolume = 40\r\nOnlyGenerals = 1\r\n",
        )
        .unwrap();
        fs::write(
            &games.zero_hour,
            "; mine\r\nScrollFactor = 50\r\nMusicVolume = 10\r\nOnlyGenerals = 1\r\n",
        )
        .unwrap();
        // The older file still keeps its own change, because the snapshot tells which side changed.
        age(&games.generals, 120);
        assert_eq!(run(&games), 2);
        assert_eq!(
            ini(&games.zero_hour),
            "; mine\r\nScrollFactor = 90\r\nMusicVolume = 10\r\nOnlyGenerals = 1\r\n"
        );
        assert_eq!(
            ini(&games.generals),
            "scrollfactor = 90\r\nMusicVolume = 10\r\nOnlyGenerals = 1\r\n"
        );
    }

    #[test]
    fn the_newest_file_wins_a_key_both_games_changed() {
        let games = games("Gamma = 50\r\n", "Gamma = 50\r\n");
        run(&games);
        fs::write(&games.zero_hour, "Gamma = 60\r\n").unwrap();
        fs::write(&games.generals, "Gamma = 70\r\n").unwrap();
        age(&games.zero_hour, 120);
        assert_eq!(run(&games), 1);
        assert_eq!(ini(&games.zero_hour), "Gamma = 70\r\n");
        assert_eq!(ini(&games.generals), "Gamma = 70\r\n");
    }

    #[test]
    fn without_a_snapshot_the_newest_file_wins() {
        let games = games("Gamma = 60\r\n", "Gamma = 70\r\n");
        age(&games.generals, 120);
        assert_eq!(run(&games), 1);
        assert_eq!(ini(&games.generals), "Gamma = 60\r\n");
    }

    #[test]
    fn a_game_without_its_folder_is_left_alone() {
        let games = games("Gamma = 60\r\n", "Gamma = 70\r\n");
        fs::remove_dir_all(games.generals.parent().unwrap()).unwrap();
        assert_eq!(run(&games), 0);
        assert!(!games.generals.exists());
        assert_eq!(ini(&games.zero_hour), "Gamma = 60\r\n");
    }

    #[test]
    fn a_missing_options_ini_is_created_from_the_other_game() {
        let games = games("Gamma = 60\r\n", "");
        fs::remove_file(&games.generals).unwrap();
        assert_eq!(run(&games), 1);
        assert_eq!(ini(&games.generals), "Gamma = 60\r\n");
    }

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
