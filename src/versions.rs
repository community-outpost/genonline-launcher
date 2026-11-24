//! Client versions, channel folders and the state of a game folder (`docs/CLIENT_LAYOUT.md`).
//!
//! A release installs into `versions\genonline_<game>@<release>\` as the full tree of its
//! manifest. The folders `live\` and `test\` are junctions to one of those folders, so a switch or
//! an update only points the junction somewhere else, and no exe file is ever one file in two
//! folders a game starts from. A marker names the version a change is pointing at, so a change
//! that stopped is finished from `versions\` with no network. The launcher keeps the versions the
//! channels point at and the newest others, up to [`KEPT`] in all.

use crate::{
    delivery::{FileEntry, Marker},
    detect::Game,
    fsutil, junction, layout, log,
    settings::json::Channel,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fmt, fs, io,
    path::{Path, PathBuf},
};

/// Written last into a version folder: the release, its pointer sequence and its files. A folder
/// without it is not a whole version.
pub const INDEX_FILE: &str = ".release.json";
/// In a channel folder that is a copy: the version it shows.
pub const VIEW_FILE: &str = ".view.json";
/// How many client versions of a game are kept, counting the ones the channels point at.
pub const KEPT: usize = 3;

/// The folder name of the client version `release` of `game`.
pub fn client_folder_name(game: Game, release: &str) -> String {
    layout::version_folder_name(&game.version_name(), release)
}

/// What a finished install of a version left in its folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    pub release: String,
    /// The sequence of the pointer that named the release.
    pub sequence: u64,
    pub files: Vec<FileEntry>,
    /// The replay identity of the release's manifest, so a kept version can play its replays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<crate::replays::ReplayIdentity>,
}

impl Index {
    /// `None` when the folder has no index or it is not one.
    pub fn read(folder: &Path) -> Option<Self> {
        serde_json::from_slice(&fsutil::read_limited(&folder.join(INDEX_FILE), 4 << 20).ok()?).ok()
    }

    pub fn write(&self, folder: &Path) -> io::Result<()> {
        let json = serde_json::to_vec(self).map_err(io::Error::other)?;
        fsutil::atomic_write(&folder.join(INDEX_FILE), &json)
    }
}

/// A whole client version in `versions\`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub release: String,
    pub sequence: u64,
    pub folder: PathBuf,
}

/// The whole client versions of `game` in `versions\`, newest sequence first.
pub fn list(root: &Path, game: Game) -> Vec<Version> {
    let prefix = format!("{}{}", game.version_name(), layout::VERSION_SEPARATOR);
    let mut found: Vec<Version> = fs::read_dir(layout::versions_dir(root))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            entry.file_type().is_ok_and(|kind| kind.is_dir())
                && entry.file_name().to_string_lossy().starts_with(&prefix)
        })
        .filter_map(|entry| {
            let index = Index::read(&entry.path())?;
            Some(Version {
                release: index.release,
                sequence: index.sequence,
                folder: entry.path(),
            })
        })
        .collect();
    found.sort_by(|a, b| {
        b.sequence
            .cmp(&a.sequence)
            .then_with(|| b.release.cmp(&a.release))
    });
    found
}

/// The release each channel of a game points at. Sequences are only compared within a channel, so
/// a channel switched to a pointer with a lower number than the other channel's is fine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub live: Option<Marker>,
    #[serde(default)]
    pub test: Option<Marker>,
}

