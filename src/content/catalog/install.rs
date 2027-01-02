//! Installing one item: download into `mods\.staging`, unpack safely, find the game data, then
//! move it into `mods\<slug>@<version>` with its `catalog.json`, which lists its files, in one
//! rename.
//!
//! Archive entries that are links, leave the folder, carry `:` or control characters or repeat a
//! name refuse the archive. Programs and scripts are dropped and logged. The size and the entry
//! count are capped.

use super::{
    CatalogError, Item, check,
    installed::{self, Installed, SavedFile},
    source::{self, Link, S3Object},
};
use crate::{
    game::{inventory::relative_below, layout},
    platform::{fsutil, log},
    updater::{Cancel, extract::checked_name},
};
use std::{
    collections::HashSet,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

/// The most a download or its unpacked files may take.
pub const MAX_TOTAL_BYTES: u64 = 20 * 1024 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 100_000;
/// Wrapper folders looked through for the game data.
const MAX_WRAPPERS: usize = 4;
/// Files that could run code, or open something that does, are never installed. Lower case.
const BLOCKED_EXTENSIONS: &[&str] = &[
    "exe",
    "dll",
    "com",
    "bat",
    "cmd",
    "ps1",
    "vbs",
    "js",
    "scr",
    "msi",
    "lnk",
    "asi",
    "cpl",
    "hta",
    "reg",
    "wsf",
    "wsh",
    "jse",
    "vbe",
    "pif",
    "msc",
    "jar",
    "url",
    "scf",
    "inf",
    "sys",
    "drv",
    "ocx",
    "chm",
    "application",
    "appref-ms",
    "settingcontent-ms",
    "library-ms",
    "msp",
    "psm1",
    "xll",
    "iso",
    "img",
    "vhd",
    "vhdx",
];
const GAME_DATA_FOLDERS: [&str; 6] = ["data", "art", "maps", "window", "movies", "lang"];
/// The decoder memory a 7z may ask for, as the launcher is a 32-bit process.
const SEVEN_ZIP_MEMORY_KB: usize = 512 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Downloading,
    Unpacking,
    /// Reading the files to hash them.
    Checking,
}

/// How far an install or check is: bytes done and, when known, the total.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    pub done: u64,
    pub total: Option<u64>,
}

impl Progress {
    /// How much of a known total is done, up to 100.
    pub fn percent(&self) -> Option<u64> {
        self.total
            .filter(|total| *total > 0)
            .map(|total| (self.done.saturating_mul(100) / total).min(100))
    }
}

fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default()
}

fn is_blocked(name: &str) -> bool {
    BLOCKED_EXTENSIONS
        .contains(&extension(fsutil::file_name_of(name.trim_end_matches(['.', ' ']))).as_str())
}

/// Writes archive entries below `root` within the limits.
struct Unpacker<'a> {
    root: PathBuf,
    written: u64,
    entries: usize,
    /// [`MAX_ENTRIES`]; lower in tests.
    max_entries: usize,
    cancel: &'a Cancel,
    progress: &'a mut dyn FnMut(Progress),
}

impl<'a> Unpacker<'a> {
    fn new(
        root: &Path,
        cancel: &'a Cancel,
        progress: &'a mut dyn FnMut(Progress),
    ) -> io::Result<Self> {
        fs::create_dir_all(root)?;
        Ok(Self {
            root: root.to_path_buf(),
            written: 0,
            entries: 0,
            max_entries: MAX_ENTRIES,
            cancel,
            progress,
        })
    }

