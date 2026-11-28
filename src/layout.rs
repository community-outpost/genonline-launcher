//! The game folders of the client layout (`docs/CLIENT_LAYOUT.md`, S6b to S6d and S15).
//!
//! Each game has one game folder with `live\`, `test\`, `versions\` and `custom\`. It is
//! `<client root>\<game>\` (`%LOCALAPPDATA%\genonline` unless the player moved it) by default, or `<picked retail folder>\genonline\` when the
//! player chose to install inside the game folder. Nothing is shared between the two games. `live\`
//! and `test\` are the client folders and the Easy Anti-Cheat roots of their channels.

use crate::{
    detect::{self, Game},
    paths::AppPaths,
    settings::json::Channel,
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

    /// `genonline_<game>`: the name of the folders of `versions\` that hold a client version, and
    /// the part before the version in them.
    pub fn version_name(self) -> String {
        format!("genonline_{}", self.machine_name())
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
    /// `<client root>\<game>\`, no administrator needed.
    AppData,
    /// `<retail folder>\genonline\`, needs the folder access job once.
    InsideRetail,
}

/// The game folder for `game`. `retail` is only used for [`Location::InsideRetail`].
pub fn game_folder(paths: &AppPaths, game: Game, location: Location, retail: &Path) -> PathBuf {
    match location {
        Location::AppData => paths.client_root().join(game.machine_name()),
        Location::InsideRetail => retail.join(INSIDE_RETAIL_NAME),
    }
}

/// The folder of the live client, the exe path of Play on the live channel.
pub const LIVE_FOLDER: &str = "live";
/// The folder of the test client, made when the test channel is first installed.
pub const TEST_FOLDER: &str = "test";
/// The folder the launcher owns: one folder `<name>@<version>` per kept client version or pack.
pub const VERSIONS_FOLDER: &str = "versions";
/// The folder of the player. The launcher never writes, moves or deletes anything in it.
pub const CUSTOM_FOLDER: &str = "custom";
/// Separates the name from the version in the name of a folder of `versions\`.
pub const VERSION_SEPARATOR: char = '@';

/// The live or the test folder of the game folder: a junction to one client version of
/// `versions`, the client folder and the Easy Anti-Cheat root of its channel.
pub fn channel_folder(game_folder: &Path, channel: Channel) -> PathBuf {
    game_folder.join(match channel {
        Channel::Live => LIVE_FOLDER,
        Channel::Test => TEST_FOLDER,
    })
}

/// `<game folder>\versions`.
pub fn versions_dir(game_folder: &Path) -> PathBuf {
    game_folder.join(VERSIONS_FOLDER)
}

/// `<game folder>\custom`.
pub fn custom_dir(game_folder: &Path) -> PathBuf {
    game_folder.join(CUSTOM_FOLDER)
}

/// `<name>@<version>`, the name of a folder of `versions\`.
pub fn version_folder_name(name: &str, version: &str) -> String {
    format!("{name}{VERSION_SEPARATOR}{version}")
}

/// `<game folder>\versions\<name>@<version>`.
pub fn version_folder(game_folder: &Path, name: &str, version: &str) -> PathBuf {
    versions_dir(game_folder).join(version_folder_name(name, version))
}

/// The version of a folder name `<name>@<version>`: the part after the last separator. A name
/// without a name, a version or the separator is none.
pub fn split_version_folder(folder_name: &str) -> Option<(&str, &str)> {
    let (name, version) = folder_name.rsplit_once(VERSION_SEPARATOR)?;
    (!name.is_empty() && !version.is_empty()).then_some((name, version))
}

/// Makes the folders of a game folder that are there from the start: `versions` and `custom`,
/// empty. A channel folder is a junction that appears when its channel is first installed.
pub fn prepare_game_folder(game_folder: &Path) -> io::Result<()> {
    fs::create_dir_all(versions_dir(game_folder))?;
    fs::create_dir_all(custom_dir(game_folder))
}

/// The game folder that holds an installed client of `game` in its live or test folder: the
/// AppData one, else the one inside the retail folder, else `None`.
pub fn installed_folder(paths: &AppPaths, game: Game, retail: &Path) -> Option<PathBuf> {
    [Location::AppData, Location::InsideRetail]
        .into_iter()
        .map(|location| game_folder(paths, game, location, retail))
        .find(|folder| {
            [Channel::Live, Channel::Test].into_iter().any(|channel| {
                channel_folder(folder, channel)
                    .join(game.client_exe())
                    .is_file()
            })
        })
}

/// The client folder of `channel`: the game folder's live or test folder when the client exe is
/// in it. This is where Play starts the exe and where its plugins and Easy Anti-Cheat files are.
pub fn installed_client_folder(
    paths: &AppPaths,
    game: Game,
    retail: &Path,
    channel: Channel,
) -> Option<PathBuf> {
    [Location::AppData, Location::InsideRetail]
        .into_iter()
        .map(|location| channel_folder(&game_folder(paths, game, location, retail), channel))
        .find(|folder| folder.join(game.client_exe()).is_file())
}

/// `<client root>\<game>.install.json`: the release each channel of the game points at
/// (`versions::State`). It is kept beside the game folders, not in them, and moves with them.
pub fn install_state_file(paths: &AppPaths, game: Game) -> PathBuf {
    paths
        .client_root()
        .join(format!("{}.install.json", game.machine_name()))
}

/// `%LOCALAPPDATA%\genonline\live-feed.json`: the games whose live channel followed the new feed
/// at the last check (`delivery::read_live_games`).
pub fn live_feed_file(paths: &AppPaths) -> PathBuf {
    paths.local_root().join("live-feed.json")
}

/// `%LOCALAPPDATA%\genonline\legacy\`: what the replay player of earlier launchers kept (its
/// player, the downloaded legacy clients and their sandbox Documents folder).
pub fn old_replay_player_dir(paths: &AppPaths) -> PathBuf {
    paths.local_root().join("legacy")
}

/// Removes [`old_replay_player_dir`] with everything in it, never following a link out of it.
/// Returns whether there was one. Nothing else in the local root is touched.
pub fn remove_old_replay_player(paths: &AppPaths) -> io::Result<bool> {
    let folder = old_replay_player_dir(paths);
    match fs::symlink_metadata(&folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
        // A link in its place is removed as the link it is.
        Ok(_) if crate::junction::is_link(&folder) => {
            crate::junction::remove(&folder).map(|()| true)
        }
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(&folder).map(|()| true),
        Ok(_) => Ok(false),
    }
}

/// `<client folder>\data\`, where the baseline data pack of a client lives.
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
    // A junction names the folder it points at by path, so each channel is pointed again at the
    // version it showed once the folder is in its new place.
    let shown = [Channel::Live, Channel::Test]
        .map(|channel| (channel, crate::versions::shown_version(&from, channel)));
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
            for channel in [Channel::Live, Channel::Test] {
                match fs::remove_file(channel_folder(&from, channel).join(game.client_exe())) {
                    Ok(()) => {}
                    // The partial delete already took the exe, or the channel was never installed.
                    Err(gone) if gone.kind() == io::ErrorKind::NotFound => {}
                    Err(_) => return Err(error),
                }
            }
        }
    }
    for (channel, version) in shown {
        let Some(version) = version else { continue };
        if let Err(error) = crate::versions::point_channel(&target, game, channel, &version) {
            crate::log::warning(
                "Layout",
                &format!(
                    "The {channel:?} channel could not be pointed again after the move: {error}"
                ),
            );
        }
    }
    Ok(target)
}

