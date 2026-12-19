//! Moving the Generals Online client folder of one game: its game folder with its versions, live
//! and test views and its install record, from its current client root to one the player picks.
//! The games move apart, and both may share a folder.
//!
//! The move copies into the new folder, checks the copy, points the views again and only then
//! records the new root, so a failure or a stop before that leaves the old folder in use. The old
//! copy goes last.

use crate::{
    game::{
        detect::{self, Game},
        layout,
        paths::AppPaths,
        versions,
    },
    platform::{fsutil, junction},
    settings::json::Channel,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const GAMES: [Game; 2] = [Game::ZeroHour, Game::Generals];
const CHANNELS: [Channel; 2] = [Channel::Live, Channel::Test];

#[derive(Debug)]
pub enum MoveError {
    GameRunning,
    NotLocalAbsolute,
    DriveRoot,
    WindowsFolder,
    InsideRetail,
    Overlaps,
    NotEmpty,
    LinkedPath,
    Failed(io::Error),
}

impl From<io::Error> for MoveError {
    fn from(error: io::Error) -> Self {
        Self::Failed(error)
    }
}

fn owned_names(paths: &AppPaths) -> Vec<String> {
    GAMES
        .into_iter()
        .flat_map(|game| {
            [
                game.machine_name().to_owned(),
                layout::install_state_file(paths, game)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            ]
        })
        .collect()
}

/// `retail` lists the retail game folders, which the new folder must not overlap.
pub fn validate(
    paths: &AppPaths,
    game: Game,
    value: &str,
    retail: &[&Path],
) -> Result<PathBuf, MoveError> {
    let value = value.trim();
    if fsutil::is_drive_root(Path::new(value)) {
        return Err(MoveError::DriveRoot);
    }
    let full = detect::entered_directory(value).ok_or(MoveError::NotLocalAbsolute)?;
    if fsutil::is_drive_root(&full) {
        return Err(MoveError::DriveRoot);
    }
    let windows =
        std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    if fsutil::is_within_or_equal(&windows, &full) {
        return Err(MoveError::WindowsFolder);
    }
    // A retail folder inside the client folder could be taken for a game folder and removed.
    if retail.iter().any(|folder| {
        !folder.as_os_str().is_empty()
            && (fsutil::is_within_or_equal(folder, &full)
                || fsutil::is_within_or_equal(&full, folder))
    }) {
        return Err(MoveError::InsideRetail);
    }
    // A folder that does not exist yet is checked from its nearest existing parent.
    let linked = full
        .ancestors()
        .filter(|folder| fs::symlink_metadata(folder).is_ok())
        .any(|folder| fsutil::is_reparse_point(folder).unwrap_or(true));
    if linked {
        return Err(MoveError::LinkedPath);
    }
    if fsutil::same_path(&full, paths.client_root(game)) {
        return Ok(full);
    }
    // The game folder of either game is never a place for a client folder.
    let overlaps = GAMES.into_iter().any(|other| {
        let current = paths.client_root(other);
        fsutil::is_within_or_equal(&current.join(other.machine_name()), &full)
            || (other == game
                && fsutil::is_within_or_equal(&full.join(game.machine_name()), current))
    });
    if overlaps {
        return Err(MoveError::Overlaps);
    }
    // The local root holds the launcher's own files and is always a valid client folder, and so
    // is the folder the other game already uses.
    let in_use = GAMES
        .into_iter()
        .any(|other| fsutil::same_path(paths.client_root(other), &full));
    if !in_use && !fsutil::same_path(paths.local_root(), &full) {
        let owned = owned_names(paths);
        let unrelated = fs::read_dir(&full).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                !owned.iter().any(|own| own.eq_ignore_ascii_case(&name))
                    || !holds_client_layout(&entry.path())
            })
        });
        if unrelated {
            return Err(MoveError::NotEmpty);
        }
    }
    Ok(full)
}

/// A failure before the new root is recorded removes the partial copy and keeps the old folder.
pub fn move_to(
    paths: &AppPaths,
    game: Game,
    value: &str,
    retail: &[&Path],
    game_running: bool,
) -> Result<AppPaths, MoveError> {
    if game_running {
        return Err(MoveError::GameRunning);
    }
    let to = validate(paths, game, value, retail)?;
    if fsutil::same_path(paths.client_root(game), &to) {
        return Ok(paths.clone());
    }
    let moved = paths.with_client_root(game, &to);
    if let Err(error) = copy_all(paths, &moved, game).and_then(|()| record(paths, game, &to)) {
        remove_owned(&moved, game);
        return Err(error.into());
    }
    remove_owned(paths, game);
    Ok(moved)
}

