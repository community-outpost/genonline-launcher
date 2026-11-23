//! Client versions, channel views and the state of a game folder (`docs/CLIENT_LAYOUT.md`).
//!
//! A release installs into `versions\genonline_<game>@<release>\` as the full tree of its
//! manifest. The folders `live\` and `test\` are views: each file in them is a hard link to the
//! file of one version, and the client exe is linked last. A marker names the version an update is
//! linking, so an interrupted update is finished from `versions\` with no network. The launcher
//! keeps the versions the channels point at and the newest others, up to [`KEPT`] in all.

use crate::{
    delivery::{FileEntry, Marker},
    detect::Game,
    fsutil, layout,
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
/// In a channel folder: the version it shows.
pub const VIEW_FILE: &str = ".view.json";
/// In a channel folder while an update links a version into it.
pub const SYNC_FILE: &str = ".view-update.json";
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
/// never a link.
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

/// The two files hold the same bytes.
fn same_bytes(a: &Path, b: &Path) -> bool {
    fs::metadata(a)
        .and_then(|a| fs::metadata(b).map(|b| a.len() == b.len()))
        .unwrap_or(false)
        && matches!(
            (fsutil::sha256_file_hex_upper(a), fsutil::sha256_file_hex_upper(b)),
            (Ok(a), Ok(b)) if a == b
        )
}

/// The files below `root` as `/` separated relative paths, sorted. The bookkeeping files, the
/// partial downloads and the replaced exes are left out, and so is anything that is not a plain
/// file or folder.
pub fn files_below(root: &Path) -> io::Result<Vec<String>> {
    fn walk(folder: &Path, prefix: &str, out: &mut Vec<String>) -> io::Result<()> {
        for entry in fs::read_dir(folder)?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                walk(&entry.path(), &relative, out)?;
            } else if prefix.is_empty()
                && [INDEX_FILE, VIEW_FILE, SYNC_FILE].contains(&name.as_str())
            {
                continue;
            } else if let Some(extension) = Path::new(&name).extension()
                && [layout::DOWNLOAD_SUFFIX, layout::REPLACED_SUFFIX]
                    .iter()
                    .any(|suffix| extension.eq_ignore_ascii_case(suffix))
            {
                continue;
            } else {
                out.push(relative);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, "", &mut out)?;
    out.sort();
    Ok(out)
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
struct SyncMarker {
    /// The version folder the update links.
    target: String,
    /// The version the view showed before, whose files that are gone from the target go too.
    from: Option<String>,
}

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

/// The version folder name a channel folder shows, `None` when it shows none.
pub fn shown_version(root: &Path, channel: Channel) -> Option<String> {
    read_json::<ViewMarker>(&layout::channel_folder(root, channel).join(VIEW_FILE))
        .map(|marker| marker.version)
}

/// Whether the channel folder is whole, interrupted or empty.
pub fn view_state(root: &Path, game: Game, channel: Channel) -> ViewState {
    let view = layout::channel_folder(root, channel);
    if view.join(SYNC_FILE).is_file() {
        ViewState::Interrupted
    } else if view.join(game.client_exe()).is_file() {
        ViewState::Ready
    } else {
        ViewState::Missing
    }
}

/// The two files look the same: one size and one write time, as a file and its hard link do.
fn looks_the_same(a: &Path, b: &Path) -> bool {
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(a), Ok(b)) => {
            a.len() == b.len()
                && a.modified()
                    .ok()
                    .is_some_and(|time| Some(time) == b.modified().ok())
        }
        _ => false,
    }
}

/// What a sync of a view did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    /// Files linked or copied into the view.
    pub placed: usize,
    /// Files that were there already.
    pub kept: usize,
    /// Files of the version shown before that the new one does not have.
    pub removed: usize,
}

