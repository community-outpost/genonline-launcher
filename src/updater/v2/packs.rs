//! Official pack release folders (PATCH_FORMAT 3.2, 3.4, 5.2, 6.4, phases B2 and B3), per game:
//! `packs\<game>\<name>\` (below written `packs\<name>\` for short), so the two games' pointers
//! may name the same pack and release id without sharing a folder or `current.json`.
//!
//! - Scope ([`check_scope`], called by [`super::parse_pack`] and again before an install): a pack
//!   is data only. Every file path, every variant's and option's file and every `exclude` entry
//!   is refused when [`client_scope`] names it (executables and what loads them, the anti-cheat,
//!   `plugins\`, the launcher's identity files) or it holds a wildcard or a character Windows
//!   forbids. `exclude` is accepted only for [`GENERALS_ONLINE`] (3.4).
//! - Selection ([`select`]): exactly one variant when the release has any (pinned, else the one
//!   that fits the game's height, else the nearest), and the options that are on.
//! - Folders ([`PackFolders`]): `packs\<name>\.<folder>.partial\` is built from the store like a
//!   client folder (hard link, verified copy, read-only, sizes checked), [`PACK_IDENTITY_FILE`]
//!   is written last, then the folder is renamed to `packs\<name>\<folder>\` and never modified.
//!   `<folder>` is the release id for the plain choice (no variant, no option) and
//!   `<id>+<12 hex>` otherwise, the hex being the start of the SHA-256 of the choice
//!   ([`Selection::folder_name`]). `packs\<name>\current.json` ([`PackRecord`]) is replaced
//!   atomically, only after the folder is complete and only while no process runs from any client
//!   folder (`client\`): the game loads the packs, so pack state never changes under it.
//!
//! Every path passes [`guard`]: below the data root, through no link or junction (11.4).

use super::{
    AREA, FileEntry, FileSet, PackRelease, V2Game,
    client_folder::{
        BuildReport, ClientProcesses, IDENTITY_FILE, Linker, exists, is_folder, populate,
    },
    is_hex, safe_segment,
    store::{InstallError, ObjectStore, check_cancel, guard, make_read_only, remove_tree},
    v2_checked_name, windows_key,
};
use crate::{fsutil, log, paths::AppPaths, updater::Cancel};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs, io,
    path::{Path, PathBuf},
};

/// Written last into a built pack folder: the folder is complete exactly when it is valid.
pub const PACK_IDENTITY_FILE: &str = ".genonline-pack.json";
/// The official pack that may `exclude` (3.4).
pub const GENERALS_ONLINE: &str = "generals_online";
/// `packs\<name>\current.json`.
pub const CURRENT_FILE: &str = "current.json";

/// File extensions a pack may never ship: code, and what Windows or the game would run or load.
const CODE_EXTENSIONS: &[&str] = &[
    "exe", "dll", "asi", "sys", "drv", "ocx", "cpl", "scr", "com", "msi", "bat", "cmd", "ps1",
    "vbs", "lnk",
];

/// Why a logical path (any separators, any case) is in the client scope (3.1, 3.2) and may not be
/// shipped or excluded by a pack; `None` when a pack may use it. The client scope, exactly:
/// - a file whose extension is one of `exe`, `dll`, `asi`, `sys`, `drv`, `ocx`, `cpl`, `scr`,
///   `com`, `msi`, `bat`, `cmd`, `ps1`, `vbs`, `lnk`, at any depth;
/// - anything below a top-level `plugins\` (`genonline_eos`, `easyanticheat`, `goanticheat` and
///   every other plugin folder belong to the client);
/// - any path component starting with `easyanticheat` (the `EasyAntiCheat\` folder, the
///   `EasyAntiCheat_EOS_Setup.exe` bootstrapper) or `eossdk` (the EOS SDK), at any depth;
/// - a top-level `.txt` file whose name holds `license` or `notice` (the client's license and
///   notice texts, `LICENSE-GPL3.txt`, `THIRD_PARTY_NOTICES.txt`, `ffmpeg-LICENSE.txt`, ...);
/// - the launcher's identity files `.genonline-release.json` and `.genonline-pack.json`.
pub fn client_scope(path: &str) -> Option<&'static str> {
    let key = windows_key(path);
    let components: Vec<&str> = key.split('\\').collect();
    let last = components.last().copied().unwrap_or_default();
    if let Some((_, extension)) = last.rsplit_once('.')
        && CODE_EXTENSIONS.contains(&extension)
    {
        return Some("is executable code");
    }
    if components.first() == Some(&"plugins") {
        return Some("is in the client's plugins folder");
    }
    if components
        .iter()
        .any(|c| c.starts_with("easyanticheat") || c.starts_with("eossdk"))
    {
        return Some("is an anti-cheat file");
    }
    if components.len() == 1
        && last.ends_with(".txt")
        && (last.contains("license") || last.contains("notice"))
    {
        return Some("is a license text of the client");
    }
    if components.len() == 1
        && [IDENTITY_FILE, PACK_IDENTITY_FILE]
            .iter()
            .any(|reserved| windows_key(reserved) == last)
    {
        return Some("is reserved for the launcher");
    }
    None
}