/// An owned entry is only safe to replace when it is an install record or a game folder of the client layout.
fn holds_client_layout(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => true,
        Ok(meta) if meta.is_dir() => {
            path.join("versions").is_dir()
                || fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
        }
        _ => false,
    }
}

fn copy_all(from: &AppPaths, to: &AppPaths, game: Game) -> io::Result<()> {
    fs::create_dir_all(to.client_root(game))?;
    // Leftovers of an interrupted move in the new folder are removed before the copy.
    remove_owned(to, game);
    {
        let source = layout::game_folder(from, game, layout::Location::AppData, Path::new(""));
        let target = layout::game_folder(to, game, layout::Location::AppData, Path::new(""));
        if source.is_dir() {
            layout::copy_tree(&source, &target)?;
            if files(&source)? != files(&target)? {
                return Err(io::Error::other(format!(
                    "the copy of {} is not whole",
                    source.display()
                )));
            }
            for channel in CHANNELS {
                if let Some(version) = versions::shown_version(&source, channel) {
                    versions::point_channel(&target, game, channel, &version)
                        .map_err(|error| io::Error::other(error.to_string()))?;
                }
            }
        }
        let state = layout::install_state_file(from, game);
        if state.is_file() {
            fs::copy(&state, layout::install_state_file(to, game))?;
        }
    }
    Ok(())
}

/// Links are left out, as the copy leaves them out.
fn files(root: &Path) -> io::Result<Vec<(PathBuf, u64)>> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder)?.flatten() {
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_symlink() || junction::is_link(&path) {
                continue;
            }
            if kind.is_dir() {
                folders.push(path);
            } else {
                let relative = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
                found.push((relative, entry.metadata()?.len()));
            }
        }
    }
    found.sort();
    Ok(found)
}

/// The record is written for the local root too, because without it the game would follow the
/// shared `client-folder.txt` of an older launcher.
fn record(paths: &AppPaths, game: Game, to: &Path) -> io::Result<()> {
    fsutil::atomic_write(
        &paths.client_root_record(game),
        to.to_string_lossy().as_bytes(),
    )
}