/// Makes `<root>\<live or test>` show the version folder `target_name` of `versions\`: every
/// file that differs is linked from it, the files of the version shown before that are gone from it
/// are removed, and the client exe goes last. A marker is there from the start until the end, so an
/// interrupted sync is finished by [`repair_view`] with no network.
pub fn sync_view(
    root: &Path,
    game: Game,
    channel: Channel,
    target_name: &str,
) -> Result<SyncReport, ViewError> {
    let target = layout::versions_dir(root).join(target_name);
    if Index::read(&target).is_none() {
        return Err(ViewError::VersionMissing(target_name.to_owned()));
    }
    let view = layout::channel_folder(root, channel);
    fs::create_dir_all(&view)?;
    // An update that was interrupted keeps the version the view showed before it.
    let from = read_json::<SyncMarker>(&view.join(SYNC_FILE))
        .and_then(|marker| marker.from)
        .or_else(|| shown_version(root, channel));
    write_json(
        &view.join(SYNC_FILE),
        &SyncMarker {
            target: target_name.to_owned(),
            from: from.clone(),
        },
    )?;

    let wanted = files_below(&target)?;
    let exe = game.client_exe();
    let (mut exes, others): (Vec<&String>, Vec<&String>) = wanted
        .iter()
        .partition(|path| path.to_ascii_lowercase().ends_with(".exe"));
    // Every other exe goes before the client exe, which is the very last.
    exes.sort_by_key(|path| path.eq_ignore_ascii_case(&exe));
    let mut report = SyncReport::default();
    let mut link = |relative: &str| -> Result<(), ViewError> {
        let (source, destination) = (target.join(relative), view.join(relative));
        fsutil::ensure_no_reparse_below(&view, &destination)
            .map_err(|error| io::Error::other(error.to_string()))?;
        // The bootstrapper refuses a client exe that Windows already runs from another path, which
        // two hard links of one file are, so the exe is a copy and is compared by its bytes.
        let client_exe = relative.eq_ignore_ascii_case(&exe);
        let same = if client_exe {
            same_bytes(&source, &destination)
        } else {
            looks_the_same(&source, &destination)
        };
        if same {
            report.kept += 1;
        } else if client_exe {
            place_copy(&source, &destination)?;
            report.placed += 1;
        } else {
            place(&source, &destination)?;
            report.placed += 1;
        }
        Ok(())
    };
    for relative in &others {
        link(relative)?;
    }
    // The files only the version before had: gone before the exe is replaced.
    let keep: HashSet<String> = wanted
        .iter()
        .map(|path| path.to_ascii_lowercase())
        .collect();
    if let Some(previous) = from.filter(|previous| previous != target_name) {
        let before = layout::versions_dir(root).join(previous);
        for relative in files_below(&before).unwrap_or_default() {
            if keep.contains(&relative.to_ascii_lowercase()) {
                continue;
            }
            let path = view.join(&relative);
            if fsutil::ensure_no_reparse_below(&view, &path).is_ok()
                && fs::remove_file(&path).is_ok()
            {
                report.removed += 1;
            }
        }
    }
    for relative in &exes {
        link(relative)?;
    }
    write_json(
        &view.join(VIEW_FILE),
        &ViewMarker {
            version: target_name.to_owned(),
        },
    )?;
    fs::remove_file(view.join(SYNC_FILE))?;
    Ok(report)
}

