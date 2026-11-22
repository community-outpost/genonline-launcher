//! The game folders of the client layout (`docs/CLIENT_LAYOUT.md`, S6b to S6d and S15).
//!
//! Each game has one folder that is the client folder and the EAC root. It is
//! `%LOCALAPPDATA%\genonline\<game>\` by default, or `<picked retail folder>\genonline\` when the
//! player chose to install inside the game folder. Nothing is shared between the two games.

use crate::{
    detect::{self, Game},
    paths::AppPaths,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// The folder name inside a picked retail folder.
pub const INSIDE_RETAIL_NAME: &str = "genonline";
/// The suffix of a download that is not finished or not yet in place.
pub const DOWNLOAD_SUFFIX: &str = "gdl";
/// The suffix of a running exe that was renamed aside to make room for its replacement.
pub const REPLACED_SUFFIX: &str = "old";

impl Game {
    /// `zerohour` or `generals`: the game folder name and the part of the client exe names.
    pub fn machine_name(self) -> &'static str {
        match self {
            Self::ZeroHour => "zerohour",
            Self::Generals => "generals",
        }
    }

    /// `genonline_<game>.exe`, started without Easy Anti-Cheat.
    pub fn client_exe(self) -> String {
        format!("genonline_{}.exe", self.machine_name())
    }

    /// `genonline_<game>_protected.exe`, the Easy Anti-Cheat bootstrapper of the client.
    pub fn protected_exe(self) -> String {
        format!("genonline_{}_protected.exe", self.machine_name())
    }
}

/// Where the player chose to install one game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Location {
    /// `%LOCALAPPDATA%\genonline\<game>\`, no administrator needed.
    AppData,
    /// `<retail folder>\genonline\`, needs the folder access job once.
    InsideRetail,
}

/// The game folder for `game`. `retail` is only used for [`Location::InsideRetail`].
pub fn game_folder(paths: &AppPaths, game: Game, location: Location, retail: &Path) -> PathBuf {
    match location {
        Location::AppData => paths.local_root().join(game.machine_name()),
        Location::InsideRetail => retail.join(INSIDE_RETAIL_NAME),
    }
}

/// The game folder that holds the installed client of `game`: the AppData one, else the one
/// inside the retail folder, else `None`.
pub fn installed_folder(paths: &AppPaths, game: Game, retail: &Path) -> Option<PathBuf> {
    [Location::AppData, Location::InsideRetail]
        .into_iter()
        .map(|location| game_folder(paths, game, location, retail))
        .find(|folder| folder.join(game.client_exe()).is_file())
}

/// `%LOCALAPPDATA%\genonline\<game>.release.json`: the release the last install of the game left
/// (`delivery::Marker`).
pub fn release_marker(paths: &AppPaths, game: Game) -> PathBuf {
    paths
        .local_root()
        .join(format!("{}.release.json", game.machine_name()))
}

/// `%LOCALAPPDATA%\genonline\live-feed.json`: the games whose live channel followed the new feed
/// at the last check (`delivery::read_live_games`).
pub fn live_feed_file(paths: &AppPaths) -> PathBuf {
    paths.local_root().join("live-feed.json")
}

/// `<game folder>\data\`, where every data pack of the game lives.
pub fn data_dir(game_folder: &Path) -> PathBuf {
    game_folder.join("data")
}

/// What the card of one game asks next (S6d).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CardStep {
    /// No valid retail folder yet: detect it or let the player browse.
    FindRetail,
    /// The retail folder is known, the install location is not.
    ChooseLocation { retail: PathBuf },
    /// The install location is inside the retail folder and it is not writable: run the folder
    /// access job first.
    NeedsAccess { retail: PathBuf, folder: PathBuf },
    /// The game folder is known and usable.
    Ready { retail: PathBuf, folder: PathBuf },
}

/// The next step of a game card. The retail folder is valid when it holds the game's validation
/// file (`W3DZH.big` for Zero Hour, `INI.big` for Generals). Games are independent.
pub fn card_step(
    paths: &AppPaths,
    game: Game,
    retail: Option<&Path>,
    location: Option<Location>,
) -> CardStep {
    let validation = match game {
        Game::ZeroHour => detect::ZERO_HOUR_VALIDATION_FILE,
        Game::Generals => detect::GENERALS_VALIDATION_FILE,
    };
    let Some(retail) = retail.filter(|folder| folder.join(validation).is_file()) else {
        return CardStep::FindRetail;
    };
    let retail = retail.to_path_buf();
    let Some(location) = location else {
        return CardStep::ChooseLocation { retail };
    };
    let folder = game_folder(paths, game, location, &retail);
    if location == Location::InsideRetail && !is_writable(&folder) {
        return CardStep::NeedsAccess { retail, folder };
    }
    CardStep::Ready { retail, folder }
}