    /// Where entry `raw` goes, or `None` for a program or script, which is dropped. A link or a
    /// bad name refuses the archive.
    fn target(
        &mut self,
        raw: &str,
        link: bool,
        directory: bool,
    ) -> Result<Option<PathBuf>, CatalogError> {
        self.cancel.check()?;
        self.entries += 1;
        if self.entries > self.max_entries {
            return Err(CatalogError::TooLarge);
        }
        if link {
            return Err(CatalogError::Unsafe(format!("{raw:?}: a link")));
        }
        let relative = checked_name(raw).map_err(|_| CatalogError::Unsafe(format!("{raw:?}")))?;
        if !directory && is_blocked(&relative) {
            log::warning(
                "Catalog",
                &format!("Left out the program or script {relative}"),
            );
            return Ok(None);
        }
        let destination = fsutil::resolve_below(&self.root, &relative)
            .map_err(|_| CatalogError::Unsafe(format!("{raw:?}")))?;
        fsutil::ensure_no_reparse_below(&self.root, &destination)
            .map_err(|error| CatalogError::Unsafe(format!("{raw:?}: {error}")))?;
        if directory {
            fs::create_dir_all(&destination)?;
            return Ok(None);
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        if fs::symlink_metadata(&destination).is_ok() {
            return Err(CatalogError::Unsafe(format!("duplicate entry {raw:?}")));
        }
        Ok(Some(destination))
    }

    /// Room for `size` more bytes.
    fn reserve(&self, size: u64) -> Result<(), CatalogError> {
        if self.written.saturating_add(size) > MAX_TOTAL_BYTES {
            Err(CatalogError::TooLarge)
        } else {
            Ok(())
        }
    }

    fn report(&mut self) {
        (self.progress)(Progress {
            phase: Phase::Unpacking,
            done: self.written,
            total: None,
        });
    }

    /// Writes one entry to a new file: `copy` pushes its bytes into the writer it gets, which
    /// checks the limits and cancellation as they arrive.
    fn write(
        &mut self,
        raw: &str,
        destination: &Path,
        expected: Option<u64>,
        copy: &mut dyn FnMut(&mut dyn Write) -> Result<u64, String>,
    ) -> Result<(), CatalogError> {
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(destination)
            .map_err(|error| match error.kind() {
                io::ErrorKind::AlreadyExists => {
                    CatalogError::Unsafe(format!("duplicate entry {raw:?}"))
                }
                _ => error.into(),
            })?;
        let mut sink = Sink {
            unpacker: self,
            file,
            copied: 0,
            failure: None,
        };
        let result = copy(&mut sink);
        if let Some(failure) = sink.failure.take() {
            return Err(failure);
        }
        result.map_err(|detail| CatalogError::Corrupt(format!("{raw:?}: {detail}")))?;
        if expected.is_some_and(|expected| expected != sink.copied) {
            return Err(CatalogError::Corrupt(format!(
                "{raw:?}: {} bytes",
                sink.copied
            )));
        }
        sink.file.flush()?;
        Ok(())
    }
}

/// The file of one entry. A limit, cancellation or disk error is kept in `failure`, so it is not
/// mistaken for a damaged archive.
struct Sink<'u, 'a> {
    unpacker: &'u mut Unpacker<'a>,
    file: fs::File,
    copied: u64,
    failure: Option<CatalogError>,
}

impl Write for Sink<'_, '_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let size = buf.len() as u64;
        let step = (|| {
            self.unpacker.cancel.check()?;
            self.unpacker.reserve(size)?;
            self.file.write_all(buf)?;
            Ok::<(), CatalogError>(())
        })();
        if let Err(failure) = step {
            self.failure = Some(failure);
            return Err(io::Error::other("stopped"));
        }
        self.copied += size;
        self.unpacker.written += size;
        self.unpacker.report();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// What a downloaded file is, by its first bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Zip,
    SevenZip,
    Rar,
    /// A single BIG archive of the game.
    Big,
}

pub fn sniff(file: &Path) -> Result<Format, CatalogError> {
    let mut head = [0u8; 8];
    let mut opened = fs::File::open(file)?;
    let read = opened.read(&mut head)?;
    let head = &head[..read];
    Ok(
        if head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") {
            Format::Zip
        } else if head.starts_with(b"7z\xBC\xAF\x27\x1C") {
            Format::SevenZip
        } else if head.starts_with(b"Rar!\x1A\x07") {
            Format::Rar
        } else if head.starts_with(b"BIGF") || head.starts_with(b"BIG4") {
            Format::Big
        } else {
            return Err(CatalogError::NotAnArchive);
        },
    )
}

