//! Adopts the flat client folder of launcher 2026.11.1 into the version layout.
//!
//! 2026.11.1 installed a game's client straight into its game folder and named the release in
//! `<local root>\<game>.release.json`. This moves those client files into
//! `versions\genonline_<game>@<release>\`, points the channel folder at it, writes the install
//! state and removes the old marker last. Nothing is downloaded or deleted. Files that are not
//! the client's stay where they are. Every step can stop and be run again.

use crate::{
    delivery::format::{FileEntry, Marker},
    game::{
        detect::Game,
        layout,
        paths::AppPaths,
        plugin_folder,
        versions::{self, Index},
    },
    platform::{fsutil, log},
    settings::json::Channel,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// The folder of `versions\` the client files gather in before the version is whole.
const STAGING_SUFFIX: &str = ".adopt";

/// `<local root>\<game>.release.json`, the release 2026.11.1 installed.
pub fn old_marker_file(paths: &AppPaths, game: Game) -> PathBuf {
    paths
        .local_root()
        .join(format!("{}.release.json", game.machine_name()))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Adopted {
    /// No 2026.11.1 install of the game in this game folder.
    Nothing,
    /// The release, now in `versions\`, shown by the channel.
    Done { release: String, channel: Channel },
}

/// The names a game folder of the version layout uses, which are never client files.
fn is_layout_name(name: &str) -> bool {
    [
        layout::LIVE_FOLDER,
        layout::TEST_FOLDER,
        layout::VERSIONS_FOLDER,
        layout::CUSTOM_FOLDER,
    ]
    .iter()
    .any(|known| name.eq_ignore_ascii_case(known))
        || name.starts_with(".channel-")
        || name.ends_with(".new")
}

/// A download that never finished or an exe set aside: not part of the release.
fn is_leftover(name: &str) -> bool {
    Path::new(name).extension().is_some_and(|extension| {
        [layout::DOWNLOAD_SUFFIX, layout::REPLACED_SUFFIX]
            .iter()
            .any(|suffix| extension.eq_ignore_ascii_case(suffix))
    })
}

/// The files of `folder`, relative, with `/` between the parts, hashed as a release lists them.
fn file_entries(folder: &Path) -> io::Result<Vec<FileEntry>> {
    fn walk(root: &Path, folder: &Path, files: &mut Vec<FileEntry>) -> io::Result<()> {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                walk(root, &entry.path(), files)?;
            } else if kind.is_file() {
                let path = entry.path();
                let relative = path.strip_prefix(root).map_err(io::Error::other)?;
                files.push(FileEntry {
                    path: relative.to_string_lossy().replace('\\', "/"),
                    sha256: fsutil::sha256_file_hex_upper(&path)?.to_ascii_lowercase(),
                    size: entry.metadata()?.len(),
                    executable: false,
                });
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(folder, folder, &mut files)?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

/// The channel the 2026.11.1 client served: test, unless the launcher was on live while live
/// followed the new feed (`live-feed.json`), because until then only test installed the client.
pub fn adopted_channel(saved: Channel, live_follows_new_feed: bool) -> Channel {
    if saved == Channel::Live && live_follows_new_feed {
        Channel::Live
    } else {
        Channel::Test
    }
}

/// Adopts the 2026.11.1 client of `game` in `root` for `channel`. `marker_file` is the old
/// `<game>.release.json` and `state_file` the install state of the game. Never while the game runs.
pub fn adopt(
    root: &Path,
    game: Game,
    channel: Channel,
    marker_file: &Path,
    state_file: &Path,
) -> io::Result<Adopted> {
    let Some(marker) = fsutil::read_limited(marker_file, 4096)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Marker>(&bytes).ok())
    else {
        return Ok(Adopted::Nothing);
    };
    let name = versions::client_folder_name(game, &marker.release);
    let target = layout::versions_dir(root).join(&name);
    let staging = layout::versions_dir(root).join(format!("{name}{STAGING_SUFFIX}"));
    let flat = root.join(game.client_exe()).is_file();
    let started = staging.is_dir() || Index::read(&target).is_some();
    // A folder already in the version layout, or one with no client of 2026.11.1, is left alone.
    let shown = [Channel::Live, Channel::Test]
        .into_iter()
        .any(|channel| versions::shown_version(root, channel).is_some());
    if (!flat && !started) || (shown && !started) {
        return Ok(Adopted::Nothing);
    }
    log::info(
        "Layout",
        &format!(
            "Adopting {} release {} into {}",
            game.machine_name(),
            marker.release,
            target.display()
        ),
    );
    if Index::read(&target).is_none() {
        fs::create_dir_all(&staging)?;
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if is_layout_name(&file_name) || is_leftover(&file_name) {
                continue;
            }
            // A move on one volume: each entry is either still here or already there.
            fs::rename(entry.path(), staging.join(&file_name))?;
        }
        if !staging.join(game.client_exe()).is_file() {
            return Err(io::Error::other(format!(
                "{} has no {}",
                staging.display(),
                game.client_exe()
            )));
        }
        // 2026.11.1 updated in place, so a plugin folder can hold files of older releases that the game refuses.
        for removed in plugin_folder::prune_unlisted(&staging)? {
            log::info(
                "Layout",
                &format!(
                    "Removed {}, which its plugin no longer lists",
                    removed.display()
                ),
            );
        }
        Index {
            release: marker.release.clone(),
            sequence: marker.sequence,
            files: file_entries(&staging)?,
            replay: None,
        }
        .write(&staging)?;
        fs::rename(&staging, &target)?;
    }
    if versions::shown_version(root, channel).as_deref() != Some(name.as_str()) {
        versions::point_channel(root, game, channel, &name).map_err(io::Error::other)?;
    }
    let mut state = versions::State::read(state_file);
    if state.get(channel) != Some(&marker) {
        state.set(channel, marker.clone());
        state.write(state_file)?;
    }
    fs::remove_file(marker_file)?;
    Ok(Adopted::Done {
        release: marker.release,
        channel,
    })
}

/// Adopts the 2026.11.1 install of each game, in the AppData game folder and the one inside its
/// retail folder. `retail` gives a game's retail folder and `channel` the channel its client
/// served ([`adopted_channel`]). A failure is logged and leaves the old install for the next start.
pub fn adopt_all(
    paths: &AppPaths,
    retail: impl Fn(Game) -> Option<PathBuf>,
    channel: impl Fn(Game) -> Channel,
) -> Vec<(Game, Adopted)> {
    let mut done = Vec::new();
    for game in [Game::ZeroHour, Game::Generals] {
        let marker_file = old_marker_file(paths, game);
        if !marker_file.is_file() {
            continue;
        }
        let state_file = layout::install_state_file(paths, game);
        let retail_dir = retail(game).unwrap_or_default();
        for location in [layout::Location::AppData, layout::Location::InsideRetail] {
            if location == layout::Location::InsideRetail && retail_dir.as_os_str().is_empty() {
                continue;
            }
            let root = layout::game_folder(paths, game, location, &retail_dir);
            match adopt(&root, game, channel(game), &marker_file, &state_file) {
                Ok(Adopted::Nothing) => {}
                Ok(adopted) => {
                    log::info(
                        "Layout",
                        &format!("Adopted {adopted:?} in {}", root.display()),
                    );
                    done.push((game, adopted));
                    break;
                }
                Err(error) => {
                    log::error("Layout", "Could not adopt the 2026.11.1 install", &error);
                    break;
                }
            }
        }
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    const RELEASE: &str = "2026.11.0-rc.1-81-g5f01f8e8fb";

    /// A 2026.11.1 install of `game` in `root` and its marker in `local`.
    fn old_install(local: &Path, root: &Path, game: Game) -> PathBuf {
        write(&root.join(game.client_exe()), "exe");
        write(&root.join(game.protected_exe()), "protected");
        write(&root.join(r"EasyAntiCheat\Settings.json"), "{}");
        write(&root.join(r"data\genonline_zerohour@2026.11.0.gpk"), "pack");
        write(&root.join(r"plugins\genonline_eos\plugin.dll"), "dll");
        write(&root.join(r"custom\mine.big"), "player's own");
        write(&root.join("half.exe.gdl"), "unfinished");
        let marker = local.join(format!("{}.release.json", game.machine_name()));
        write(
            &marker,
            &format!(r#"{{"release":"{RELEASE}","sequence":2}}"#),
        );
        marker
    }

    fn assert_adopted(root: &Path, game: Game, marker: &Path, state: &Path) {
        let name = versions::client_folder_name(game, RELEASE);
        let version = layout::versions_dir(root).join(&name);
        let index = Index::read(&version).expect("a whole version");
        assert_eq!((index.release.as_str(), index.sequence), (RELEASE, 2));
        let paths: Vec<_> = index.files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&"EasyAntiCheat/Settings.json"), "{paths:?}");
        assert!(!paths.iter().any(|p| p.starts_with("custom")));
        // Test shows it, at the same exe path the game starts from.
        let test = layout::channel_folder(root, Channel::Test);
        assert_eq!(
            fs::read_to_string(test.join(game.client_exe())).unwrap(),
            "exe"
        );
        assert_eq!(
            versions::shown_version(root, Channel::Test).as_deref(),
            Some(name.as_str())
        );
        assert!(!layout::channel_folder(root, Channel::Live).exists());
        // Not the client's: left where they were. The client files are gone from the top.
        assert_eq!(
            fs::read_to_string(root.join(r"custom\mine.big")).unwrap(),
            "player's own"
        );
        assert!(root.join("half.exe.gdl").is_file());
        assert!(!root.join(game.client_exe()).exists());
        let saved = versions::State::read(state);
        assert_eq!(
            saved.test.as_ref().map(|m| m.release.as_str()),
            Some(RELEASE)
        );
        assert!(saved.live.is_none());
        assert!(!marker.exists(), "the old marker goes last");
    }

    #[test]
    fn a_flat_install_becomes_a_version_shown_by_its_channel() {
        let dir = tempfile::tempdir().unwrap();
        for game in [Game::ZeroHour, Game::Generals] {
            let root = dir.path().join(game.machine_name());
            let marker = old_install(dir.path(), &root, game);
            let state = dir
                .path()
                .join(format!("{}.install.json", game.machine_name()));
            assert_eq!(
                adopt(&root, game, Channel::Test, &marker, &state).unwrap(),
                Adopted::Done {
                    release: RELEASE.into(),
                    channel: Channel::Test
                }
            );
            assert_adopted(&root, game, &marker, &state);
            assert_eq!(
                adopt(&root, game, Channel::Test, &marker, &state).unwrap(),
                Adopted::Nothing
            );
            assert_adopted(&root, game, &marker, &state);
        }
    }

    #[test]
    fn plugin_files_an_older_release_left_behind_are_not_adopted() {
        let dir = tempfile::tempdir().unwrap();
        let game = Game::ZeroHour;
        let root = dir.path().join("zerohour");
        let marker = old_install(dir.path(), &root, game);
        write(
            &root.join(r"plugins\genonline_eos\plugin.manifest"),
            r#"{"files":[{"path":"plugin.dll"}]}"#,
        );
        write(
            &root.join(r"plugins\genonline_eos\old_helper.dll"),
            "older release",
        );
        let state = dir.path().join("zerohour.install.json");

        adopt(&root, game, Channel::Test, &marker, &state).unwrap();

        let version = layout::versions_dir(&root).join(versions::client_folder_name(game, RELEASE));
        let plugin = version.join(r"plugins\genonline_eos");
        assert!(plugin.join("plugin.dll").is_file());
        assert!(!plugin.join("old_helper.dll").exists());
        let index = Index::read(&version).unwrap();
        assert!(
            !index
                .files
                .iter()
                .any(|file| file.path.ends_with("old_helper.dll")),
            "the index lists only what the version holds"
        );
    }

    #[test]
    fn an_interrupted_adoption_finishes_on_the_next_run() {
        let dir = tempfile::tempdir().unwrap();
        let game = Game::ZeroHour;
        let root = dir.path().join("zerohour");
        let marker = old_install(dir.path(), &root, game);
        let state = dir.path().join("zerohour.install.json");
        // Stopped after moving some entries, the exe among them.
        let staging = layout::versions_dir(&root).join(format!(
            "{}{STAGING_SUFFIX}",
            versions::client_folder_name(game, RELEASE)
        ));
        fs::create_dir_all(&staging).unwrap();
        for moved in [game.client_exe(), "EasyAntiCheat".into()] {
            fs::rename(root.join(&moved), staging.join(&moved)).unwrap();
        }
        adopt(&root, game, Channel::Test, &marker, &state).unwrap();
        assert_adopted(&root, game, &marker, &state);

        // Stopped after the version was whole but before the channel and the state.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("zerohour");
        let marker = old_install(dir.path(), &root, game);
        let state = dir.path().join("zerohour.install.json");
        adopt(&root, game, Channel::Test, &marker, &state).unwrap();
        let test = layout::channel_folder(&root, Channel::Test);
        fs::remove_dir_all(&test).unwrap();
        fs::remove_file(&state).unwrap();
        write(
            &marker,
            &format!(r#"{{"release":"{RELEASE}","sequence":2}}"#),
        );
        adopt(&root, game, Channel::Test, &marker, &state).unwrap();
        assert_adopted(&root, game, &marker, &state);
    }

    #[test]
    fn a_folder_in_the_version_layout_or_without_a_marker_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let game = Game::ZeroHour;
        let root = dir.path().join("zerohour");
        let state = dir.path().join("zerohour.install.json");
        // No marker: nothing, even with a client at the top.
        write(&root.join(game.client_exe()), "exe");
        let marker = dir.path().join("zerohour.release.json");
        assert_eq!(
            adopt(&root, game, Channel::Test, &marker, &state).unwrap(),
            Adopted::Nothing
        );
        assert!(root.join(game.client_exe()).is_file());
        // The version layout with a shown channel: nothing, and its marker stays.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("zerohour");
        let version = layout::version_folder(&root, &game.version_name(), "2026.11.2");
        write(&version.join(game.client_exe()), "new");
        Index {
            release: "2026.11.2".into(),
            sequence: 3,
            files: Vec::new(),
            replay: None,
        }
        .write(&version)
        .unwrap();
        versions::point_channel(
            &root,
            game,
            Channel::Live,
            &format!("{}@2026.11.2", game.version_name()),
        )
        .unwrap();
        let marker = dir.path().join("zerohour.release.json");
        write(
            &marker,
            &format!(r#"{{"release":"{RELEASE}","sequence":2}}"#),
        );
        assert_eq!(
            adopt(&root, game, Channel::Test, &marker, &state).unwrap(),
            Adopted::Nothing
        );
        assert!(marker.is_file());
    }

    #[test]
    fn the_client_of_2026_11_1_served_test_unless_live_followed_the_new_feed() {
        assert_eq!(adopted_channel(Channel::Live, false), Channel::Test);
        assert_eq!(adopted_channel(Channel::Test, true), Channel::Test);
        assert_eq!(adopted_channel(Channel::Live, true), Channel::Live);
    }
}