/// Whether the folder can be created and written without elevation.
fn is_writable(folder: &Path) -> bool {
    if fs::create_dir_all(folder).is_err() {
        return false;
    }
    let probe = folder.join(".write-test.gdl");
    let ok = fs::write(&probe, b"").is_ok();
    let _ = fs::remove_file(&probe);
    ok
}

/// `<file>.gdl`, next to the file it will replace.
pub fn download_path(target: &Path) -> PathBuf {
    with_suffix(target, DOWNLOAD_SUFFIX)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(suffix);
    PathBuf::from(name)
}

/// Puts a finished and verified `<target>.gdl` in place with one rename. A running exe cannot be
/// overwritten but can be renamed, so when the direct replace fails the old file moves to
/// `<target>.old` first and is restored if the second rename fails too.
pub fn commit_download(target: &Path) -> io::Result<()> {
    let download = download_path(target);
    if !download.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} does not exist", download.display()),
        ));
    }
    if fs::rename(&download, target).is_ok() {
        return Ok(());
    }
    let aside = with_suffix(target, REPLACED_SUFFIX);
    // The previous leftover is gone by now or the rename below reports why not.
    let _ = fs::remove_file(&aside);
    fs::rename(target, &aside)?;
    if let Err(error) = fs::rename(&download, target) {
        let _ = fs::rename(&aside, target);
        return Err(error);
    }
    Ok(())
}