/// Unpacks the zip, 7z or rar `archive` into `root`, which must not exist yet or be empty.
pub fn unpack(
    archive: &Path,
    root: &Path,
    cancel: &Cancel,
    progress: &mut dyn FnMut(Progress),
) -> Result<(), CatalogError> {
    let format = sniff(archive)?;
    let mut unpacker = Unpacker::new(root, cancel, progress)?;
    match format {
        Format::Zip => unpack_zip(archive, &mut unpacker),
        Format::SevenZip => unpack_7z(archive, &mut unpacker),
        Format::Rar => unpack_rar(archive, &mut unpacker),
        Format::Big => Err(CatalogError::NotAnArchive),
    }
}

fn unpack_zip(archive: &Path, unpacker: &mut Unpacker) -> Result<(), CatalogError> {
    let mut zip = zip::ZipArchive::new(fs::File::open(archive)?)
        .map_err(|error| CatalogError::Unsupported(error.to_string()))?;
    if zip.len() > unpacker.max_entries {
        return Err(CatalogError::TooLarge);
    }
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|error| CatalogError::Unsupported(format!("entry {index}: {error}")))?;
        let raw = entry.name().map_or_else(
            |_| String::from_utf8_lossy(entry.name_raw()).into_owned(),
            |name| name.into_owned(),
        );
        if entry.encrypted() {
            return Err(CatalogError::Unsupported(format!("{raw:?}: encrypted")));
        }
        let Some(destination) = unpacker.target(&raw, entry.is_symlink(), entry.is_dir())? else {
            continue;
        };
        unpacker.reserve(entry.size())?;
        let size = entry.size();
        unpacker.write(&raw, &destination, Some(size), &mut |sink| {
            io::copy(&mut entry, sink).map_err(|error| error.to_string())
        })?;
    }
    Ok(())
}

/// A Windows reparse point, or a Unix symbolic link in the high word that 7-Zip stores.
fn is_link_attributes(attributes: u32) -> bool {
    const REPARSE_POINT: u32 = 0x400;
    const UNIX_EXTENSION: u32 = 0x8000;
    attributes & REPARSE_POINT != 0
        || (attributes & UNIX_EXTENSION != 0 && (attributes >> 16) & 0xF000 == 0xA000)
}

fn unpack_7z(archive: &Path, unpacker: &mut Unpacker) -> Result<(), CatalogError> {
    use sevenz_rust2::{ArchiveReader, Error, Password};
    let mut reader = ArchiveReader::new_with_memory_limit(
        fs::File::open(archive)?,
        Password::empty(),
        SEVEN_ZIP_MEMORY_KB,
    )
    .map_err(|error| CatalogError::Unsupported(error.to_string()))?;
    if reader.archive().files.len() > unpacker.max_entries {
        return Err(CatalogError::TooLarge);
    }
    let mut failure = None;
    let result = reader.for_each_entries(|entry, data| {
        if entry.is_anti_item() {
            return Ok(true);
        }
        let step = (|| {
            let link = entry.has_windows_attributes && is_link_attributes(entry.windows_attributes);
            let Some(destination) = unpacker.target(entry.name(), link, entry.is_directory())?
            else {
                return Ok(());
            };
            unpacker.reserve(entry.size())?;
            unpacker.write(
                entry.name(),
                &destination,
                Some(entry.size()),
                &mut |sink| io::copy(data, sink).map_err(|error| error.to_string()),
            )
        })();
        match step {
            Ok(()) => Ok(true),
            Err(error) => {
                failure = Some(error);
                Err(Error::Other("stopped".into()))
            }
        }
    });
    if let Some(failure) = failure {
        return Err(failure);
    }
    result.map_err(|error| CatalogError::Corrupt(error.to_string()))
}