/// The removal never follows a link out of the game folders.
/// A failure is only logged, because the folder is no longer in use.
fn remove_owned(paths: &AppPaths, game: Game) {
    {
        let folder = layout::game_folder(paths, game, layout::Location::AppData, Path::new(""));
        for channel in CHANNELS {
            let view = layout::channel_folder(&folder, channel);
            if junction::is_link(&view) {
                let _ = junction::remove(&view);
            }
        }
        let removed = match fs::symlink_metadata(&folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Ok(_) if junction::is_link(&folder) => junction::remove(&folder),
            _ => fs::remove_dir_all(&folder),
        };
        let state = layout::install_state_file(paths, game);
        // The record goes even when the folder stays, so a failed move leaves no record behind.
        let state_removed = match fs::remove_file(&state) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
        let removed = removed.and(state_removed);
        if let Err(error) = removed {
            crate::platform::log::warning(
                "Layout",
                &format!("Could not remove {}: {error}", folder.display()),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A game folder with one whole version, shown by the live channel.
    fn installed(paths: &AppPaths, game: Game) -> PathBuf {
        let root = layout::game_folder(paths, game, layout::Location::AppData, Path::new(""));
        let name = versions::client_folder_name(game, "r1");
        let version = root.join("versions").join(&name);
        fs::create_dir_all(version.join("data")).unwrap();
        fs::write(version.join(game.client_exe()), b"exe").unwrap();
        fs::write(version.join("data").join("a.gpk"), b"pack").unwrap();
        versions::Index {
            release: "r1".into(),
            sequence: 1,
            files: Vec::new(),
            replay: None,
        }
        .write(&version)
        .unwrap();
        versions::point_channel(&root, game, Channel::Live, &name).unwrap();
        fs::write(layout::install_state_file(paths, game), b"{}").unwrap();
        root
    }

    fn text(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn a_move_takes_the_versions_views_and_records_and_every_later_path_follows() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        let old = installed(&paths, Game::ZeroHour);
        let to = dir.path().join("Clients");

        let moved = move_to(&paths, Game::ZeroHour, &text(&to), &[], false).unwrap();

        assert_eq!(moved.client_root(Game::ZeroHour), to);
        let folder = to.join("zerohour");
        let live = folder.join("live");
        // The channel folder is a copy at its own path, of a version that moved along.
        assert!(!junction::is_link(&live) && live.is_dir());
        let shown = versions::shown_version(&folder, Channel::Live).unwrap();
        assert!(folder.join("versions").join(shown).is_dir());
        assert_eq!(
            fs::read(live.join("genonline_zerohour.exe")).unwrap(),
            b"exe"
        );
        assert!(to.join("zerohour.install.json").is_file());
        assert!(!old.exists());
        assert!(!layout::install_state_file(&paths, Game::ZeroHour).exists());
        let again = AppPaths::with_data_dir(dir.path());
        assert_eq!(again.client_root(Game::ZeroHour), to);
        assert_eq!(again.client_root(Game::Generals), paths.local_root());
        assert_eq!(
            layout::game_folder(
                &again,
                Game::ZeroHour,
                layout::Location::AppData,
                Path::new("")
            ),
            folder
        );
        assert_eq!(
            layout::install_state_file(&again, Game::ZeroHour),
            to.join("zerohour.install.json")
        );
        assert_eq!(
            layout::installed_client_folder(&again, Game::ZeroHour, Path::new(""), Channel::Live),
            Some(live)
        );
    }

    #[test]
    fn a_move_back_to_the_local_root_records_it_over_a_shared_record() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        installed(&paths, Game::Generals);
        let clients = dir.path().join("Clients");
        let away = move_to(&paths, Game::Generals, &text(&clients), &[], false).unwrap();
        // An older launcher recorded one folder for both games.
        fs::write(paths.local_root().join("client-folder.txt"), text(&clients)).unwrap();
        let back = move_to(&away, Game::Generals, &text(paths.local_root()), &[], false).unwrap();
        assert_eq!(back.client_root(Game::Generals), paths.local_root());
        let again = AppPaths::with_data_dir(dir.path());
        assert_eq!(again.client_root(Game::Generals), paths.local_root());
        assert_eq!(again.client_root(Game::ZeroHour), clients);
        assert!(
            paths
                .local_root()
                .join("generals")
                .join("live")
                .join("genonline_generals.exe")
                .is_file()
        );
    }

    #[test]
    fn a_failed_copy_keeps_the_old_folder_in_use_and_leaves_nothing_new() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        let old = installed(&paths, Game::ZeroHour);
        let to = dir.path().join("Clients");
        fs::create_dir_all(&to).unwrap();
        // A file in the place of the game folder makes the copy fail.
        fs::write(to.join("zerohour"), b"in the way").unwrap();
        fs::write(to.join("zerohour.install.json"), b"old leftover").unwrap();
        let blocked = to.join("zerohour");
        // A read-only file stands for a copy that cannot finish.
        let mut permissions = fs::metadata(&blocked).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&blocked, permissions).unwrap();

        let result = move_to(&paths, Game::ZeroHour, &text(&to), &[], false);

        let mut permissions = fs::metadata(&blocked).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(&blocked, permissions).unwrap();
        assert!(matches!(result, Err(MoveError::Failed(_))), "{result:?}");
        assert!(!paths.client_root_record(Game::ZeroHour).exists());
        assert_eq!(
            AppPaths::with_data_dir(dir.path()).client_root(Game::ZeroHour),
            paths.local_root()
        );
        assert!(old.join("live").join("genonline_zerohour.exe").is_file());
        assert!(layout::install_state_file(&paths, Game::ZeroHour).is_file());
        assert!(!to.join("zerohour").is_dir());
        assert!(!to.join("zerohour.install.json").exists());
    }

    #[test]
    fn one_game_moves_and_the_other_stays_and_both_may_share_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        installed(&paths, Game::ZeroHour);
        let generals = installed(&paths, Game::Generals);
        let to = dir.path().join("Clients");

        let moved = move_to(&paths, Game::ZeroHour, &text(&to), &[], false).unwrap();

        assert_eq!(moved.client_root(Game::Generals), paths.local_root());
        assert!(!paths.client_root_record(Game::Generals).exists());
        assert!(
            generals
                .join("live")
                .join("genonline_generals.exe")
                .is_file()
        );
        assert!(layout::install_state_file(&moved, Game::Generals).is_file());
        assert!(!to.join("generals").exists());

        // Generals joins Zero Hour in the folder that now holds a game.
        let both = move_to(&moved, Game::Generals, &text(&to), &[], false).unwrap();

        assert_eq!(both.client_root(Game::Generals), to);
        assert!(!generals.exists());
        for exe in [
            "zerohour/live/genonline_zerohour.exe",
            "generals/live/genonline_generals.exe",
        ] {
            assert!(to.join(exe).is_file(), "{exe}");
        }
    }

    #[test]
    fn an_interrupted_move_is_started_again_over_its_partial_copy() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        installed(&paths, Game::ZeroHour);
        let to = dir.path().join("Clients");
        fs::create_dir_all(to.join("zerohour").join("versions")).unwrap();
        fs::write(to.join("zerohour").join("versions").join("half.gdl"), b"x").unwrap();

        let moved = move_to(&paths, Game::ZeroHour, &text(&to), &[], false).unwrap();

        assert_eq!(moved.client_root(Game::ZeroHour), to);
        assert!(
            !to.join("zerohour")
                .join("versions")
                .join("half.gdl")
                .exists()
        );
        assert!(
            to.join("zerohour")
                .join("live")
                .join("genonline_zerohour.exe")
                .is_file()
        );
    }

    #[test]
    fn a_folder_holding_a_retail_game_or_a_same_named_user_folder_is_refused_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        installed(&paths, Game::ZeroHour);
        let games = dir.path().join("Games");
        let retail = games.join("Generals");
        fs::create_dir_all(&retail).unwrap();
        fs::write(retail.join("Generals.exe"), b"retail").unwrap();
        let user = dir.path().join("Mine");
        fs::create_dir_all(user.join("ZeroHour")).unwrap();
        fs::write(user.join("ZeroHour").join("notes.txt"), b"keep").unwrap();

        assert!(matches!(
            move_to(&paths, Game::ZeroHour, &text(&games), &[&retail], false),
            Err(MoveError::InsideRetail)
        ));
        assert!(matches!(
            move_to(&paths, Game::ZeroHour, &text(&games), &[], false),
            Err(MoveError::NotEmpty)
        ));
        assert!(matches!(
            move_to(&paths, Game::ZeroHour, &text(&user), &[], false),
            Err(MoveError::NotEmpty)
        ));
        assert_eq!(fs::read(retail.join("Generals.exe")).unwrap(), b"retail");
        assert_eq!(
            fs::read(user.join("ZeroHour").join("notes.txt")).unwrap(),
            b"keep"
        );
        assert!(!paths.client_root_record(Game::ZeroHour).exists());
    }

    #[test]
    fn unsafe_folders_are_refused_and_nothing_moves() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        let old = installed(&paths, Game::ZeroHour);
        let retail = dir.path().join("Retail");
        fs::create_dir_all(&retail).unwrap();
        let unrelated = dir.path().join("Photos");
        fs::create_dir_all(&unrelated).unwrap();
        fs::write(unrelated.join("cat.jpg"), b"x").unwrap();
        let real = dir.path().join("Real");
        fs::create_dir_all(&real).unwrap();
        let link = dir.path().join("Link");
        junction::create(&link, &real).unwrap();
        let windows = std::env::var_os("SystemRoot")
            .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);

        let refused =
            |value: &Path| move_to(&paths, Game::ZeroHour, &text(value), &[&retail], false);
        assert!(matches!(
            refused(&retail.join("genonline")),
            Err(MoveError::InsideRetail)
        ));
        assert!(matches!(refused(&retail), Err(MoveError::InsideRetail)));
        assert!(matches!(
            refused(Path::new(r"C:\")),
            Err(MoveError::DriveRoot)
        ));
        assert!(matches!(
            refused(&windows.join("GO")),
            Err(MoveError::WindowsFolder)
        ));
        assert!(matches!(refused(&unrelated), Err(MoveError::NotEmpty)));
        assert!(matches!(refused(&link), Err(MoveError::LinkedPath)));
        assert!(matches!(
            refused(&link.join("GO")),
            Err(MoveError::LinkedPath)
        ));
        assert!(matches!(
            refused(&old.join("inner")),
            Err(MoveError::Overlaps)
        ));
        assert!(matches!(
            refused(Path::new("Clients")),
            Err(MoveError::NotLocalAbsolute)
        ));
        assert!(matches!(
            move_to(
                &paths,
                Game::ZeroHour,
                &text(&dir.path().join("Clients")),
                &[],
                true
            ),
            Err(MoveError::GameRunning)
        ));
        assert!(!paths.client_root_record(Game::ZeroHour).exists());
        assert!(old.join("live").join("genonline_zerohour.exe").is_file());
        assert!(!dir.path().join("Clients").exists());
    }

    #[test]
    fn the_drive_root_of_this_platform_is_told_apart_from_a_value_that_is_not_local() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        let check = |value: &str| validate(&paths, Game::ZeroHour, value, &[]);
        let root = crate::testutil::drive_root().display().to_string();
        assert!(matches!(check(&root), Err(MoveError::DriveRoot)), "{root}");
        let parent = crate::testutil::on_drive_root("a/../b");
        assert!(
            matches!(check(&parent), Err(MoveError::NotLocalAbsolute)),
            "{parent}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn drive_roots_and_non_local_values_are_told_apart() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        let check = |value: &str| validate(&paths, Game::ZeroHour, value, &[]);
        for value in [r"C:\", "C:", r"C:\\", r" C:\ ", r"c:\\\"] {
            assert!(matches!(check(value), Err(MoveError::DriveRoot)), "{value}");
        }
        for value in ["c:/", r"\\server\share\", r"\\?\C:\", ":", "", r"C:\a\..\b"] {
            assert!(
                matches!(check(value), Err(MoveError::NotLocalAbsolute)),
                "{value}"
            );
        }
    }
}