impl State {
    /// A missing or unreadable file is the empty state.
    pub fn read(path: &Path) -> Self {
        fsutil::read_limited(path, 4096)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn write(&self, path: &Path) -> io::Result<()> {
        let json = serde_json::to_vec(self).map_err(io::Error::other)?;
        fsutil::atomic_write(path, &json)
    }

    pub fn get(&self, channel: Channel) -> Option<&Marker> {
        match channel {
            Channel::Live => self.live.as_ref(),
            Channel::Test => self.test.as_ref(),
        }
    }

    pub fn set(&mut self, channel: Channel, marker: Marker) {
        match channel {
            Channel::Live => self.live = Some(marker),
            Channel::Test => self.test = Some(marker),
        }
    }

    /// The lowest pointer sequence an install of `channel` accepts.
    pub fn floor(&self, channel: Channel) -> u64 {
        self.get(channel).map_or(0, |marker| marker.sequence)
    }
}

/// Hard links `from` at `to`, and copies where the volume cannot link. `to` must not exist.
/// Returns whether it linked.
pub fn link_or_copy(from: &Path, to: &Path) -> io::Result<bool> {
    link_or_copy_with(from, to, |from, to| fs::hard_link(from, to))
}

fn link_or_copy_with(
    from: &Path,
    to: &Path,
    link: impl Fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<bool> {
    match link(from, to) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
        Err(_) => fs::copy(from, to).map(|_| false),
    }
}

/// Puts `from` at `to` as a link or a copy, through `<to>.gdl` and one rename, so a running or
/// half written file is never seen at `to`. Returns whether it linked.
pub fn place(from: &Path, to: &Path) -> io::Result<bool> {
    place_with(from, to, |from, to| fs::hard_link(from, to))
}

fn place_with(
    from: &Path,
    to: &Path,
    link: impl Fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<bool> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    let partial = layout::download_path(to);
    let _ = fs::remove_file(&partial);
    let linked = link_or_copy_with(from, &partial, link)?;
    if let Err(error) = layout::commit_download(to) {
        let _ = fs::remove_file(&partial);
        return Err(error);
    }
    Ok(linked)
}

/// Puts a copy of `from` at `to`, through `<to>.gdl` and one rename. Returns false, the file is
/// never a link. The client exe is placed this way between version folders: no exe file is one
/// file in two folders.
pub fn place_copy(from: &Path, to: &Path) -> io::Result<bool> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    let partial = layout::download_path(to);
    let _ = fs::remove_file(&partial);
    fs::copy(from, &partial)?;
    if let Err(error) = layout::commit_download(to) {
        let _ = fs::remove_file(&partial);
        return Err(error);
    }
    Ok(false)
}

#[derive(Debug)]
pub enum ViewError {
    /// The version the view should show is not a whole folder in `versions\`: it needs the network.
    VersionMissing(String),
    Io(io::Error),
}

impl fmt::Display for ViewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::VersionMissing(name) => write!(f, "The version {name} is not in the game folder"),
            Self::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ViewError {}

impl From<io::Error> for ViewError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// What a channel folder holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewState {
    /// No client exe: nothing is installed for the channel.
    Missing,
    /// An update was linking a version and did not finish.
    Interrupted,
    /// The client exe is there and no update is pending.
    Ready,
}

#[derive(Serialize, Deserialize)]
struct Pending {
    /// The version folder the channel is being pointed at.
    target: String,
}

/// What a channel folder that is a copy says about itself, since it has no target to read.
#[derive(Serialize, Deserialize)]
struct ViewMarker {
    version: String,
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fsutil::read_limited(path, 4096).ok()?).ok()
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    fsutil::atomic_write(path, &serde_json::to_vec(value).map_err(io::Error::other)?)
}

/// `<game folder>\.channel-<live|test>.json`: present from the start of a change of the channel
/// folder to its end. It names the version, so a stop in between is finished from `versions\`
/// with no network. It is beside the channel folders, because a channel folder is a junction and
/// its folder is a version.
pub fn pending_file(root: &Path, channel: Channel) -> PathBuf {
    root.join(format!(
        ".channel-{}.json",
        crate::delivery::channel_name(channel)
    ))
}

/// The version folder name a channel folder shows, `None` when it shows none. A junction names
/// its target, a copy says it in its marker.
pub fn shown_version(root: &Path, channel: Channel) -> Option<String> {
    let view = layout::channel_folder(root, channel);
    if let Some(target) = junction::target(&view) {
        return target
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
    }
    read_json::<ViewMarker>(&view.join(VIEW_FILE)).map(|marker| marker.version)
}

/// Whether the channel folder is whole, interrupted or empty.
pub fn view_state(root: &Path, game: Game, channel: Channel) -> ViewState {
    if pending_file(root, channel).is_file() {
        ViewState::Interrupted
    } else if layout::channel_folder(root, channel)
        .join(game.client_exe())
        .is_file()
    {
        ViewState::Ready
    } else {
        ViewState::Missing
    }
}

/// How a channel folder shows its version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// A junction to the version folder.
    Junction,
    /// A copy of the version, where the volume has no junctions (FAT32, exFAT, many network shares).
    Copy,
}

/// Removes a channel folder or its temporary twin: a junction as the link it is, a plain folder
/// (a copy the launcher made) with what is in it. Never what a junction points at.
fn remove_view(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(_) if junction::is_link(path) => junction::remove(path),
        Ok(_) => fs::remove_dir_all(path),
    }
}