/// Finishes the update a channel folder was left in, from `versions\` and with no network.
/// Returns whether there was one.
pub fn repair_view(root: &Path, game: Game, channel: Channel) -> Result<bool, ViewError> {
    let view = layout::channel_folder(root, channel);
    let Some(marker) = read_json::<SyncMarker>(&view.join(SYNC_FILE)) else {
        // A marker that cannot be read is a sync that stopped while it wrote it.
        if view.join(SYNC_FILE).is_file() {
            return match shown_version(root, channel) {
                Some(version) => sync_view(root, game, channel, &version).map(|_| true),
                None => Err(ViewError::VersionMissing(String::new())),
            };
        }
        return Ok(false);
    };
    sync_view(root, game, channel, &marker.target)?;
    Ok(true)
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
        let view = layout::channel_folder(root, channel);
        pinned.extend(shown_version(root, channel));
        pinned.extend(read_json::<SyncMarker>(&view.join(SYNC_FILE)).map(|marker| marker.target));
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
    fn a_view_links_the_files_of_a_version_and_follows_its_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        version(
            root,
            "1",
            1,
            &[(EXE, "exe1"), ("a.dll", "a"), ("sub/b.dat", "b")],
        );
        let report = sync_view(root, GAME, Channel::Live, &name("1")).unwrap();
        assert_eq!(
            report,
            SyncReport {
                placed: 3,
                kept: 0,
                removed: 0
            }
        );
        let live = root.join("live");
        assert_eq!(read(live.join(EXE)), "exe1");
        assert_eq!(read(live.join("sub").join("b.dat")), "b");
        assert_eq!(shown_version(root, Channel::Live), Some(name("1")));
        assert!(!live.join(SYNC_FILE).exists());
        assert_eq!(view_state(root, GAME, Channel::Live), ViewState::Ready);

        // The same version again changes nothing.
        let again = sync_view(root, GAME, Channel::Live, &name("1")).unwrap();
        assert_eq!(
            again,
            SyncReport {
                placed: 0,
                kept: 3,
                removed: 0
            }
        );

        // The next version: a changed exe, a new file, a file that is gone. The folder stays.
        version(
            root,
            "2",
            2,
            &[(EXE, "exe2"), ("a.dll", "a"), ("c.dll", "c")],
        );
        // A file the install linked from the version before is the same file in the next view.
        let shared = root.join("versions").join(name("2")).join("a.dll");
        fs::remove_file(&shared).unwrap();
        fs::hard_link(root.join("versions").join(name("1")).join("a.dll"), shared).unwrap();
        let report = sync_view(root, GAME, Channel::Live, &name("2")).unwrap();
        assert_eq!(
            report,
            SyncReport {
                placed: 2,
                kept: 1,
                removed: 1
            }
        );
        assert_eq!(read(live.join(EXE)), "exe2");
        assert_eq!(read(live.join("c.dll")), "c");
        assert!(!live.join("sub").join("b.dat").exists());
        // The old version is still whole.
        assert_eq!(
            read(root.join("versions").join(name("1")).join(EXE)),
            "exe1"
        );
    }

    #[test]
    fn the_view_is_a_hard_link_and_the_test_folder_is_made_when_it_is_first_synced() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = version(root, "1", 1, &[(EXE, "exe1"), ("a.dll", "dll1")]);
        assert!(!root.join("test").exists());
        sync_view(root, GAME, Channel::Test, &name("1")).unwrap();
        // A write through the version shows in the view, which a copy would not.
        write_through(&folder.join("a.dll"), b"DLL1");
        assert_eq!(read(root.join("test").join("a.dll")), "DLL1");
        assert!(
            !root.join("live").exists(),
            "a channel switch changes nothing on disk"
        );
    }

    /// Overwrites the first bytes of a file in place, so every hard link of it shows the change.
    fn write_through(path: &Path, bytes: &[u8]) {
        let mut file = fs::OpenOptions::new().write(true).open(path).unwrap();
        std::io::Write::write_all(&mut file, bytes).unwrap();
    }

    /// The bootstrapper starts a client exe protected from one path only: Windows shares the image
    /// of a hard linked exe and the bootstrapper refuses it from a second path (two roots of one
    /// version, measured with the published release). So the client exe of a view is a copy of its
    /// own, while every other file stays a link.
    #[test]
    fn the_client_exe_of_a_view_is_a_copy_and_every_other_file_is_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = version(
            root,
            "1",
            1,
            &[
                (EXE, "exe1"),
                ("genonline_zerohour_protected.exe", "boot"),
                ("a.dll", "dll1"),
            ],
        );
        // The same version in both channels, as after a test release is promoted to live.
        sync_view(root, GAME, Channel::Live, &name("1")).unwrap();
        sync_view(root, GAME, Channel::Test, &name("1")).unwrap();
        let (live, test) = (root.join("live"), root.join("test"));
        for view in [&live, &test] {
            assert_eq!(read(view.join(EXE)), "exe1");
        }
        // A write through any copy of the exe reaches none of the others.
        write_through(&live.join(EXE), b"LIVE");
        assert_eq!(read(test.join(EXE)), "exe1");
        assert_eq!(
            read(folder.join(EXE)),
            "exe1",
            "versions does not share the view's exe"
        );
        write_through(&test.join(EXE), b"TEST");
        assert_eq!(read(live.join(EXE)), "LIVE");
        assert_eq!(read(folder.join(EXE)), "exe1");
        // Every other file is one file, the protected exe too.
        write_through(&folder.join("a.dll"), b"DLL1");
        write_through(&folder.join("genonline_zerohour_protected.exe"), b"BOOT");
        for view in [&live, &test] {
            assert_eq!(read(view.join("a.dll")), "DLL1");
            assert_eq!(read(view.join("genonline_zerohour_protected.exe")), "BOOT");
        }
    }

    #[test]
    fn a_copied_exe_is_compared_by_its_bytes_and_replaced_when_they_differ() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        version(root, "1", 1, &[(EXE, "exe1"), ("a.dll", "dll1")]);
        sync_view(root, GAME, Channel::Live, &name("1")).unwrap();
        // The same version again: the exe is the same bytes, so nothing is copied.
        let again = sync_view(root, GAME, Channel::Live, &name("1")).unwrap();
        assert_eq!(
            again,
            SyncReport {
                placed: 0,
                kept: 2,
                removed: 0
            }
        );
        // A changed exe of the view is put back, and a same size one too.
        fs::write(root.join("live").join(EXE), "exeX").unwrap();
        let fixed = sync_view(root, GAME, Channel::Live, &name("1")).unwrap();
        assert_eq!(
            fixed,
            SyncReport {
                placed: 1,
                kept: 1,
                removed: 0
            }
        );
        assert_eq!(read(root.join("live").join(EXE)), "exe1");
    }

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

    #[test]
    fn the_exe_goes_last_and_an_interrupted_update_is_finished_without_the_network() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        version(
            root,
            "1",
            1,
            &[(EXE, "exe1"), ("a.dll", "a1"), ("old.dll", "o")],
        );
        sync_view(root, GAME, Channel::Live, &name("1")).unwrap();
        version(
            root,
            "2",
            2,
            &[
                (EXE, "exe2"),
                ("a.dll", "a2"),
                ("b.dll", "b2"),
                ("z.exe", "z2"),
            ],
        );
        let live = root.join("live");
        // The update stops at the last file: the client exe cannot be replaced.
        fs::create_dir_all(live.join(format!("{EXE}.gdl"))).unwrap();
        assert!(sync_view(root, GAME, Channel::Live, &name("2")).is_err());
        assert_eq!(
            view_state(root, GAME, Channel::Live),
            ViewState::Interrupted
        );
        // Everything but the client exe is already new, and the exe is the old one.
        assert_eq!(read(live.join("a.dll")), "a2");
        assert_eq!(read(live.join("b.dll")), "b2");
        assert_eq!(
            read(live.join("z.exe")),
            "z2",
            "other exes go before the client exe"
        );
        assert_eq!(read(live.join(EXE)), "exe1");
        assert!(!live.join("old.dll").exists());
        assert_eq!(shown_version(root, Channel::Live), Some(name("1")));

        // The obstacle is gone and the repair needs only the folders on disk.
        fs::remove_dir(live.join(format!("{EXE}.gdl"))).unwrap();
        assert!(repair_view(root, GAME, Channel::Live).unwrap());
        assert_eq!(view_state(root, GAME, Channel::Live), ViewState::Ready);
        assert_eq!(read(live.join(EXE)), "exe2");
        assert_eq!(shown_version(root, Channel::Live), Some(name("2")));
        assert!(
            !repair_view(root, GAME, Channel::Live).unwrap(),
            "nothing left to do"
        );
    }

    #[test]
    fn a_repair_without_its_version_asks_for_the_network() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        version(root, "1", 1, &[(EXE, "exe1")]);
        sync_view(root, GAME, Channel::Live, &name("1")).unwrap();
        let live = root.join("live");
        fs::write(
            live.join(SYNC_FILE),
            serde_json::to_vec(&SyncMarker {
                target: name("2"),
                from: Some(name("1")),
            })
            .unwrap(),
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
        assert_eq!(read(live.join(EXE)), "exe1");
    }

    #[test]
    fn the_players_files_in_the_view_and_custom_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("custom")).unwrap();
        fs::write(root.join("custom").join("mine.gpk"), "mine").unwrap();
        version(root, "1", 1, &[(EXE, "exe1"), ("a.dll", "a")]);
        sync_view(root, GAME, Channel::Live, &name("1")).unwrap();
        fs::write(root.join("live").join("notes.txt"), "mine too").unwrap();
        version(root, "2", 2, &[(EXE, "exe2")]);
        sync_view(root, GAME, Channel::Live, &name("2")).unwrap();
        let kept: Vec<String> = ["custom/mine.gpk", "live/notes.txt"]
            .iter()
            .map(|path| read(root.join(path)))
            .collect();
        assert_eq!(kept, ["mine", "mine too"]);
        assert!(!root.join("live").join("a.dll").exists());
    }

    #[test]
    fn files_below_leaves_out_the_bookkeeping() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = version(root, "1", 1, &[(EXE, "e"), ("sub/a.dll", "a")]);
        fs::write(folder.join("b.gdl"), "x").unwrap();
        fs::write(folder.join("c.exe.old"), "x").unwrap();
        fs::write(folder.join(VIEW_FILE), "{}").unwrap();
        assert_eq!(files_below(&folder).unwrap(), [EXE, "sub/a.dll"]);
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
        sync_view(root, GAME, Channel::Live, &name("r2")).unwrap();
        sync_view(root, GAME, Channel::Test, &name("r6")).unwrap();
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
        sync_view(root, GAME, Channel::Live, &name("r1")).unwrap();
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
