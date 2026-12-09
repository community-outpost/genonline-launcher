//! Client versions, channel folders and the state of a game folder.
//!
//! A release installs into `versions\genonline_<game>@<release>\` as the full tree of its
//! manifest. The folders `live\` and `test\` are copies of one of those folders, made beside them
//! and renamed into place, so the game always starts from the same path. Windows records the
//! resolved path of a program, and its firewall keys a player's "Allow" on that path: through a
//! junction to the version, every update was a new program to it and asked again. A copy is never
//! a hard link either, so no exe file is one file in two folders a game starts from. A marker names
//! the version a change is pointing at, so a change that stopped is finished from `versions\` with
//! no network. The launcher keeps the versions the channels point at and the newest others, up to
//! [`KEPT`] in all.

use crate::{
    delivery::format::{FileEntry, Marker},
    game::detect::Game,
    game::layout,
    platform::fsutil,
    platform::junction,
    platform::log,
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
/// In a channel folder: the version it is a copy of.
pub const VIEW_FILE: &str = ".view.json";
/// How many client versions of a game are kept, counting the ones the channels point at.
pub const KEPT: usize = 3;

pub fn client_folder_name(game: Game, release: &str) -> String {
    layout::version_folder_name(&game.version_name(), release)
}

/// What a finished install of a version left in its folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    pub release: String,
    pub sequence: u64,
    pub files: Vec<FileEntry>,
    /// The replay identity of the release's manifest, so a kept version can play its replays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<crate::content::replays::ReplayIdentity>,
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

/// Puts a copy of `from` at `to`, through `<to>.gdl` and one rename, so a running or half written
/// file is never seen at `to`. A hard link would make one file of two versions, and Windows loads
/// a shared DLL under the path of the version that loaded it first, which Easy Anti-Cheat refuses.
pub fn place(from: &Path, to: &Path) -> io::Result<()> {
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
    Ok(())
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
/// with no network. It is beside the channel folders, because a change replaces a channel folder
/// whole.
pub fn pending_file(root: &Path, channel: Channel) -> PathBuf {
    root.join(format!(
        ".channel-{}.json",
        crate::delivery::format::channel_name(channel)
    ))
}

/// The version folder name a channel folder shows, `None` when it shows none. A copy says it in
/// its marker; a junction an older launcher made names its target.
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

/// Removes a channel folder or its temporary twin: a copy the launcher made with what is in it, a
/// junction an older launcher made as the link it is. Never what a junction points at.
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

/// Makes `<root>\<live or test>` a copy of the version folder `target_name` of `versions\`, made
/// under a temporary name and put in place of the old one, so a switch or an update leaves the old
/// folder in `versions\` as it was. The version must be whole, and the exe path of the channel is
/// the same before and after. A change in the channel folder lasts until the next change of it:
/// what belongs to the version (a plugin) goes into `versions\` and the channel is pointed again.
pub fn point_channel(
    root: &Path,
    game: Game,
    channel: Channel,
    target_name: &str,
) -> Result<(), ViewError> {
    point_channel_with(root, game, channel, target_name, &|| Ok(()))
}

/// Replaces a channel folder that an older launcher made as a junction to its version with a copy
/// of that version, so the game starts from the channel's own path. Returns whether there was one.
/// A junction's removal never touches the version it points at, so a game started from the
/// version keeps running.
pub fn copy_linked_view(root: &Path, game: Game, channel: Channel) -> Result<bool, ViewError> {
    if !junction::is_link(&layout::channel_folder(root, channel)) {
        return Ok(false);
    }
    match shown_version(root, channel) {
        Some(version) => point_channel(root, game, channel, &version).map(|()| true),
        None => Err(ViewError::VersionMissing(String::new())),
    }
}

/// [`point_channel`] with a step between the removal of the old folder and the rename of the new
/// one, which a test can fail to stand for a crash.
fn point_channel_with(
    root: &Path,
    _game: Game,
    channel: Channel,
    target_name: &str,
    after_removal: &dyn Fn() -> io::Result<()>,
) -> Result<(), ViewError> {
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
    remove_view(&view)?;
    after_removal()?;
    fs::rename(&staging, &view)?;
    fs::remove_file(pending_file(root, channel))?;
    log::info(
        "Layout",
        &format!("{} is a copy of {target_name}", view.display()),
    );
    Ok(())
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

/// The Easy Anti-Cheat folder of a client, beside its protected exe.
pub const ANTICHEAT_FOLDER: &str = "EasyAntiCheat";

/// Replaces the `EasyAntiCheat` folder of a channel folder with fresh copies of the files its
/// version lists there, as a player deleting the folder before a repair did. Only
/// `<root>\<channel>\EasyAntiCheat` is touched, and only when no link lies on the way to it. The old
/// folder is renamed aside first, so a file in use fails before anything changes, and it comes back
/// when a copy fails. Copies, never links: Easy Anti-Cheat refuses a DLL that is one file with
/// another version's. A version file that does not match its index is `VersionMissing`, which
/// needs the network.
pub fn restore_anticheat(root: &Path, channel: Channel) -> Result<(), ViewError> {
    let view = layout::channel_folder(root, channel);
    let folder = view.join(ANTICHEAT_FOLDER);
    if junction::is_link(&view) || fsutil::ensure_no_reparse_below(root, &folder).is_err() {
        return Err(io::Error::other(format!("{} holds a link", folder.display())).into());
    }
    let version =
        shown_version(root, channel).ok_or_else(|| ViewError::VersionMissing(String::new()))?;
    let source = layout::versions_dir(root).join(&version);
    let index = Index::read(&source).ok_or_else(|| ViewError::VersionMissing(version.clone()))?;
    let prefix = format!("{}/", ANTICHEAT_FOLDER.to_ascii_lowercase());
    let mut files = Vec::new();
    for entry in index.files.iter().filter(|entry| {
        entry
            .path
            .replace('\\', "/")
            .to_ascii_lowercase()
            .starts_with(&prefix)
    }) {
        let from = fsutil::resolve_below(&source, &entry.path)
            .map_err(|error| io::Error::other(format!("{}: {error}", entry.path)))?;
        let to = fsutil::resolve_below(&view, &entry.path)
            .map_err(|error| io::Error::other(format!("{}: {error}", entry.path)))?;
        if !crate::delivery::is_current(&from, entry) {
            return Err(ViewError::VersionMissing(version));
        }
        files.push((from, to));
    }
    if files.is_empty() {
        return Ok(());
    }
    let aside = view.join(format!("{ANTICHEAT_FOLDER}.old"));
    remove_view(&aside)?;
    let had = folder.exists();
    if had {
        fs::rename(&folder, &aside)?;
    }
    if let Err(error) = files.iter().try_for_each(|(from, to)| place(from, to)) {
        let _ = fs::remove_dir_all(&folder);
        if had {
            let _ = fs::rename(&aside, &folder);
        }
        return Err(error.into());
    }
    if let Err(error) = remove_view(&aside) {
        log::warning(
            "Anti-cheat",
            &format!("Could not remove {}: {error}", aside.display()),
        );
    }
    log::info(
        "Anti-cheat",
        &format!("Restored {} from {version}", folder.display()),
    );
    Ok(())
}

/// What a Repair would change in a channel folder, counted without changing anything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ViewChanges {
    /// Files of the version that are missing from the channel folder or differ there.
    pub replaced: usize,
    /// Files in the channel folder that its version does not hold, which a rebuild drops.
    pub removed: usize,
    /// Files of the version's `EasyAntiCheat` folder, which the anti-cheat repair copies again.
    pub anticheat: usize,
}

/// Compares a channel folder with the version it shows. `None` when it shows none.
pub fn view_changes(root: &Path, channel: Channel) -> Option<ViewChanges> {
    let view = layout::channel_folder(root, channel);
    let source = layout::versions_dir(root).join(shown_version(root, channel)?);
    let index = Index::read(&source)?;
    let prefix = format!("{}/", ANTICHEAT_FOLDER.to_ascii_lowercase());
    let mut changes = ViewChanges::default();
    for entry in &index.files {
        if entry
            .path
            .replace('\\', "/")
            .to_ascii_lowercase()
            .starts_with(&prefix)
        {
            changes.anticheat += 1;
        }
        let current = fsutil::resolve_below(&view, &entry.path)
            .is_ok_and(|to| crate::delivery::is_current(&to, entry));
        if !current {
            changes.replaced += 1;
        }
    }
    if !junction::is_link(&view) {
        changes.removed = count_extra(&view, &source, true);
    }
    Some(changes)
}

/// Files below `view` with no file of the same path below `source`, links neither followed nor counted.
fn count_extra(view: &Path, source: &Path, top: bool) -> usize {
    let Ok(entries) = fs::read_dir(view) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| {
            let name = entry.file_name();
            match entry.file_type() {
                Ok(kind) if kind.is_symlink() || (top && name == VIEW_FILE) => 0,
                Ok(kind) if kind.is_dir() && !junction::is_link(&entry.path()) => {
                    count_extra(&entry.path(), &source.join(&name), false)
                }
                Ok(kind) if kind.is_file() => usize::from(!source.join(&name).is_file()),
                _ => 0,
            }
        })
        .sum()
}

/// The files of the whole versions in `versions\` other than `except`, by hash, for an install
/// that links what it does not have to download. Each is `(path, size)`.
pub fn reusable_files(root: &Path, game: Game, except: &Path) -> HashMap<String, (PathBuf, u64)> {
    let mut by_hash = HashMap::new();
    // Newest first, so the newest copy of a file is the one copied.
    for version in list(root, game) {
        if version.folder == except {
            continue;
        }
        let Some(index) = Index::read(&version.folder) else {
            continue;
        };
        for file in index.files {
            if !crate::delivery::format::is_safe_path(&file.path) {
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
            executable: false,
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

    /// Overwrites the first bytes of a file in place, so every hard link of it shows the change.
    fn write_through(path: &Path, bytes: &[u8]) {
        let mut file = fs::OpenOptions::new().write(true).open(path).unwrap();
        std::io::Write::write_all(&mut file, bytes).unwrap();
    }

    #[test]
    fn a_channel_is_a_copy_of_its_version_at_its_own_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = version(root, "1", 1, &[(EXE, "exe1"), ("sub/a.dll", "dll1")]);
        assert!(!root.join("live").exists());
        point_channel(root, GAME, Channel::Live, &name("1")).unwrap();
        let live = root.join("live");
        // A real folder: Windows records the game's path as live\, which the firewall keeps.
        assert!(!junction::is_link(&live) && live.is_dir());
        assert_eq!(read(live.join(EXE)), "exe1");
        assert_eq!(read(live.join("sub").join("a.dll")), "dll1");
        assert!(
            !live.join(INDEX_FILE).exists(),
            "the index stays in versions"
        );
        assert_eq!(shown_version(root, Channel::Live), Some(name("1")));
        assert_eq!(view_state(root, GAME, Channel::Live), ViewState::Ready);
        assert!(!pending_file(root, Channel::Live).exists());
        assert!(!root.join("live.new").exists());
        // A copy, not a link: a write in it does not reach the version.
        write_through(&live.join("sub").join("a.dll"), b"DLL1");
        assert_eq!(read(folder.join("sub").join("a.dll")), "dll1");
        // The test folder is made when the test channel is first pointed.
        assert!(!root.join("test").exists());
        assert_eq!(view_state(root, GAME, Channel::Test), ViewState::Missing);
    }

    #[test]
    fn two_channels_on_one_version_have_a_copy_each() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = version(root, "1", 1, &[(EXE, "exe1")]);
        point_channel(root, GAME, Channel::Live, &name("1")).unwrap();
        point_channel(root, GAME, Channel::Test, &name("1")).unwrap();
        // No exe file is one file in two folders a game starts from.
        write_through(&root.join("live").join(EXE), b"EXE1");
        assert_eq!(read(root.join("test").join(EXE)), "exe1");
        assert_eq!(read(folder.join(EXE)), "exe1");
    }

    #[test]
    fn a_switch_replaces_the_copy_at_the_same_path_and_leaves_both_versions_whole() {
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
        // Replacing the copy left the versions as they were.
        assert_eq!(read(one.join(EXE)), "exe1");
        assert_eq!(read(one.join("old.dll")), "o");
        assert!(Index::read(&one).is_some() && Index::read(&two).is_some());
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
        let crashed = point_channel_with(root, GAME, Channel::Live, &name("2"), &|| {
            Err(io::Error::other("the power went"))
        });
        assert!(matches!(crashed, Err(ViewError::Io(_))));
        // The old copy is gone, the new one waits under its temporary name, the marker names the
        // version, and Play is not allowed.
        assert!(!root.join("live").exists());
        assert!(root.join("live.new").join(EXE).is_file());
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
        let crashed = point_channel_with(root, GAME, Channel::Test, &name("1"), &|| {
            Err(io::Error::other("stop"))
        });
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
            "the old copy still stands"
        );
    }

    /// The count a Repair shows matches what the rebuild of the channel folder changes.
    #[test]
    fn view_changes_count_what_a_rebuild_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(view_changes(root, Channel::Live), None);
        version(
            root,
            "1",
            1,
            &[
                (EXE, "exe1"),
                ("EasyAntiCheat/Settings.json", "settings1"),
                ("EasyAntiCheat/Certificates/base.cer", "cert1"),
            ],
        );
        point_channel(root, GAME, Channel::Live, &name("1")).unwrap();
        let live = root.join("live");
        assert_eq!(
            view_changes(root, Channel::Live),
            Some(ViewChanges {
                replaced: 0,
                removed: 0,
                anticheat: 2,
            })
        );
        fs::write(live.join(EXE), "patched").unwrap();
        fs::remove_file(live.join("EasyAntiCheat").join("Settings.json")).unwrap();
        fs::write(live.join("user.ini"), "mine").unwrap();
        fs::create_dir_all(live.join("extra")).unwrap();
        fs::write(live.join("extra").join("a.dll"), "a").unwrap();
        assert_eq!(
            view_changes(root, Channel::Live),
            Some(ViewChanges {
                replaced: 2,
                removed: 2,
                anticheat: 2,
            })
        );
        // Counting changes nothing.
        assert_eq!(read(live.join("user.ini")), "mine");
        assert_eq!(read(live.join(EXE)), "patched");
    }

    /// The anti-cheat repair puts the version's EasyAntiCheat files back as copies, drops stale
    /// ones, touches nothing else and refuses a damaged version.
    #[test]
    fn the_anticheat_folder_is_restored_from_its_version() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let one = version(
            root,
            "1",
            1,
            &[
                (EXE, "exe1"),
                ("EasyAntiCheat/Settings.json", "settings1"),
                ("EasyAntiCheat/Certificates/base.cer", "cert1"),
            ],
        );
        point_channel(root, GAME, Channel::Live, &name("1")).unwrap();
        let live = root.join("live");
        let eac = live.join(ANTICHEAT_FOLDER);
        fs::write(eac.join("Settings.json"), "stale").unwrap();
        fs::write(eac.join("stray.dll"), "stray").unwrap();
        fs::write(live.join("user.ini"), "mine").unwrap();
        // A link a version shares with the channel would carry the stale bytes back.
        fs::remove_file(eac.join("Certificates").join("base.cer")).unwrap();
        fs::hard_link(
            one.join("EasyAntiCheat")
                .join("Certificates")
                .join("base.cer"),
            eac.join("Certificates").join("base.cer"),
        )
        .unwrap();

        restore_anticheat(root, Channel::Live).unwrap();
        assert_eq!(read(eac.join("Settings.json")), "settings1");
        assert!(!eac.join("stray.dll").exists());
        assert!(!live.join("EasyAntiCheat.old").exists());
        assert_eq!(read(live.join("user.ini")), "mine");
        write_through(&eac.join("Certificates").join("base.cer"), b"X");
        assert_eq!(
            read(
                one.join("EasyAntiCheat")
                    .join("Certificates")
                    .join("base.cer")
            ),
            "cert1",
            "a copy, not a link"
        );

        // A deleted folder comes back.
        fs::remove_dir_all(&eac).unwrap();
        restore_anticheat(root, Channel::Live).unwrap();
        assert_eq!(read(eac.join("Settings.json")), "settings1");

        // A damaged version file needs the network, and the folder stays as it was.
        fs::write(one.join("EasyAntiCheat").join("Settings.json"), "bad").unwrap();
        fs::write(eac.join("Settings.json"), "kept").unwrap();
        assert!(matches!(
            restore_anticheat(root, Channel::Live),
            Err(ViewError::VersionMissing(missing)) if missing == name("1")
        ));
        assert_eq!(read(eac.join("Settings.json")), "kept");

        // A linked folder is refused, and what it points at is never touched.
        fs::write(one.join("EasyAntiCheat").join("Settings.json"), "settings1").unwrap();
        let outside = root.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("Settings.json"), "theirs").unwrap();
        fs::remove_dir_all(&eac).unwrap();
        junction::create(&eac, &outside).unwrap();
        assert!(restore_anticheat(root, Channel::Live).is_err());
        assert_eq!(read(outside.join("Settings.json")), "theirs");
        junction::remove(&eac).unwrap();

        // No version shown: nothing to restore from.
        assert!(matches!(
            restore_anticheat(root, Channel::Test),
            Err(ViewError::VersionMissing(_))
        ));
    }

    #[test]
    fn an_older_launchers_junction_becomes_a_copy_and_its_version_stays_whole() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let one = version(root, "1", 1, &[(EXE, "exe1"), ("sub/a.dll", "dll1")]);
        let live = root.join("live");
        if junction::create(&live, &one).is_err() {
            eprintln!("skipped: cannot create a directory junction here");
            return;
        }
        assert_eq!(shown_version(root, Channel::Live), Some(name("1")));
        assert!(copy_linked_view(root, GAME, Channel::Live).unwrap());
        assert!(!junction::is_link(&live) && live.is_dir());
        assert_eq!(read(live.join(EXE)), "exe1");
        assert_eq!(read(live.join("sub").join("a.dll")), "dll1");
        assert_eq!(shown_version(root, Channel::Live), Some(name("1")));
        // The removal of the link took nothing of the version.
        assert!(Index::read(&one).is_some());
        assert_eq!(read(one.join("sub").join("a.dll")), "dll1");
        // A copy, or no channel folder, has nothing to convert.
        assert!(!copy_linked_view(root, GAME, Channel::Live).unwrap());
        assert!(!copy_linked_view(root, GAME, Channel::Test).unwrap());
    }

    #[test]
    fn a_version_a_channel_points_at_is_never_pruned() {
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
        // A file dropped in the channel folder stays there until the next change of it.
        assert_eq!(read(root.join("live").join("dropped.txt")), "the player's");
        assert!(
            !root
                .join("versions")
                .join(name("r1"))
                .join("dropped.txt")
                .exists()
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