/// Moves the installed game folder of `game` to `to` and returns the new folder (S6d: changing
/// the location later is a move). One rename on the same volume, else a copy and a delete, so a
/// failed copy leaves the old folder whole. Never while the game runs, and never onto a folder
/// that already has files.
pub fn move_game_folder(
    paths: &AppPaths,
    game: Game,
    retail: &Path,
    to: Location,
    game_running: bool,
) -> io::Result<PathBuf> {
    if game_running {
        return Err(io::Error::other("the game is running"));
    }
    let from = installed_folder(paths, game, retail)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no installed client to move"))?;
    let target = game_folder(paths, game, to, retail);
    if from == target {
        return Ok(target);
    }
    if fs::read_dir(&target).is_ok_and(|mut entries| entries.next().is_some()) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} is not empty", target.display()),
        ));
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    // An empty target folder is replaced by the rename.
    let _ = fs::remove_dir(&target);
    if fs::rename(&from, &target).is_err() {
        if let Err(error) = copy_tree(&from, &target) {
            let _ = fs::remove_dir_all(&target);
            return Err(error);
        }
        if let Err(error) = fs::remove_dir_all(&from) {
            // The copy is whole. The client exe goes first so the new folder is the installed one,
            // and when even that fails both folders stay and the move reports it.
            match fs::remove_file(from.join(game.client_exe())) {
                Ok(()) => {}
                // The partial delete already took the exe.
                Err(gone) if gone.kind() == io::ErrorKind::NotFound => {}
                Err(_) => return Err(error),
            }
        }
    }
    Ok(target)
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)?.flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Deletes the partial downloads (`.gdl`) and the replaced exes (`.old`) below `folder`. Called
/// at start, when no game of the folder runs. Returns how many files went.
pub fn remove_leftovers(folder: &Path) -> usize {
    let Ok(entries) = fs::read_dir(folder) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            removed += remove_leftovers(&path);
        } else if is_leftover(&path) && fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn is_leftover(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case(DOWNLOAD_SUFFIX) || ext.eq_ignore_ascii_case(REPLACED_SUFFIX)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(dir: &Path) -> AppPaths {
        AppPaths::with_data_dir(dir)
    }

    fn retail(dir: &Path, validation: &str) -> PathBuf {
        let retail = dir.join("retail");
        fs::create_dir_all(&retail).unwrap();
        fs::write(retail.join(validation), b"x").unwrap();
        retail
    }

    #[test]
    fn the_two_locations_resolve_per_game() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        let retail = Path::new(r"C:\Games\ZH");
        assert_eq!(
            game_folder(&paths, Game::Generals, Location::AppData, retail),
            paths.local_root().join("generals")
        );
        assert_eq!(
            game_folder(&paths, Game::ZeroHour, Location::InsideRetail, retail),
            retail.join("genonline")
        );
        assert_eq!(
            data_dir(Path::new(r"C:\g")),
            PathBuf::from(r"C:\g").join("data")
        );
    }

    #[test]
    fn a_move_changes_the_location_and_keeps_every_file() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        let retail = retail(dir.path(), "W3DZH.big");
        let app_data = paths.local_root().join("zerohour");
        fs::create_dir_all(app_data.join("data")).unwrap();
        fs::write(app_data.join("genonline_zerohour.exe"), b"exe").unwrap();
        fs::write(app_data.join("data").join("a@1.gpk"), b"pack").unwrap();

        assert!(
            move_game_folder(
                &paths,
                Game::ZeroHour,
                &retail,
                Location::InsideRetail,
                true
            )
            .is_err()
        );
        let moved = move_game_folder(
            &paths,
            Game::ZeroHour,
            &retail,
            Location::InsideRetail,
            false,
        )
        .unwrap();
        assert_eq!(moved, retail.join("genonline"));
        assert!(moved.join("data").join("a@1.gpk").is_file());
        assert!(!app_data.exists());
        assert_eq!(
            installed_folder(&paths, Game::ZeroHour, &retail),
            Some(moved.clone())
        );

        // Nothing to move onto a folder that has files, nothing moves when it is already there.
        assert_eq!(
            move_game_folder(
                &paths,
                Game::ZeroHour,
                &retail,
                Location::InsideRetail,
                false
            )
            .unwrap(),
            moved
        );
        fs::create_dir_all(&app_data).unwrap();
        fs::write(app_data.join("other.txt"), b"x").unwrap();
        let blocked = move_game_folder(&paths, Game::ZeroHour, &retail, Location::AppData, false);
        assert_eq!(blocked.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert!(moved.join("genonline_zerohour.exe").is_file());
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_that_cannot_be_deleted_after_the_copy_leaves_the_new_one_installed() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        let retail = retail(dir.path(), "W3DZH.big");
        let app_data = paths.local_root().join("zerohour");
        fs::create_dir_all(&app_data).unwrap();
        fs::write(app_data.join("genonline_zerohour.exe"), b"exe").unwrap();
        fs::write(app_data.join("held.dat"), b"x").unwrap();
        // Readable, so the copy works, but not deletable, so neither the rename nor the delete do.
        let _held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(app_data.join("held.dat"))
            .unwrap();
        let moved = move_game_folder(
            &paths,
            Game::ZeroHour,
            &retail,
            Location::InsideRetail,
            false,
        )
        .unwrap();
        assert!(moved.join("genonline_zerohour.exe").is_file());
        assert_eq!(
            installed_folder(&paths, Game::ZeroHour, &retail),
            Some(moved)
        );
    }

    #[test]
    fn the_card_asks_retail_first_then_the_location() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        assert_eq!(
            card_step(&paths, Game::ZeroHour, None, None),
            CardStep::FindRetail
        );
        // A Generals folder is not a Zero Hour folder.
        let generals = retail(dir.path(), "INI.big");
        assert_eq!(
            card_step(&paths, Game::ZeroHour, Some(&generals), None),
            CardStep::FindRetail
        );
        assert_eq!(
            card_step(&paths, Game::Generals, Some(&generals), None),
            CardStep::ChooseLocation {
                retail: generals.clone()
            }
        );
        assert_eq!(
            card_step(
                &paths,
                Game::Generals,
                Some(&generals),
                Some(Location::AppData)
            ),
            CardStep::Ready {
                retail: generals.clone(),
                folder: paths.local_root().join("generals")
            }
        );
        // Inside a writable retail folder no access job is needed.
        assert_eq!(
            card_step(
                &paths,
                Game::Generals,
                Some(&generals),
                Some(Location::InsideRetail)
            ),
            CardStep::Ready {
                folder: generals.join("genonline"),
                retail: generals
            }
        );
    }

    #[test]
    fn a_download_replaces_its_target_and_leftovers_go() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("genonline_zerohour.exe");
        fs::write(&target, b"old").unwrap();
        fs::write(download_path(&target), b"new").unwrap();
        assert!(download_path(&target).ends_with("genonline_zerohour.exe.gdl"));
        commit_download(&target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert!(!download_path(&target).exists());

        let nested = dir.path().join("data");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("a@1.gpk.gdl"), b"half").unwrap();
        fs::write(dir.path().join("x.exe.old"), b"old").unwrap();
        fs::write(nested.join("a@1.gpk"), b"keep").unwrap();
        assert_eq!(remove_leftovers(dir.path()), 2);
        assert!(nested.join("a@1.gpk").is_file());
    }

    #[test]
    fn a_missing_download_leaves_the_target_alone() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("a.exe");
        fs::write(&target, b"old").unwrap();
        assert!(commit_download(&target).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"old");
    }
}