fn unpack_rar(archive: &Path, unpacker: &mut Unpacker) -> Result<(), CatalogError> {
    let mut rar = unrar_rs::RarArchive::open(fs::File::open(archive)?)
        .map_err(|error| CatalogError::Unsupported(error.to_string()))?;
    let mut limits = unrar_rs::Limits::default();
    limits.max_unpacked_size = MAX_TOTAL_BYTES;
    rar.set_limits(limits);
    // One past the limit is enough for the entry count to refuse the archive.
    let members: Vec<_> = rar.entries().take(unpacker.max_entries + 1).collect();
    for (index, member) in members.into_iter().enumerate() {
        // The raw name, not the library's cleaned one, so a bad name refuses the archive.
        let raw = member.raw_name.clone();
        if member.is_encrypted {
            return Err(CatalogError::Unsupported(format!("{raw:?}: encrypted")));
        }
        let link = member.is_symlink
            || member.is_hardlink
            || member.is_file_copy
            || member.link_target.is_some()
            || u32::try_from(member.attributes.0).is_ok_and(|attributes| attributes & 0x400 != 0);
        let Some(destination) = unpacker.target(&raw, link, member.is_directory)? else {
            continue;
        };
        if let Some(size) = member.unpacked_size {
            unpacker.reserve(size)?;
        }
        let entry = rar
            .by_index(index)
            .map_err(|error| CatalogError::Corrupt(format!("{raw:?}: {error}")))?;
        let mut entry = Some(entry);
        unpacker.write(&raw, &destination, member.unpacked_size, &mut |sink| {
            let entry = entry.take().ok_or_else(|| "read twice".to_owned())?;
            entry.copy_to(sink).map_err(|error| error.to_string())
        })?;
    }
    Ok(())
}

fn is_game_data(path: &Path, directory: bool) -> bool {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if directory {
        GAME_DATA_FOLDERS.contains(&name.as_str())
    } else {
        name.ends_with(".big") || name.ends_with(".gib")
    }
}

/// The folder that holds the game data: `dir`, or the one folder inside it, up to four levels
/// down. Game data is a `.big` or `.gib` file or a `Data`, `Art`, `Maps`, `Window`, `Movies` or
/// `Lang` folder.
pub fn content_root(dir: &Path) -> Option<PathBuf> {
    let mut current = dir.to_path_buf();
    for _ in 0..=MAX_WRAPPERS {
        let mut folders = Vec::new();
        for entry in fs::read_dir(&current).ok()?.flatten() {
            let directory = entry.file_type().ok()?.is_dir();
            if is_game_data(&entry.path(), directory) {
                return Some(current);
            }
            if directory {
                folders.push(entry.path());
            }
        }
        let [only] = &folders[..] else { return None };
        current = only.clone();
    }
    None
}

/// Every file below `root`.
fn files_below(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                folders.push(entry.path());
            } else {
                files.push(entry.path());
            }
        }
    }
    Ok(files)
}

/// Gives a BIG archive under another name the `.big` the game loads, and returns where `file` is
/// now. A `.gpk` keeps its name.
fn name_big(file: PathBuf) -> io::Result<PathBuf> {
    let name = file.to_string_lossy();
    if matches!(extension(&name).as_str(), "big" | "gpk")
        || !matches!(sniff(&file), Ok(Format::Big))
    {
        return Ok(file);
    }
    let big = file.with_extension("big");
    if big.exists() {
        log::warning(
            "Catalog",
            &format!("Kept {} beside its .big", file.display()),
        );
        return Ok(file);
    }
    fs::rename(&file, &big)?;
    Ok(big)
}

/// Makes the downloaded `files` below `unpacked`, each with its name on the server when it has
/// one, ready to move in: BIG archives get their name and the folder with the game data gets the
/// item's record. Gives that folder. The files are hashed before any is renamed, so a retry after
/// a Cancel finds the bucket files it has.
fn prepare(
    item: &Item,
    unpacked: &Path,
    files: Vec<(PathBuf, Option<String>)>,
    progress: &mut dyn FnMut(Progress),
    cancel: &Cancel,
) -> Result<PathBuf, CatalogError> {
    let (paths, server_names): (Vec<_>, Vec<_>) = files.into_iter().unzip();
    let hashed = check::hash_files(&paths, progress, cancel)?;
    let paths = paths
        .into_iter()
        .map(name_big)
        .collect::<io::Result<Vec<_>>>()?;
    let root = content_root(unpacked).ok_or(CatalogError::NoContent)?;
    let mut saved = Vec::new();
    for ((path, server_name), hashed) in paths.iter().zip(server_names).zip(hashed) {
        let (Some(name), Some((size, md5))) = (relative_below(&root, path), hashed) else {
            continue;
        };
        // The record takes the place of a file with its name.
        if !name.eq_ignore_ascii_case(installed::RECORD) {
            saved.push(SavedFile {
                name,
                server_name,
                size,
                md5,
            });
        }
    }
    installed::write_record(&root, item, &saved)?;
    Ok(root)
}