/// A pack path: [`v2_checked_name`], no wildcard or character Windows forbids in a name, and not
/// in the [`client_scope`]. Returns the normalized path.
fn pack_path(path: &str) -> Result<String, String> {
    let name = v2_checked_name(path)?;
    if name.contains(['*', '?', '<', '>', '|', '"']) {
        return Err(format!(
            "{path:?} holds a wildcard or a forbidden character"
        ));
    }
    if name.split('\\').any(is_short_name) {
        return Err(format!(
            "{path:?} holds an 8.3 short name, which can alias another file"
        ));
    }
    match client_scope(&name) {
        Some(reason) => Err(format!("{path:?} {reason}: not allowed in a pack")),
        None => Ok(name),
    }
}

/// A component shaped like a Windows 8.3 short name (`PLUGIN~1`, `SKIRMI~1.SCB`): its stem ends
/// in `~` and digits, so it can name another folder or file (`plugins\`, `EasyAntiCheat\`).
fn is_short_name(component: &str) -> bool {
    let stem = component
        .rsplit_once('.')
        .map_or(component, |(stem, _)| stem);
    stem.rsplit_once('~')
        .is_some_and(|(_, digits)| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// The pack scope (3.2, 3.4, 5.2) of every file of a pack release and its `exclude` entries
/// (exact paths, or `dir/**`). Excludes are refused for every pack but [`GENERALS_ONLINE`].
/// Returns the normalized excludes (`dir\**`).
pub fn check_scope<'a>(
    pack: &str,
    files: impl IntoIterator<Item = &'a FileEntry>,
    exclude: &[String],
) -> Result<Vec<String>, String> {
    for file in files {
        pack_path(&file.path)?;
    }
    if !exclude.is_empty() && pack != GENERALS_ONLINE {
        return Err(format!("only {GENERALS_ONLINE} may exclude files"));
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(exclude.len());
    for entry in exclude {
        let (path, all) = match entry
            .strip_suffix("/**")
            .or_else(|| entry.strip_suffix("\\**"))
        {
            Some(dir) => (dir, true),
            None => (entry.as_str(), false),
        };
        let name = pack_path(path).map_err(|e| format!("exclude {entry:?}: {e}"))?;
        let normalized = if all { format!("{name}\\**") } else { name };
        if seen.insert(windows_key(&normalized)) {
            out.push(normalized);
        }
    }
    Ok(out)
}

/// Variant and option ids are safe segments, unique among the variants (and among the options);
/// a variant's `fits` has `min_height <= max_height`.
pub fn check_sets(variants: &[FileSet], options: &[FileSet]) -> Result<(), String> {
    for (what, sets) in [("variant", variants), ("option", options)] {
        let mut ids = HashSet::new();
        for set in sets {
            if !safe_segment(&set.id) {
                return Err(format!("{what} id {:?} is not safe", set.id));
            }
            if !ids.insert(set.id.to_ascii_lowercase()) {
                return Err(format!("{what} {:?} is listed twice", set.id));
            }
            if let Some(fits) = set.fits
                && fits.min_height > fits.max_height
            {
                return Err(format!("{what} {:?} fits no height", set.id));
            }
        }
    }
    Ok(())
}

// ---- selection (5.2) --------------------------------------------------------------------------

/// What the player chose for one pack (Options; B3 stores it).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackChoice {
    /// A pinned variant id; ignored when the release has no such variant.
    #[serde(default)]
    pub variant: Option<String>,
    /// Options the player turned on (`true`) or off (`false`); the rest keep their `default`.
    #[serde(default)]
    pub options: BTreeMap<String, bool>,
}

/// The variant and options installed for one pack release.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    pub variant: Option<String>,
    /// Sorted option ids.
    pub options: Vec<String>,
}