pub(crate) fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)?.flatten() {
        let target = to.join(entry.file_name());
        // A junction is made again from the version it shows, never copied as a folder.
        if entry.file_type()?.is_symlink() || crate::junction::is_link(&entry.path()) {
            continue;
        }
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Deletes the partial downloads (`.gdl`) and the replaced exes (`.old`) below `folder`, except
/// in its `custom` folder, which belongs to the player. Called at start, when no game of the
/// folder runs. Returns how many files went.
pub fn remove_leftovers(folder: &Path) -> usize {
    remove_leftovers_in(folder, true)
}

fn remove_leftovers_in(folder: &Path, top: bool) -> usize {
    let Ok(entries) = fs::read_dir(folder) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() || crate::junction::is_link(&path) {
            continue;
        }
        if kind.is_dir() {
            if top && entry.file_name().eq_ignore_ascii_case(CUSTOM_FOLDER) {
                continue;
            }
            removed += remove_leftovers_in(&path, false);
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

    #[test]
    fn the_old_replay_player_folder_goes_and_nothing_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        let old = old_replay_player_dir(&paths);
        for file in [
            r"player\legacy_player.exe",
            r"clients2026\GeneralsOnlineZH_60.exe",
            r"documents\legacy_player.log",
        ] {
            fs::create_dir_all(old.join(file).parent().unwrap()).unwrap();
            fs::write(old.join(file), b"x").unwrap();
        }
        let kept = paths.local_root().join("zerohour").join("live");
        fs::create_dir_all(&kept).unwrap();
        // A folder elsewhere linked from inside is not followed.
        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep.txt"), b"keep").unwrap();
        crate::junction::create(&old.join("link"), &outside).unwrap();
        assert!(remove_old_replay_player(&paths).unwrap());
        assert!(!old.exists());
        assert!(kept.is_dir());
        assert!(outside.join("keep.txt").is_file());
        assert!(
            !remove_old_replay_player(&paths).unwrap(),
            "a second start finds nothing"
        );
    }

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
        fs::create_dir_all(app_data.join("live").join("data")).unwrap();
        fs::write(app_data.join("live").join("genonline_zerohour.exe"), b"exe").unwrap();
        fs::write(app_data.join("live").join("data").join("a@1.gpk"), b"pack").unwrap();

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
        assert!(moved.join("live").join("data").join("a@1.gpk").is_file());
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
        assert!(moved.join("live").join("genonline_zerohour.exe").is_file());
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_that_cannot_be_deleted_after_the_copy_leaves_the_new_one_installed() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        let retail = retail(dir.path(), "W3DZH.big");
        let app_data = paths.local_root().join("zerohour");
        fs::create_dir_all(app_data.join("live")).unwrap();
        fs::write(app_data.join("live").join("genonline_zerohour.exe"), b"exe").unwrap();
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
        assert!(moved.join("live").join("genonline_zerohour.exe").is_file());
        assert_eq!(
            installed_folder(&paths, Game::ZeroHour, &retail),
            Some(moved)
        );
    }

    #[test]
    fn a_game_folder_has_live_test_versions_and_custom() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("zerohour");
        assert_eq!(channel_folder(&root, Channel::Live), root.join("live"));
        assert_eq!(channel_folder(&root, Channel::Test), root.join("test"));
        assert_eq!(versions_dir(&root), root.join("versions"));
        assert_eq!(custom_dir(&root), root.join("custom"));
        assert_eq!(
            version_folder(&root, "genonline_zerohour", "2026.11.1"),
            root.join("versions").join("genonline_zerohour@2026.11.1")
        );
        assert_eq!(
            split_version_folder("community_patch@1.0.2"),
            Some(("community_patch", "1.0.2"))
        );
        assert_eq!(split_version_folder("a@b@c"), Some(("a@b", "c")));
        for bad in ["community_patch", "@1", "a@"] {
            assert_eq!(split_version_folder(bad), None, "{bad}");
        }
        prepare_game_folder(&root).unwrap();
        for folder in ["versions", "custom"] {
            assert!(root.join(folder).is_dir(), "{folder}");
        }
        for folder in ["live", "test"] {
            assert!(
                !root.join(folder).exists(),
                "{folder} is a junction made at its first install"
            );
        }
    }

    #[test]
    fn the_client_folder_follows_the_channel() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        let retail = retail(dir.path(), "W3DZH.big");
        let root = paths.local_root().join("zerohour");
        let exe = Game::ZeroHour.client_exe();
        assert_eq!(installed_folder(&paths, Game::ZeroHour, &retail), None);
        // An exe in the game folder itself is no client any more.
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(&exe), b"exe").unwrap();
        assert_eq!(installed_folder(&paths, Game::ZeroHour, &retail), None);
        fs::create_dir_all(root.join("test")).unwrap();
        fs::write(root.join("test").join(&exe), b"exe").unwrap();
        let find = |channel| installed_client_folder(&paths, Game::ZeroHour, &retail, channel);
        assert_eq!(find(Channel::Test), Some(root.join("test")));
        assert_eq!(find(Channel::Live), None);
        assert_eq!(
            installed_folder(&paths, Game::ZeroHour, &retail),
            Some(root.clone())
        );
        fs::create_dir_all(root.join("live")).unwrap();
        fs::write(root.join("live").join(&exe), b"exe").unwrap();
        assert_eq!(find(Channel::Live), Some(root.join("live")));
    }

    /// A game folder with one whole version, shown by the live channel.
    fn game_folder_with_a_live_junction(root: &Path) -> PathBuf {
        let name = crate::versions::client_folder_name(Game::ZeroHour, "r1");
        let version = root.join("versions").join(&name);
        fs::create_dir_all(version.join("data")).unwrap();
        fs::write(version.join("genonline_zerohour.exe"), b"exe").unwrap();
        fs::write(version.join("data").join("a.gpk"), b"pack").unwrap();
        crate::versions::Index {
            release: "r1".into(),
            sequence: 1,
            files: Vec::new(),
            replay: None,
        }
        .write(&version)
        .unwrap();
        crate::versions::point_channel(root, Game::ZeroHour, Channel::Live, &name).unwrap();
        version
    }

    #[test]
    fn a_move_points_the_channel_folders_at_the_versions_in_the_new_place() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        let retail = retail(dir.path(), "W3DZH.big");
        let app_data = paths.local_root().join("zerohour");
        game_folder_with_a_live_junction(&app_data);
        fs::create_dir_all(app_data.join("custom")).unwrap();
        fs::write(app_data.join("custom").join("mine.gpk"), b"mine").unwrap();
        let moved = move_game_folder(
            &paths,
            Game::ZeroHour,
            &retail,
            Location::InsideRetail,
            false,
        )
        .unwrap();
        assert_eq!(moved, retail.join("genonline"));
        assert!(!app_data.exists());
        // The junction names its folder by path, so it was made again in the new place.
        let live = moved.join("live");
        assert!(crate::junction::is_link(&live));
        let target = crate::junction::target(&live)
            .unwrap()
            .canonicalize()
            .unwrap();
        assert!(target.starts_with(moved.join("versions").canonicalize().unwrap()));
        assert_eq!(
            fs::read(live.join("genonline_zerohour.exe")).unwrap(),
            b"exe"
        );
        assert_eq!(
            fs::read(moved.join("custom").join("mine.gpk")).unwrap(),
            b"mine"
        );
        assert_eq!(
            installed_client_folder(&paths, Game::ZeroHour, &retail, Channel::Live),
            Some(moved.join("live"))
        );
    }

    #[test]
    fn the_cleanup_of_leftovers_does_not_enter_a_junction() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("zerohour");
        let version = game_folder_with_a_live_junction(&root);
        fs::write(version.join("half.gdl"), b"x").unwrap();
        // The leftover is reached once, in the version, not a second time through live.
        assert_eq!(remove_leftovers(&root), 1);
        assert!(!version.join("half.gdl").exists());
        assert!(root.join("live").join("genonline_zerohour.exe").is_file());
    }

    #[test]
    fn leftovers_are_removed_but_never_from_the_players_custom_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("zerohour");
        for folder in ["live", "versions/genonline_zerohour@1", "custom/mod~a"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        let leftovers = [
            "live/a.exe.old",
            "live/b.dll.gdl",
            "versions/genonline_zerohour@1/c.gdl",
        ];
        let theirs = ["custom/x.gdl", "custom/y.old", "custom/mod~a/z.gdl"];
        for file in leftovers.into_iter().chain(theirs) {
            fs::write(root.join(file), b"x").unwrap();
        }
        fs::write(root.join("live/keep.dll"), b"x").unwrap();
        assert_eq!(remove_leftovers(&root), 3);
        for file in leftovers {
            assert!(!root.join(file).exists(), "{file}");
        }
        for file in theirs.into_iter().chain(["live/keep.dll"]) {
            assert!(root.join(file).is_file(), "{file}");
        }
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