/// Moves the prepared folder `root` to `mods\<id>` in one rename. An installed version is only
/// taken out with `replace`, and comes back when the new one cannot move in.
fn move_in(
    game_folder: &Path,
    item: &Item,
    root: &Path,
    replace: bool,
) -> Result<Installed, CatalogError> {
    let id = item.id();
    let target = layout::mods_dir(game_folder).join(&id);
    let old = staging(game_folder)?.join(format!("{id}.old"));
    let taken = fs::symlink_metadata(&target).is_ok();
    if taken {
        if !replace {
            return Err(CatalogError::AlreadyInstalled(id));
        }
        remove_tree(&old);
        fs::rename(&target, &old)?;
    }
    if let Err(error) = fs::rename(root, &target) {
        if taken && let Err(error) = fs::rename(&old, &target) {
            log::error(
                "Catalog",
                &format!("{id} is left in {}", old.display()),
                &error,
            );
        }
        return Err(error.into());
    }
    remove_tree(&old);
    installed::find(game_folder, &id).ok_or(CatalogError::NotInstalled(id))
}

/// `mods\.staging`, made if needed. `mods\` and the staging folder must be plain folders.
pub(super) fn staging(game_folder: &Path) -> Result<PathBuf, CatalogError> {
    let staging = layout::mods_staging_dir(game_folder);
    fs::create_dir_all(&staging)?;
    for folder in [layout::mods_dir(game_folder), staging.clone()] {
        if fsutil::is_reparse_point(&folder)? {
            return Err(CatalogError::Unsafe(folder.display().to_string()));
        }
    }
    Ok(staging)
}

pub(super) fn remove_tree(path: &Path) {
    if fs::symlink_metadata(path).is_ok() {
        let _ = fs::remove_dir_all(path);
    }
}

/// The items being installed, checked or deleted in this process, by staging folder and id.
static RUNNING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Holds an item while it is installed, checked or deleted, so a second one of these fails fast
/// with [`CatalogError::Busy`] instead of sharing its files. Released on drop, and with the
/// process, so a crash leaves nothing stale.
pub(super) struct Running(PathBuf);

impl Running {
    pub(super) fn start(game_folder: &Path, id: &str) -> Result<Self, CatalogError> {
        let key = layout::mods_staging_dir(game_folder).join(id);
        let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        if running.contains(&key) {
            return Err(CatalogError::Busy(id.to_owned()));
        }
        running.push(key.clone());
        Ok(Self(key))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|key| *key != self.0);
    }
}

/// Installs an archive or BIG file that is already on disk, as [`install`] does after the
/// download. The file is left where it is.
pub fn install_file(
    game_folder: &Path,
    item: &Item,
    file: &Path,
    file_name: &str,
    cancel: &Cancel,
    progress: &mut dyn FnMut(Progress),
) -> Result<Installed, CatalogError> {
    let _running = Running::start(game_folder, &item.id())?;
    install_file_running(game_folder, item, file, file_name, false, cancel, progress)
}

/// [`install_file`] for an install that already holds its [`Running`]. With `replace` it takes the
/// place of the installed version.
fn install_file_running(
    game_folder: &Path,
    item: &Item,
    file: &Path,
    file_name: &str,
    replace: bool,
    cancel: &Cancel,
    progress: &mut dyn FnMut(Progress),
) -> Result<Installed, CatalogError> {
    let unpacked = staging(game_folder)?.join(format!("{}.files", item.id()));
    remove_tree(&unpacked);
    let result = (|| {
        if sniff(file)? == Format::Big {
            let name = fsutil::file_name_of(file_name);
            let name = if checked_name(name).is_ok()
                && matches!(extension(name).as_str(), "big" | "gib")
            {
                name.to_owned()
            } else {
                format!("{}.big", super::slug(&item.name))
            };
            fs::create_dir_all(&unpacked)?;
            fs::copy(file, unpacked.join(name))?;
        } else {
            unpack(file, &unpacked, cancel, progress)?;
        }
        let files = files_below(&unpacked)?;
        let files = files.into_iter().map(|file| (file, None)).collect();
        let root = prepare(item, &unpacked, files, progress, cancel)?;
        move_in(game_folder, item, &root, replace)
    })();
    remove_tree(&unpacked);
    result
}