impl Selection {
    /// The release folder's name: `<id>` for the plain choice, else `<id>+<12 hex>` from the
    /// SHA-256 of the choice (stable; `+` cannot appear in an id, so it never names another
    /// release).
    pub fn folder_name(&self, id: &str) -> String {
        if self.variant.is_none() && self.options.is_empty() {
            return id.to_owned();
        }
        let mut options = self.options.clone();
        options.sort();
        let canonical = format!(
            "variant={}\noptions={}",
            self.variant.as_deref().unwrap_or(""),
            options.join(",")
        );
        let hash = fsutil::sha256_hex_upper(canonical.as_bytes()).to_ascii_lowercase();
        format!("{id}+{}", &hash[..12])
    }

    /// The files this selection installs: the release's, the variant's, then the options'.
    pub fn files<'a>(&self, release: &'a PackRelease) -> Result<Vec<&'a FileEntry>, InstallError> {
        let unknown = |what: &str, id: &str| {
            InstallError::Unsafe(format!(
                "pack {} {} has no {what} {id:?}",
                release.name, release.id
            ))
        };
        let mut files: Vec<&FileEntry> = release.files.iter().collect();
        match (&self.variant, release.variants.is_empty()) {
            (None, true) => {}
            (Some(id), false) => {
                let set = release
                    .variants
                    .iter()
                    .find(|set| &set.id == id)
                    .ok_or_else(|| unknown("variant", id))?;
                files.extend(&set.files);
            }
            (None, false) => return Err(unknown("variant", "(none)")),
            (Some(id), true) => return Err(unknown("variant", id)),
        }
        for id in &self.options {
            let set = release
                .options
                .iter()
                .find(|set| &set.id == id)
                .ok_or_else(|| unknown("option", id))?;
            files.extend(&set.files);
        }
        Ok(files)
    }
}

/// How far `height` is from a variant's `fits` (0 inside it; no `fits` is farthest).
fn distance(set: &FileSet, height: u32) -> u64 {
    match set.fits {
        None => u64::MAX,
        Some(fits) if height < fits.min_height => u64::from(fits.min_height - height),
        Some(fits) if height > fits.max_height => u64::from(height - fits.max_height),
        Some(_) => 0,
    }
}

/// The variant and options to install (5.2): a pinned variant that exists wins; else the first
/// variant whose `fits` holds `height` (inclusive); else the nearest by height (the first on a
/// tie; a variant without `fits` only when none has one). Options: the player's choice, else
/// `default`.
pub fn select(release: &PackRelease, height: u32, choice: &PackChoice) -> Selection {
    let pinned = choice
        .variant
        .as_ref()
        .and_then(|id| release.variants.iter().find(|set| &set.id == id));
    let variant = pinned
        .or_else(|| {
            release
                .variants
                .iter()
                .enumerate()
                .min_by_key(|(index, set)| (distance(set, height), *index))
                .map(|(_, set)| set)
        })
        .map(|set| set.id.clone());
    let options: BTreeSet<String> = release
        .options
        .iter()
        .filter(|set| choice.options.get(&set.id).copied().unwrap_or(set.default))
        .map(|set| set.id.clone())
        .collect();
    Selection {
        variant,
        options: options.into_iter().collect(),
    }
}

// ---- folders (6.4) ------------------------------------------------------------------------------

/// `packs\<name>\current.json`, and the identity file of a complete pack folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackRecord {
    pub id: String,
    /// The SHA-256 of the pack manifest's exact bytes (lowercase hex).
    pub sha256: String,
    /// The release folder's name ([`Selection::folder_name`]).
    pub folder: String,
    #[serde(default)]
    pub variant: Option<String>,
    #[serde(default)]
    pub options: Vec<String>,
}