/// Copies a whole version into `to`, without its index, its leftovers and any link.
fn copy_version(from: &Path, to: &Path, top: bool) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind = entry.file_type()?;
        let leftover = Path::new(&name).extension().is_some_and(|extension| {
            [layout::DOWNLOAD_SUFFIX, layout::REPLACED_SUFFIX]
                .iter()
                .any(|suffix| extension.eq_ignore_ascii_case(suffix))
        });
        if kind.is_symlink() || leftover || (top && name == INDEX_FILE) {
            continue;
        }
        if kind.is_dir() {
            copy_version(&entry.path(), &to.join(&name), false)?;
        } else {
            fs::copy(entry.path(), to.join(&name))?;
        }
    }
    Ok(())
}

/// Makes `<root>\<live or test>` show the version folder `target_name` of `versions\`: a
/// junction to it, made under a temporary name and put in place of the old one, so a switch or an
/// update leaves the old folder in `versions\` as it was. Where the volume has no junctions the
/// version is copied instead, and that is logged. The version must be whole, and the exe path of
/// the channel is the same before and after.
pub fn point_channel(
    root: &Path,
    game: Game,
    channel: Channel,
    target_name: &str,
) -> Result<Mode, ViewError> {
    point_channel_with(root, game, channel, target_name, &junction::create, &|| {
        Ok(())
    })
}

/// [`point_channel`] with the junction maker and a step between the removal of the old folder and
/// the rename of the new one, which a test can fail to stand for a crash.
fn point_channel_with(
    root: &Path,
    _game: Game,
    channel: Channel,
    target_name: &str,
    make_junction: &dyn Fn(&Path, &Path) -> io::Result<()>, // (link, target)
    after_removal: &dyn Fn() -> io::Result<()>,
) -> Result<Mode, ViewError> {
    let target = layout::versions_dir(root).join(target_name);
    if Index::read(&target).is_none() {
        return Err(ViewError::VersionMissing(target_name.to_owned()));
    }
    write_json(
        &pending_file(root, channel),
        &Pending {
            target: target_name.to_owned(),
        },
    )?;
    let view = layout::channel_folder(root, channel);
    let staging = view.with_file_name(format!(
        "{}.new",
        view.file_name().unwrap_or_default().to_string_lossy()
    ));
    remove_view(&staging)?;
    let mode = match make_junction(&staging, &target) {
        Ok(()) => Mode::Junction,
        Err(error) => {
            log::warning(
                "Layout",
                &format!(
                    "{} cannot be a junction ({error}), so the version is copied there",
                    view.display()
                ),
            );
            remove_view(&staging)?;
            let copied = copy_version(&target, &staging, true).and_then(|()| {
                write_json(
                    &staging.join(VIEW_FILE),
                    &ViewMarker {
                        version: target_name.to_owned(),
                    },
                )
            });
            if let Err(error) = copied {
                let _ = remove_view(&staging);
                return Err(error.into());
            }
            Mode::Copy
        }
    };
    remove_view(&view)?;
    after_removal()?;
    fs::rename(&staging, &view)?;
    fs::remove_file(pending_file(root, channel))?;
    Ok(mode)
}

/// Finishes the change a channel folder was left in, from `versions\` and with no network.
/// Returns whether there was one.
pub fn repair_view(root: &Path, game: Game, channel: Channel) -> Result<bool, ViewError> {
    let pending = pending_file(root, channel);
    if !pending.is_file() {
        return Ok(false);
    }
    // A marker that cannot be read is a change that stopped while it wrote it.
    let target = read_json::<Pending>(&pending)
        .map(|pending| pending.target)
        .or_else(|| shown_version(root, channel));
    match target {
        Some(target) => point_channel(root, game, channel, &target).map(|_| true),
        None => Err(ViewError::VersionMissing(String::new())),
    }
}

/// The files of the whole versions in `versions\` other than `except`, by hash, for an install
/// that links what it does not have to download. Each is `(path, size)`.
pub fn reusable_files(root: &Path, game: Game, except: &Path) -> HashMap<String, (PathBuf, u64)> {
    let mut by_hash = HashMap::new();
    // Newest first, so the newest copy of a file is the one linked.
    for version in list(root, game) {
        if version.folder == except {
            continue;
        }
        let Some(index) = Index::read(&version.folder) else {
            continue;
        };
        for file in index.files {
            if !crate::delivery::is_safe_path(&file.path) {
                continue;
            }
            by_hash
                .entry(file.sha256.to_ascii_lowercase())
                .or_insert_with(|| (version.folder.join(&file.path), file.size));
        }
    }
    by_hash
}