/// Downloads and installs `item` as `mods\<slug>@<version>`. Its bucket is used when it has one
/// and answers, else its direct link. A partial download stays in `mods\.staging` so the next
/// attempt resumes it.
pub fn install(
    game_folder: &Path,
    item: &Item,
    progress: &mut dyn FnMut(Progress),
    cancel: &Cancel,
) -> Result<Installed, CatalogError> {
    let id = item.id();
    if fs::symlink_metadata(layout::mods_dir(game_folder).join(&id)).is_ok() {
        return Err(CatalogError::AlreadyInstalled(id));
    }
    let _running = Running::start(game_folder, &id)?;
    install_running(game_folder, item, false, progress, cancel)
}

/// [`install`] for a caller that already holds the item's [`Running`]. With `replace` the new copy
/// takes the place of the installed one once it is ready.
pub(super) fn install_running(
    game_folder: &Path,
    item: &Item,
    replace: bool,
    progress: &mut dyn FnMut(Progress),
    cancel: &Cancel,
) -> Result<Installed, CatalogError> {
    let id = item.id();
    let staging = staging(game_folder)?;
    let client = source::client()?;
    if let Some(location) = &item.s3 {
        match source::list_bucket(&client, location, cancel) {
            Ok(objects) => {
                let folder = staging.join(format!("{id}.bucket"));
                let installed =
                    download_bucket(&client, location, &objects, &folder, cancel, progress)
                        .and_then(|files| {
                            let files = files.into_iter().map(|(file, key)| (file, Some(key)));
                            prepare(item, &folder, files.collect(), progress, cancel)
                        })
                        .and_then(|root| move_in(game_folder, item, &root, replace));
                if installed.is_ok() {
                    remove_tree(&folder);
                }
                return installed;
            }
            Err(CatalogError::Cancelled) => return Err(CatalogError::Cancelled),
            Err(error) if item.download_link.is_some() => log::warning(
                "Catalog",
                &format!("The bucket of {id} did not answer, using its link: {error}"),
            ),
            Err(error) => return Err(error),
        }
    }
    let url = match source::simple_link(item) {
        Some(Link::Direct(url)) => url,
        Some(Link::Browser(url)) => return Err(CatalogError::OpenInBrowser(url.to_string())),
        None => return Err(CatalogError::NoDownload),
    };
    let download = staging.join(format!("{id}.download"));
    let origin = discard_part_of_other_link(&download, &url)?;
    source::download(
        &client,
        &url,
        &download,
        MAX_TOTAL_BYTES,
        cancel,
        &mut |done, total| {
            progress(Progress {
                phase: Phase::Downloading,
                done,
                total,
            })
        },
    )?;
    let _ = fs::remove_file(&origin);
    let file_name = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .unwrap_or_default()
        .to_owned();
    let file_name = percent_encoding::percent_decode_str(&file_name)
        .decode_utf8_lossy()
        .into_owned();
    let installed = install_file_running(
        game_folder,
        item,
        &download,
        &file_name,
        replace,
        cancel,
        progress,
    );
    // A finished download that is not usable would only fail again.
    let _ = fs::remove_file(&download);
    installed
}