impl PackRecord {
    pub fn selection(&self) -> Selection {
        Selection {
            variant: self.variant.clone(),
            options: self.options.clone(),
        }
    }

    /// Safe ids, a 64-digit hash, and a folder name that is exactly the one of its choice.
    fn valid(self) -> Option<Self> {
        let ids_safe = safe_segment(&self.id)
            && is_hex(&self.sha256, 64)
            && self.variant.as_deref().is_none_or(safe_segment)
            && self.options.iter().all(|id| safe_segment(id));
        (ids_safe && self.folder == self.selection().folder_name(&self.id)).then_some(self)
    }
}

fn read_record(path: &Path) -> Option<PackRecord> {
    let bytes = fsutil::read_limited(path, 64 * 1024).ok()?;
    serde_json::from_slice::<PackRecord>(&bytes).ok()?.valid()
}

fn write_record(path: &Path, record: &PackRecord) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(record).map_err(io::Error::other)?;
    fsutil::atomic_write(path, &json)
}

/// The release folders of one pack of one game, `packs\<game>\<name>\`.
#[derive(Clone, Debug)]
pub struct PackFolders {
    root: PathBuf,
    dir: PathBuf,
    clients: PathBuf,
    game: V2Game,
    name: String,
}

impl PackFolders {
    /// `name` must be a safe segment (the pointer's pack name); `game` is the pointer's game.
    pub fn new(paths: &AppPaths, game: V2Game, name: &str) -> Result<Self, InstallError> {
        if !safe_segment(name) {
            return Err(InstallError::Unsafe(format!("{name:?} is not a pack name")));
        }
        Ok(Self {
            root: paths.local_root().to_path_buf(),
            dir: paths.pack_folders().join(game.machine_name()).join(name),
            clients: paths.client_folders(),
            game,
            name: name.to_owned(),
        })
    }

    /// The game the pack belongs to.
    pub fn game(&self) -> V2Game {
        self.game
    }

    /// The pack's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// `packs\<game>\<name>\`.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// `packs\<name>\current.json`.
    pub fn current_file(&self) -> PathBuf {
        self.dir.join(CURRENT_FILE)
    }

    /// `packs\<name>\<folder>\`.
    pub fn folder(&self, folder: &str) -> PathBuf {
        self.dir.join(folder)
    }

    /// `packs\<name>\.<folder>.partial\`: a folder being built.
    pub fn partial(&self, folder: &str) -> PathBuf {
        self.dir.join(format!(".{folder}.partial"))
    }

    fn guard(&self, path: &Path) -> Result<(), InstallError> {
        Ok(guard(&self.root, path)?)
    }

    fn remove(&self, path: &Path, store: &ObjectStore) -> Result<(), InstallError> {
        if exists(path) {
            remove_tree(&self.root, path)?;
            store.protect()?;
        }
        Ok(())
    }

    /// The release `current.json` names, if it is valid.
    pub fn current(&self) -> Option<PackRecord> {
        self.guard(&self.current_file()).ok()?;
        read_record(&self.current_file())
    }

    /// The release a complete folder holds (its identity file names this folder); `None` when
    /// it is missing, a link or incomplete.
    pub fn complete(&self, folder: &str) -> Option<PackRecord> {
        let path = self.folder(folder);
        let file = path.join(PACK_IDENTITY_FILE);
        self.guard(&file).ok()?;
        is_folder(&path)
            .then(|| read_record(&file))
            .flatten()
            .filter(|record| record.folder == folder)
    }

    /// Builds the release folder of `release` with `selection` (6.4 steps 1-3, without
    /// `current.json`). A complete folder with the same identity is reused untouched. Returns the
    /// folder's record.
    pub fn build(
        &self,
        store: &ObjectStore,
        release: &PackRelease,
        selection: &Selection,
        cancel: &Cancel,
    ) -> Result<(PackRecord, BuildReport), InstallError> {
        self.build_with(store, release, selection, cancel, &|from, to| {
            fs::hard_link(from, to)
        })
    }