/// Removes the client versions that are not kept: the ones a channel points at, shows or is
/// linking stay, and so do the newest others up to [`KEPT`] in all. A folder that is no whole
/// version goes too. Returns the folder names removed. Never while the game runs.
pub fn prune(root: &Path, game: Game, state: &State) -> io::Result<Vec<String>> {
    let mut pinned: HashSet<String> = HashSet::new();
    for channel in [Channel::Live, Channel::Test] {
        if let Some(marker) = state.get(channel) {
            pinned.insert(client_folder_name(game, &marker.release));
        }
        pinned.extend(shown_version(root, channel));
        pinned.extend(
            read_json::<Pending>(&pending_file(root, channel)).map(|pending| pending.target),
        );
    }
    let prefix = format!("{}{}", game.version_name(), layout::VERSION_SEPARATOR);
    let name_of = |version: &Version| {
        version
            .folder
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let whole = list(root, game);
    let pinned_whole = whole
        .iter()
        .filter(|version| pinned.contains(&name_of(version)))
        .count();
    let mut room = KEPT.saturating_sub(pinned_whole);
    let mut keep = pinned.clone();
    for version in &whole {
        let name = name_of(version);
        if !pinned.contains(&name) && room > 0 {
            room -= 1;
            keep.insert(name);
        }
    }
    let mut removed = Vec::new();
    for entry in fs::read_dir(layout::versions_dir(root))?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(&prefix)
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && !keep.contains(&name)
            && fs::remove_dir_all(entry.path()).is_ok()
        {
            removed.push(name);
        }
    }
    removed.sort();
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAME: Game = Game::ZeroHour;

    fn entry(path: &str, content: &str) -> FileEntry {
        FileEntry {
            path: path.to_owned(),
            sha256: fsutil::sha256_hex_upper(content.as_bytes()),
            size: content.len() as u64,
        }
    }

    /// A whole version with the given files, as an install leaves it.
    fn version(root: &Path, release: &str, sequence: u64, files: &[(&str, &str)]) -> PathBuf {
        let folder = root
            .join("versions")
            .join(client_folder_name(GAME, release));
        for (path, content) in files {
            let file = folder.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }
        Index {
            release: release.to_owned(),
            sequence,
            files: files
                .iter()
                .map(|(path, content)| entry(path, content))
                .collect(),
            replay: None,
        }
        .write(&folder)
        .unwrap();
        folder
    }

    fn name(release: &str) -> String {
        client_folder_name(GAME, release)
    }

    fn read(path: PathBuf) -> String {
        fs::read_to_string(path).unwrap()
    }

    const EXE: &str = "genonline_zerohour.exe";

    #[test]
    fn a_volume_that_cannot_link_gets_copies() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from.bin");
        fs::write(&from, "data").unwrap();
        let no_links = |_: &Path, _: &Path| Err(io::Error::other("no hard links here"));
        let to = dir.path().join("sub").join("to.bin");
        assert!(!place_with(&from, &to, no_links).unwrap());
        assert_eq!(read(to.clone()), "data");
        // A copy is its own file.
        fs::write(&from, "changed").unwrap();
        assert_eq!(read(to), "data");
        // Where it links, it says so.
        let linked = dir.path().join("linked.bin");
        assert!(place(&from, &linked).unwrap());
    }

    /// Overwrites the first bytes of a file in place, so every hard link of it shows the change.
    fn write_through(path: &Path, bytes: &[u8]) {
        let mut file = fs::OpenOptions::new().write(true).open(path).unwrap();
        std::io::Write::write_all(&mut file, bytes).unwrap();
    }

    #[test]
    fn a_channel_is_a_junction_to_its_version() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = version(root, "1", 1, &[(EXE, "exe1"), ("sub/a.dll", "dll1")]);
        assert!(!root.join("live").exists());
        assert_eq!(
            point_channel(root, GAME, Channel::Live, &name("1")).unwrap(),
            Mode::Junction
        );
        let live = root.join("live");
        assert!(junction::is_link(&live));
        assert_eq!(read(live.join(EXE)), "exe1");
        assert_eq!(read(live.join("sub").join("a.dll")), "dll1");
        assert_eq!(shown_version(root, Channel::Live), Some(name("1")));
        assert_eq!(view_state(root, GAME, Channel::Live), ViewState::Ready);
        assert!(!pending_file(root, Channel::Live).exists());
        assert!(!root.join("live.new").exists());
        // The folder is the version: a write through one is a write in the other.
        write_through(&live.join("sub").join("a.dll"), b"DLL1");
        assert_eq!(read(folder.join("sub").join("a.dll")), "DLL1");
        // The test folder is made when the test channel is first pointed.
        assert!(!root.join("test").exists());
        assert_eq!(view_state(root, GAME, Channel::Test), ViewState::Missing);
    }

    #[test]
    fn two_channels_on_one_version_see_one_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = version(root, "1", 1, &[(EXE, "exe1")]);
        point_channel(root, GAME, Channel::Live, &name("1")).unwrap();
        point_channel(root, GAME, Channel::Test, &name("1")).unwrap();
        // Both are junctions to the folder, so no exe file is shared by two folders: there is
        // one folder, and Windows reports its real path for both.
        for channel in ["live", "test"] {
            assert_eq!(
                junction::target(&root.join(channel))
                    .unwrap()
                    .canonicalize()
                    .unwrap(),
                folder.canonicalize().unwrap()
            );
        }
        write_through(&root.join("live").join(EXE), b"EXE1");
        assert_eq!(read(root.join("test").join(EXE)), "EXE1");
    }

    #[test]
    fn a_switch_retargets_the_junction_and_leaves_both_versions_whole() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let one = version(root, "1", 1, &[(EXE, "exe1"), ("old.dll", "o")]);
        let two = version(root, "2", 2, &[(EXE, "exe2"), ("new.dll", "n")]);
        point_channel(root, GAME, Channel::Live, &name("1")).unwrap();
        point_channel(root, GAME, Channel::Live, &name("2")).unwrap();
        let live = root.join("live");
        assert_eq!(read(live.join(EXE)), "exe2");
        assert!(live.join("new.dll").is_file() && !live.join("old.dll").exists());
        assert_eq!(shown_version(root, Channel::Live), Some(name("2")));
        // Replacing the junction removed the link and nothing of what it pointed at.
        assert_eq!(read(one.join(EXE)), "exe1");
        assert_eq!(read(one.join("old.dll")), "o");
        assert!(Index::read(&one).is_some() && Index::read(&two).is_some());
        // The same version again is fine, and a switch back too.
        point_channel(root, GAME, Channel::Live, &name("2")).unwrap();
        point_channel(root, GAME, Channel::Live, &name("1")).unwrap();
        assert_eq!(read(live.join(EXE)), "exe1");
        assert_eq!(read(two.join(EXE)), "exe2");
    }

    #[test]
    fn a_crash_between_the_removal_and_the_rename_is_finished_without_the_network() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let one = version(root, "1", 1, &[(EXE, "exe1")]);
        version(root, "2", 2, &[(EXE, "exe2")]);
        point_channel(root, GAME, Channel::Live, &name("1")).unwrap();
        let crashed = point_channel_with(
            root,
            GAME,
            Channel::Live,
            &name("2"),
            &junction::create,
            &|| Err(io::Error::other("the power went")),
        );
        assert!(matches!(crashed, Err(ViewError::Io(_))));
        // The old junction is gone, the new one waits under its temporary name, the marker names
        // the version, and Play is not allowed.
        assert!(!root.join("live").exists());
        assert!(junction::is_link(&root.join("live.new")));
        assert_eq!(
            view_state(root, GAME, Channel::Live),
            ViewState::Interrupted
        );
        // The repair needs the folders on disk and nothing else.
        assert!(repair_view(root, GAME, Channel::Live).unwrap());
        assert_eq!(view_state(root, GAME, Channel::Live), ViewState::Ready);
        assert_eq!(read(root.join("live").join(EXE)), "exe2");
        assert!(!root.join("live.new").exists());
        assert_eq!(read(one.join(EXE)), "exe1", "the old version is whole");
        assert!(
            !repair_view(root, GAME, Channel::Live).unwrap(),
            "nothing left to do"
        );
    }

    #[test]
    fn a_first_install_that_stopped_before_the_rename_is_finished_too() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        version(root, "1", 1, &[(EXE, "exe1")]);
        let crashed = point_channel_with(
            root,
            GAME,
            Channel::Test,
            &name("1"),
            &junction::create,
            &|| Err(io::Error::other("stop")),
        );
        assert!(crashed.is_err());
        assert_eq!(
            view_state(root, GAME, Channel::Test),
            ViewState::Interrupted
        );
        assert!(repair_view(root, GAME, Channel::Test).unwrap());
        assert_eq!(read(root.join("test").join(EXE)), "exe1");
    }

    #[test]
    fn a_repair_without_its_version_asks_for_the_network() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        version(root, "1", 1, &[(EXE, "exe1")]);
        point_channel(root, GAME, Channel::Live, &name("1")).unwrap();
        write_json(
            &pending_file(root, Channel::Live),
            &Pending { target: name("2") },
        )
        .unwrap();
        assert!(matches!(
            repair_view(root, GAME, Channel::Live),
            Err(ViewError::VersionMissing(missing)) if missing == name("2")
        ));
        // A folder without its index is no whole version.
        let half = version(root, "2", 2, &[(EXE, "exe2")]);
        fs::remove_file(half.join(INDEX_FILE)).unwrap();
        assert!(repair_view(root, GAME, Channel::Live).is_err());
        assert_eq!(
            read(root.join("live").join(EXE)),
            "exe1",
            "the old junction still stands"
        );
    }

    #[test]
    fn where_junctions_fail_the_version_is_copied_and_a_later_switch_uses_a_junction() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let one = version(root, "1", 1, &[(EXE, "exe1"), ("sub/a.dll", "dll1")]);
        version(root, "2", 2, &[(EXE, "exe2")]);
        let no_junctions = |_: &Path, _: &Path| Err(io::Error::other("not an NTFS volume"));
        let mode = point_channel_with(
            root,
            GAME,
            Channel::Live,
            &name("1"),
            &no_junctions,
            &|| Ok(()),
        )
        .unwrap();
        assert_eq!(mode, Mode::Copy);
        let live = root.join("live");
        assert!(!junction::is_link(&live) && live.is_dir());
        assert_eq!(read(live.join(EXE)), "exe1");
        assert_eq!(read(live.join("sub").join("a.dll")), "dll1");
        assert!(
            !live.join(INDEX_FILE).exists(),
            "the index stays in versions"
        );
        assert_eq!(shown_version(root, Channel::Live), Some(name("1")));
        assert_eq!(view_state(root, GAME, Channel::Live), ViewState::Ready);
        // It is a copy: a write in it does not reach the version.
        write_through(&live.join(EXE), b"EXEX");
        assert_eq!(read(one.join(EXE)), "exe1");
        // The next switch removes the copy and makes a junction.
        assert_eq!(
            point_channel(root, GAME, Channel::Live, &name("2")).unwrap(),
            Mode::Junction
        );
        assert!(junction::is_link(&live));
        assert_eq!(read(live.join(EXE)), "exe2");
        assert_eq!(read(one.join(EXE)), "exe1");
    }

    #[test]
    fn a_version_a_channel_points_at_is_never_pruned_and_keeps_what_was_dropped_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for n in 1..=6u64 {
            version(root, &format!("r{n}"), n, &[(EXE, &format!("exe{n}"))]);
        }
        // Live shows the oldest version, whatever the state file says (it is empty here).
        point_channel(root, GAME, Channel::Live, &name("r1")).unwrap();
        fs::write(root.join("live").join("dropped.txt"), "the player's").unwrap();
        let removed = prune(root, GAME, &State::default()).unwrap();
        assert_eq!(removed, [name("r2"), name("r3"), name("r4")]);
        let left: Vec<String> = list(root, GAME).into_iter().map(|v| v.release).collect();
        assert_eq!(left, ["r6", "r5", "r1"]);
        assert_eq!(read(root.join("live").join("dropped.txt")), "the player's");
        assert_eq!(
            read(root.join("versions").join(name("r1")).join("dropped.txt")),
            "the player's"
        );
        assert_eq!(read(root.join("live").join(EXE)), "exe1");
        // A version that a stopped change was pointing at stays too.
        write_json(
            &pending_file(root, Channel::Test),
            &Pending { target: name("r5") },
        )
        .unwrap();
        let mut state = State::default();
        state.set(
            Channel::Live,
            Marker {
                release: "r6".into(),
                sequence: 6,
            },
        );
        assert!(prune(root, GAME, &state).unwrap().is_empty());
    }

    #[test]
    fn the_pointers_of_the_two_channels_count_apart() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("zerohour.install.json");
        assert_eq!(State::read(&file), State::default());
        let mut state = State::default();
        state.set(
            Channel::Test,
            Marker {
                release: "t81".into(),
                sequence: 81,
            },
        );
        state.set(
            Channel::Live,
            Marker {
                release: "l10".into(),
                sequence: 10,
            },
        );
        state.write(&file).unwrap();
        let read = State::read(&file);
        assert_eq!(read, state);
        // A switch to the channel with the lower number is not held to the other's number.
        assert_eq!(read.floor(Channel::Live), 10);
        assert_eq!(read.floor(Channel::Test), 81);
        assert_eq!(State::default().floor(Channel::Live), 0);
        fs::write(&file, "not json").unwrap();
        assert_eq!(State::read(&file), State::default());
    }

    #[test]
    fn at_most_three_versions_stay_and_the_pointed_ones_always_do() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for n in 1..=6u64 {
            version(root, &format!("r{n}"), n, &[(EXE, &format!("exe{n}"))]);
        }
        let mut state = State::default();
        // Live is on an old version, test on the newest: those two and one more stay.
        state.set(
            Channel::Live,
            Marker {
                release: "r2".into(),
                sequence: 2,
            },
        );
        state.set(
            Channel::Test,
            Marker {
                release: "r6".into(),
                sequence: 6,
            },
        );
        point_channel(root, GAME, Channel::Live, &name("r2")).unwrap();
        point_channel(root, GAME, Channel::Test, &name("r6")).unwrap();
        let removed = prune(root, GAME, &state).unwrap();
        assert_eq!(removed, [name("r1"), name("r3"), name("r4")]);
        let left: Vec<String> = list(root, GAME).into_iter().map(|v| v.release).collect();
        assert_eq!(left, ["r6", "r5", "r2"]);
        // Nothing more to do.
        assert!(prune(root, GAME, &state).unwrap().is_empty());
    }

    #[test]
    fn a_version_a_view_still_shows_or_links_is_not_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for n in 1..=5u64 {
            version(root, &format!("r{n}"), n, &[(EXE, &format!("exe{n}"))]);
        }
        // The view shows r1 while the state already points at r5 (an update that stopped).
        point_channel(root, GAME, Channel::Live, &name("r1")).unwrap();
        let mut state = State::default();
        state.set(
            Channel::Live,
            Marker {
                release: "r5".into(),
                sequence: 5,
            },
        );
        let removed = prune(root, GAME, &state).unwrap();
        assert_eq!(removed, [name("r2"), name("r3")]);
        let left: Vec<String> = list(root, GAME).into_iter().map(|v| v.release).collect();
        assert_eq!(left, ["r5", "r4", "r1"]);
    }

    #[test]
    fn pruning_leaves_data_packs_and_the_players_folder_alone_and_drops_half_made_versions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        version(root, "r1", 1, &[(EXE, "e")]);
        let half = root.join("versions").join(name("r0"));
        fs::create_dir_all(&half).unwrap();
        fs::write(half.join(EXE), "partial").unwrap();
        let pack = root.join("versions").join("community_patch@1.0.2");
        fs::create_dir_all(&pack).unwrap();
        fs::write(pack.join("community_patch.gpk"), "pack").unwrap();
        fs::create_dir_all(root.join("custom")).unwrap();
        fs::write(root.join("custom").join("mine.gpk"), "mine").unwrap();
        assert_eq!(prune(root, GAME, &State::default()).unwrap(), [name("r0")]);
        assert!(pack.join("community_patch.gpk").is_file());
        assert!(root.join("custom").join("mine.gpk").is_file());
    }

    #[test]
    fn a_file_that_a_kept_version_has_is_found_by_its_hash() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        version(root, "1", 1, &[(EXE, "exe1"), ("a.dll", "shared")]);
        let two = version(root, "2", 2, &[(EXE, "exe2"), ("a.dll", "shared")]);
        let files = reusable_files(root, GAME, &two);
        let hash = fsutil::sha256_hex_upper(b"shared").to_ascii_lowercase();
        let (path, size) = files.get(&hash).unwrap();
        assert_eq!(*size, 6);
        assert!(path.starts_with(root.join("versions").join(name("1"))));
        assert!(!files.contains_key(&fsutil::sha256_hex_upper(b"exe2").to_ascii_lowercase()));
    }
}