/// Downloads every listed object into `folder`, keeping files a previous attempt finished, and
/// gives each file with its key. MD5 ETags are checked, other objects by their size.
pub(super) fn download_bucket(
    client: &reqwest::blocking::Client,
    location: &super::S3Location,
    objects: &[S3Object],
    folder: &Path,
    cancel: &Cancel,
    progress: &mut dyn FnMut(Progress),
) -> Result<Vec<(PathBuf, String)>, CatalogError> {
    let total = objects
        .iter()
        .try_fold(0u64, |total, object| total.checked_add(object.size))
        .filter(|total| *total <= MAX_TOTAL_BYTES)
        .ok_or(CatalogError::TooLarge)?;
    fs::create_dir_all(folder)?;
    if fsutil::is_reparse_point(folder)? {
        return Err(CatalogError::Unsafe(folder.display().to_string()));
    }
    let mut wanted: Vec<(String, &S3Object)> = Vec::new();
    for object in objects {
        let relative = checked_name(&object.key)
            .map_err(|_| CatalogError::Unsafe(format!("{:?}", object.key)))?;
        if is_blocked(&relative) {
            log::warning(
                "Catalog",
                &format!("Left out the program or script {relative}"),
            );
            continue;
        }
        if wanted
            .iter()
            .any(|(key, _)| key.eq_ignore_ascii_case(&relative))
        {
            return Err(CatalogError::Unsafe(format!(
                "duplicate entry {:?}",
                object.key
            )));
        }
        wanted.push((relative, object));
    }
    remove_unlisted(folder, wanted.iter().map(|(name, _)| name.as_str()))?;
    let mut done = 0u64;
    let mut files = Vec::new();
    for (relative, object) in wanted {
        cancel.check()?;
        let target = fsutil::resolve_below(folder, &relative)
            .map_err(|_| CatalogError::Unsafe(format!("{:?}", object.key)))?;
        fsutil::ensure_no_reparse_below(folder, &target)
            .map_err(|error| CatalogError::Unsafe(format!("{:?}: {error}", object.key)))?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        if !matches_listing(&target, object)? {
            let _ = fs::remove_file(&target);
            let url = source::object_url(location, &format!("{}/{}", location.folder, object.key))?;
            source::download(
                client,
                &url,
                &target,
                object.size,
                cancel,
                &mut |received, _| {
                    progress(Progress {
                        phase: Phase::Downloading,
                        done: done + received,
                        total: Some(total),
                    })
                },
            )?;
            if !matches_listing(&target, object)? {
                let _ = fs::remove_file(&target);
                return Err(CatalogError::Corrupt(format!("{:?}", object.key)));
            }
        }
        done += object.size;
        files.push((target, object.key.clone()));
    }
    Ok(files)
}

/// Deletes the files below `root` that `listed` does not name, every link and every empty folder.
/// Links are removed, never followed.
pub(super) fn remove_unlisted<'a>(
    root: &Path,
    listed: impl IntoIterator<Item = &'a str>,
) -> io::Result<()> {
    let listed = listed
        .into_iter()
        .map(|name| fsutil::comparable(&fsutil::join_segments(Path::new(""), name)))
        .collect();
    remove_unlisted_in(root, root, &listed)
}

fn remove_unlisted_in(root: &Path, dir: &Path, listed: &HashSet<Vec<String>>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            remove_unlisted_in(root, &path, listed)?;
            // Fails, as it should, while a listed file is inside.
            if fs::remove_dir(&path).is_err() {
                continue;
            }
        } else if kind.is_symlink() {
            // A directory link (junction) goes with `remove_dir`, which leaves its target alone.
            fs::remove_file(&path).or_else(|_| fs::remove_dir(&path))?;
        } else if !listed.contains(&fsutil::comparable(
            path.strip_prefix(root).unwrap_or(&path),
        )) {
            fsutil::clear_readonly(&path);
            fs::remove_file(&path)?;
        } else {
            continue;
        }
        log::info(
            "Catalog",
            &format!("Deleted {}, which does not belong there", path.display()),
        );
    }
    Ok(())
}

/// Removes the partial download of `download` unless it came from `url`, and records `url` as
/// its origin, so a part is only ever resumed from the link it started with. Gives the file that
/// records the origin.
fn discard_part_of_other_link(download: &Path, url: &reqwest::Url) -> io::Result<PathBuf> {
    let mut origin = download.as_os_str().to_owned();
    origin.push(".url");
    let origin = PathBuf::from(origin);
    if fsutil::read_limited(&origin, 64 * 1024).ok().as_deref() != Some(url.as_str().as_bytes()) {
        match fs::remove_file(source::part_path(download)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        fs::write(&origin, url.as_str())?;
    }
    Ok(origin)
}

/// Whether `file` is there with the listed size and, when listed, MD5.
fn matches_listing(file: &Path, object: &S3Object) -> Result<bool, CatalogError> {
    let Ok(meta) = fs::symlink_metadata(file) else {
        return Ok(false);
    };
    if !meta.is_file() || meta.len() != object.size {
        return Ok(false);
    }
    let Some(md5) = object.md5 else {
        return Ok(true);
    };
    Ok(check::md5_of(file, &Cancel::new(), &mut |_| {})? == md5)
}

#[cfg(test)]
mod tests;