    pub(super) fn build_with(
        &self,
        store: &ObjectStore,
        release: &PackRelease,
        selection: &Selection,
        cancel: &Cancel,
        link: Linker<'_>,
    ) -> Result<(PackRecord, BuildReport), InstallError> {
        if release.name != self.name {
            return Err(InstallError::Unsafe(format!(
                "pack {} is not {}",
                release.name, self.name
            )));
        }
        check_scope(&release.name, release_files(release), &release.exclude)
            .map_err(InstallError::Unsafe)?;
        let record = PackRecord {
            id: release.id.clone(),
            sha256: release.manifest_sha256.to_ascii_lowercase(),
            folder: selection.folder_name(&release.id),
            variant: selection.variant.clone(),
            options: selection.options.clone(),
        }
        .valid()
        .ok_or_else(|| {
            InstallError::Unsafe(format!("{:?} is not a pack release id", release.id))
        })?;
        let files = selection.files(release)?;
        let (target, partial) = (self.folder(&record.folder), self.partial(&record.folder));
        self.guard(&target)?;
        self.guard(&partial)?;
        check_cancel(cancel)?;
        if exists(&target) {
            if self.complete(&record.folder).as_ref() == Some(&record) {
                return Ok((record, BuildReport::default()));
            }
            // Windows reads `REL-A` and `rel-a.` as the folder `rel-a`: compare as it does.
            if self
                .current()
                .is_some_and(|current| windows_key(&current.folder) == windows_key(&record.folder))
            {
                return Err(InstallError::Integrity(format!(
                    "the installed pack folder {} holds other content than {} {}",
                    target.display(),
                    release.name,
                    release.id
                )));
            }
            // Not complete, or another manifest under the same id, and not in use: rebuild.
            self.remove(&target, store)?;
        }
        self.remove(&partial, store)?;
        fs::create_dir_all(&partial)?;
        self.guard(&partial)?;
        let report = populate(
            &self.root,
            store,
            &partial,
            files,
            &[PACK_IDENTITY_FILE, IDENTITY_FILE],
            cancel,
            link,
        )?;
        check_cancel(cancel)?;
        let identity = partial.join(PACK_IDENTITY_FILE);
        write_record(&identity, &record)?;
        make_read_only(&identity)?;
        fs::rename(&partial, &target)?;
        Ok((record, report))
    }

    /// Points `current.json` at the complete folder `folder` (6.4 step 3; also rollback to a
    /// kept folder), atomically. Refused, with nothing changed, while a process runs from any
    /// client folder (`client\`, every channel and kept release): the game loads the packs.
    /// Returns the record it replaced.
    pub fn switch(
        &self,
        folder: &str,
        processes: &dyn ClientProcesses,
    ) -> Result<Option<PackRecord>, InstallError> {
        let file = self.current_file();
        self.guard(&file)?;
        let record = self.complete(folder).ok_or(InstallError::NotComplete)?;
        if processes.runs_from(&self.clients) {
            return Err(InstallError::GameRunning);
        }
        let previous = self.current();
        write_record(&file, &record)?;
        Ok(previous)
    }

    /// Puts `current.json` back to `previous` (or removes it when there was none), after a
    /// failed install of several packs; the process check already passed.
    pub(super) fn restore(&self, previous: Option<&PackRecord>) -> Result<(), InstallError> {
        let file = self.current_file();
        self.guard(&file)?;
        match previous {
            Some(record) => write_record(&file, record)?,
            None => remove_tree(&self.root, &file)?,
        }
        Ok(())
    }

    /// Start-up recovery: deletes every `.<folder>.partial\` (an interrupted build). Complete
    /// folders and `current.json` are never touched. Returns how many were deleted.
    pub fn recover(&self, store: &ObjectStore) -> Result<usize, InstallError> {
        self.guard(&self.dir)?;
        let mut removed = 0;
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Ok(0);
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') && name.ends_with(".partial") {
                let path = entry.path();
                if fsutil::is_reparse_point(&path)? {
                    log::warning(
                        AREA,
                        &format!("{} is a link; it is not recovered", path.display()),
                    );
                    continue;
                }
                self.remove(&path, store)?;
                removed += 1;
            }
        }
        Ok(removed)
    }
}

/// Every file of a pack release (its own, every variant's, every option's).
pub(super) fn release_files(release: &PackRelease) -> impl Iterator<Item = &FileEntry> {
    let sets = release.variants.iter().chain(&release.options);
    release.files.iter().chain(sets.flat_map(|set| &set.files))
}
