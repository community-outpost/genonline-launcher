//! Content packs of the delivery format, which the Workbench offers: the community patch as a
//! data pack, map packs, add-ons such as Control Bar Pro and client plugins such as the EOS plugin.
//! They are published next to the clients, share the store and are signed with the same keys.
//!
//! `v1/packs/<channel>/<game>.json` is the signed index of a channel's data and plugin packs,
//! because the community patch can differ between live and test and a plugin belongs to one client
//! release. `v1/packs/<game>/global.json` is the signed index of the game's map packs and add-ons,
//! the same for every channel. Each entry has its release, the hash of its manifest, its own
//! sequence and the title and summary the Workbench shows.
//! `v1/packs/<game>/<name>/<release>/manifest.json` is the signed manifest of one pack release. A
//! data pack and an add-on hold one archive. A map pack holds `<map folder>/<file>` entries that go
//! into the Maps folder of the player's game data, and a record of what it placed lets an update
//! remove only the unchanged files it placed itself. A plugin holds the files of
//! `plugins/<name>/`, which the anti-cheat catalog of its client release lists.

use super::{
    Bucket, ContentKeys, DeliveryError, FILE_LIMIT, FORMAT, MAX_FILES, PREFIX, TOTAL_LIMIT,
    fetch_file, format::FileEntry, format::channel_name, format::is_safe_path, is_current,
    is_release_id,
};
use crate::{
    game::{datapacks, detect::Game},
    platform::fsutil,
    settings::json::Channel,
    updater::Cancel,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackKind {
    Data,
    Maps,
    /// One optional archive the new client loads before the baseline, such as Control Bar Pro.
    Addon,
    /// The files of one client plugin, for the client release whose catalog lists them.
    Plugin,
}

impl PackKind {
    /// Data packs and plugins are per channel, maps and add-ons the same on every channel.
    pub fn per_channel(self) -> bool {
        matches!(self, PackKind::Data | PackKind::Plugin)
    }
}

/// One pack of a channel's index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackRef {
    pub name: String,
    pub kind: PackKind,
    pub release: String,
    pub manifest_sha256: String,
    /// Grows with every release of this pack on the channel.
    pub sequence: u64,
    /// The name the Workbench shows, which an older index does not have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// A map pack every profile keeps on, such as the maps QuickMatch plays.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackIndex {
    pub format: u32,
    pub packs: Vec<PackRef>,
}

impl PackIndex {
    pub fn get(&self, name: &str) -> Option<&PackRef> {
        self.packs.iter().find(|pack| pack.name == name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackManifest {
    pub format: u32,
    pub kind: PackKind,
    pub game: String,
    pub name: String,
    pub release: String,
    pub files: Vec<FileEntry>,
    /// A plugin's client release, whose anti-cheat catalog lists the plugin's files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_release: Option<String>,
}

/// The files a plugin may carry: its code and its signed manifest.
const PLUGIN_EXTENSIONS: [&str; 4] = ["dll", "manifest", "minisig", "json"];

/// The files a map pack may carry, none of which the game or Windows runs as code. A `.wak` holds
/// the wave tracks of the map's shores.
const MAP_EXTENSIONS: [&str; 6] = ["map", "tga", "ini", "str", "txt", "wak"];

/// A pack name is a folder and file name token: lowercase letters, digits and `_`.
pub fn is_pack_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// The index of the map packs and add-ons of `game`, which every channel shares.
pub fn global_index_key(game: Game) -> String {
    format!("{PREFIX}/packs/{}/global.json", game.machine_name())
}

/// The index a pack of `kind` is listed in: the channel's for data packs and plugins, the game's
/// for maps and add-ons.
pub fn index_key_for(kind: PackKind, game: Game, channel: Option<Channel>) -> Option<String> {
    match (kind.per_channel(), channel) {
        (true, Some(channel)) => Some(index_key(game, channel)),
        (false, None) => Some(global_index_key(game)),
        _ => None,
    }
}

pub fn index_key(game: Game, channel: Channel) -> String {
    format!(
        "{PREFIX}/packs/{}/{}.json",
        channel_name(channel),
        game.machine_name()
    )
}

pub fn manifest_key(game: Game, name: &str, release: &str) -> String {
    format!(
        "{PREFIX}/packs/{}/{name}/{release}/manifest.json",
        game.machine_name()
    )
}

impl PackManifest {
    /// The rules every pack release meets, which the publisher enforces as well.
    pub fn validate(
        &self,
        game: Game,
        name: &str,
        release: &str,
        kind: PackKind,
    ) -> Result<(), String> {
        if self.format != FORMAT {
            return Err("unknown manifest format".to_owned());
        }
        if self.game != game.machine_name()
            || self.name != name
            || self.release != release
            || self.kind != kind
        {
            return Err("the manifest is for another pack or release".to_owned());
        }
        if self.files.is_empty() || self.files.len() > MAX_FILES {
            return Err("the pack lists no files or too many".to_owned());
        }
        let mut seen = HashSet::new();
        let mut total = 0u64;
        for file in &self.files {
            if !is_safe_path(&file.path)
                || !fsutil::is_hex(&file.sha256, 64)
                || file.size > FILE_LIMIT
            {
                return Err(format!("bad entry {}", file.path));
            }
            if !seen.insert(file.path.to_ascii_lowercase()) {
                return Err(format!("{} is listed twice", file.path));
            }
            total += file.size;
            let extension = file
                .path
                .rsplit_once('.')
                .map(|(_, extension)| extension.to_ascii_lowercase())
                .unwrap_or_default();
            match kind {
                PackKind::Data | PackKind::Addon => {
                    if file.path.contains('/') || !matches!(extension.as_str(), "big" | "gpk") {
                        return Err(format!("{} is not a data archive", file.path));
                    }
                }
                PackKind::Plugin => {
                    let segments: Vec<&str> = file.path.split('/').collect();
                    if segments.len() != 3
                        || !segments[0].eq_ignore_ascii_case("plugins")
                        || segments[1] != name
                        || !PLUGIN_EXTENSIONS.contains(&extension.as_str())
                    {
                        return Err(format!("{} is not a file of plugins/{name}", file.path));
                    }
                }
                PackKind::Maps => {
                    if file.path.split('/').count() != 2
                        || !MAP_EXTENSIONS.contains(&extension.as_str())
                    {
                        return Err(format!("{} is not a file of a map folder", file.path));
                    }
                }
            }
        }
        if matches!(kind, PackKind::Data | PackKind::Addon) && self.files.len() != 1 {
            return Err("a data pack holds exactly one archive".to_owned());
        }
        match (&self.client_release, kind) {
            (Some(release), PackKind::Plugin) if is_release_id(release) => {}
            (None, PackKind::Plugin) | (Some(_), PackKind::Plugin) => {
                return Err("a plugin names the client release whose catalog lists it".to_owned());
            }
            (Some(_), _) => return Err("only a plugin names a client release".to_owned()),
            (None, _) => {}
        }
        if total > TOTAL_LIMIT {
            return Err("the pack is larger than allowed".to_owned());
        }
        Ok(())
    }
}

/// The bucket and the content keys of the configuration, the same the client update reads.
pub fn configured(
    delivery: &crate::settings::config::Delivery,
) -> Result<(super::HttpBucket, ContentKeys), DeliveryError> {
    Ok((
        super::HttpBucket::new(&delivery.base_urls)?,
        ContentKeys::parse(&delivery.content_keys)?,
    ))
}

/// The signed index of the data and plugin packs of `game` on `channel`.
pub fn read_index(
    bucket: &dyn Bucket,
    keys: &ContentKeys,
    game: Game,
    channel: Channel,
) -> Result<PackIndex, DeliveryError> {
    read_index_at(bucket, keys, &index_key(game, channel), true)
}

/// The signed index of the map packs and add-ons of `game`, the same on every channel.
pub fn read_global_index(
    bucket: &dyn Bucket,
    keys: &ContentKeys,
    game: Game,
) -> Result<PackIndex, DeliveryError> {
    read_index_at(bucket, keys, &global_index_key(game), false)
}

/// A channel index lists only per channel kinds and the game's index only the others.
fn read_index_at(
    bucket: &dyn Bucket,
    keys: &ContentKeys,
    key: &str,
    per_channel: bool,
) -> Result<PackIndex, DeliveryError> {
    let bytes = bucket.read_signed(keys, key)?;
    #[derive(Deserialize)]
    struct Format {
        format: u32,
    }
    // A newer format may change every other field, so its number is read on its own first.
    if let Ok(Format { format }) = serde_json::from_slice(&bytes)
        && format > FORMAT
    {
        return Err(DeliveryError::Unsupported(format));
    }
    let index: PackIndex = serde_json::from_slice(&bytes)
        .map_err(|error| DeliveryError::Invalid(format!("not a pack index: {error}")))?;
    let valid = index.format == FORMAT
        && index.packs.iter().all(|pack| {
            pack.kind.per_channel() == per_channel
                && is_pack_name(&pack.name)
                && is_release_id(&pack.release)
                && fsutil::is_hex(&pack.manifest_sha256, 64)
        });
    if !valid {
        return Err(DeliveryError::Invalid(
            "the pack index is not valid".to_owned(),
        ));
    }
    Ok(index)
}

/// The manifest `pack` names, after its signature and its hash checked out.
pub fn read_manifest(
    bucket: &dyn Bucket,
    keys: &ContentKeys,
    game: Game,
    pack: &PackRef,
) -> Result<PackManifest, DeliveryError> {
    let bytes = bucket.read_signed(keys, &manifest_key(game, &pack.name, &pack.release))?;
    if !fsutil::sha256_hex_upper(&bytes).eq_ignore_ascii_case(&pack.manifest_sha256) {
        return Err(DeliveryError::Invalid(
            "the pack manifest is not the one the index names".to_owned(),
        ));
    }
    let manifest: PackManifest = serde_json::from_slice(&bytes)
        .map_err(|error| DeliveryError::Invalid(format!("not a pack manifest: {error}")))?;
    manifest
        .validate(game, &pack.name, &pack.release, pack.kind)
        .map_err(DeliveryError::Invalid)?;
    Ok(manifest)
}

/// The archive path of a data pack release below a game folder.
pub fn data_archive(game_folder: &Path, name: &str, release: &str) -> PathBuf {
    datapacks::pack_archive(
        game_folder,
        &datapacks::PackName {
            name: name.to_owned(),
            version: release.to_owned(),
        },
    )
}

/// Puts the archive of a data pack release below `game_folder`, downloading it when it is not
/// there yet, and returns its SHA-256 in upper case.
pub fn install_data(
    bucket: &dyn Bucket,
    manifest: &PackManifest,
    game_folder: &Path,
    cancel: &Cancel,
) -> Result<String, DeliveryError> {
    let entry = manifest
        .files
        .first()
        .ok_or_else(|| DeliveryError::Invalid("the data pack is empty".to_owned()))?;
    let archive = data_archive(game_folder, &manifest.name, &manifest.release);
    if !is_current(&archive, entry) {
        if let Some(parent) = archive.parent() {
            fs::create_dir_all(parent)?;
        }
        fetch_file(bucket, entry, &archive, cancel, &mut |_| {})?;
    }
    Ok(entry.sha256.to_ascii_uppercase())
}

/// Installs a plugin release into `plugins\<name>\` of a client version folder: files that are not
/// current are downloaded, and files the release does not list are removed, because the game
/// refuses a plugin folder with a file its manifest does not name. Returns the files written.
pub fn install_plugin(
    bucket: &dyn Bucket,
    manifest: &PackManifest,
    version_folder: &Path,
    cancel: &Cancel,
) -> Result<usize, DeliveryError> {
    let folder = plugin_folder(version_folder, &manifest.name)?;
    fs::create_dir_all(&folder)?;
    let mut written = 0;
    for entry in &manifest.files {
        let target = fsutil::resolve_below(version_folder, &entry.path)
            .map_err(|error| DeliveryError::Invalid(format!("{}: {error}", entry.path)))?;
        if !is_current(&target, entry) {
            fetch_file(bucket, entry, &target, cancel, &mut |_| {})?;
            written += 1;
        }
    }
    let listed: HashSet<String> = manifest
        .files
        .iter()
        .filter_map(|entry| Some(entry.path.rsplit('/').next()?.to_ascii_lowercase()))
        .collect();
    for item in fs::read_dir(&folder)? {
        let item = item?;
        let name = item.file_name().to_string_lossy().to_ascii_lowercase();
        if !listed.contains(&name) {
            if item.file_type()?.is_dir() {
                fs::remove_dir_all(item.path())?;
            } else {
                fs::remove_file(item.path())?;
            }
        }
    }
    Ok(written)
}

/// Removes a plugin the Workbench installed from a client version folder.
pub fn remove_plugin(version_folder: &Path, name: &str) -> Result<(), DeliveryError> {
    let folder = plugin_folder(version_folder, name)?;
    match fs::remove_dir_all(&folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// `plugins\<name>\` of a version folder, refused when a link is on the way.
fn plugin_folder(version_folder: &Path, name: &str) -> Result<PathBuf, DeliveryError> {
    if !is_pack_name(name) {
        return Err(DeliveryError::Invalid(format!(
            "{name} is not a plugin name"
        )));
    }
    let folder = version_folder.join("plugins").join(name);
    fsutil::ensure_no_reparse_below(version_folder, &folder)
        .map_err(|error| DeliveryError::Invalid(format!("plugins/{name}: {error}")))?;
    Ok(folder)
}

/// What a map pack placed, kept beside the launcher's settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapRecord {
    pub release: String,
    pub sequence: u64,
    pub files: Vec<FileEntry>,
}

impl MapRecord {
    pub fn read(path: &Path) -> Option<Self> {
        let bytes = fsutil::read_limited(path, 4 << 20).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn write(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fsutil::atomic_write(
            path,
            &serde_json::to_vec_pretty(self).map_err(io::Error::other)?,
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MapsInstalled {
    pub written: usize,
    pub removed: usize,
    /// Files the pack lists that a file of the player's own is in the way of, which stay as they are.
    pub kept: Vec<String>,
}

fn file_hash(path: &Path) -> Option<String> {
    fsutil::sha256_file_hex_upper(path).ok()
}

/// Removes the files of `old` that the pack placed and nobody changed since, then map folders
/// that are left empty.
fn remove_placed(maps_dir: &Path, old: &[FileEntry], keep: &HashSet<String>) -> usize {
    let mut removed = 0;
    for entry in old
        .iter()
        .filter(|e| !keep.contains(&e.path.to_ascii_lowercase()))
    {
        let Ok(target) = fsutil::resolve_below(maps_dir, &entry.path) else {
            continue;
        };
        if fsutil::ensure_no_reparse_below(maps_dir, &target).is_err() {
            continue;
        }
        if file_hash(&target).is_some_and(|hash| hash.eq_ignore_ascii_case(&entry.sha256))
            && fs::remove_file(&target).is_ok()
        {
            removed += 1;
            if let Some(folder) = target.parent()
                && folder != maps_dir
            {
                let _ = fs::remove_dir(folder);
            }
        }
    }
    removed
}

/// Installs a map pack release into `maps_dir`. A file of the player's own in the way is never
/// overwritten, and files of the previous release that are gone from this one are removed when
/// they are unchanged. The record at `record_path` lists what the pack placed afterwards.
pub fn install_maps(
    bucket: &dyn Bucket,
    manifest: &PackManifest,
    sequence: u64,
    maps_dir: &Path,
    record_path: &Path,
    cancel: &Cancel,
) -> Result<MapsInstalled, DeliveryError> {
    let old = MapRecord::read(record_path).unwrap_or_default();
    let placed_before: HashMap<String, &str> = old
        .files
        .iter()
        .map(|entry| (entry.path.to_ascii_lowercase(), entry.sha256.as_str()))
        .collect();
    fs::create_dir_all(maps_dir)?;
    let mut result = MapsInstalled::default();
    let mut placed = Vec::new();
    for entry in &manifest.files {
        let target = fsutil::resolve_below(maps_dir, &entry.path)
            .map_err(|error| DeliveryError::Invalid(format!("{}: {error}", entry.path)))?;
        fsutil::ensure_no_reparse_below(maps_dir, &target)
            .map_err(|error| DeliveryError::Invalid(format!("{}: {error}", entry.path)))?;
        if is_current(&target, entry) {
            placed.push(entry.clone());
            continue;
        }
        if let Some(current) = file_hash(&target) {
            let ours = placed_before
                .get(&entry.path.to_ascii_lowercase())
                .is_some_and(|hash| hash.eq_ignore_ascii_case(&current));
            if !ours {
                result.kept.push(entry.path.clone());
                continue;
            }
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fetch_file(bucket, entry, &target, cancel, &mut |_| {})?;
        result.written += 1;
        placed.push(entry.clone());
    }
    let listed: HashSet<String> = manifest
        .files
        .iter()
        .map(|entry| entry.path.to_ascii_lowercase())
        .collect();
    result.removed = remove_placed(maps_dir, &old.files, &listed);
    MapRecord {
        release: manifest.release.clone(),
        sequence,
        files: placed,
    }
    .write(record_path)?;
    Ok(result)
}

fn record_path(records: &Path, name: &str) -> PathBuf {
    records.join(format!("{name}.json"))
}

/// The names of the map packs that have a record in `records`.
fn recorded_packs(records: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(records) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let stem = name.strip_suffix(".json")?;
            is_pack_name(stem).then(|| stem.to_owned())
        })
        .collect()
}

/// The folder names below `Maps` of every map a map pack placed, in lower case.
pub fn placed_map_folders(records: &Path) -> HashSet<String> {
    recorded_packs(records)
        .into_iter()
        .filter_map(|name| MapRecord::read(&record_path(records, &name)))
        .flat_map(|record| record.files)
        .filter_map(|entry| Some(entry.path.split('/').next()?.to_lowercase()))
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MapSync {
    /// The packs installed or updated, with what each did.
    pub installed: Vec<(String, MapsInstalled)>,
    /// The packs the index no longer lists, removed.
    pub removed: Vec<String>,
}

/// Every file the record lists is still in `maps_dir` with the size and hash it has.
fn record_complete(maps_dir: &Path, record: &MapRecord) -> bool {
    record.files.iter().all(|entry| {
        let Ok(target) = fsutil::resolve_below(maps_dir, &entry.path) else {
            return false;
        };
        fsutil::ensure_no_reparse_below(maps_dir, &target).is_ok() && is_current(&target, entry)
    })
}

/// Brings the map packs of `game` in line with its signed map index, whichever channel is chosen:
/// a wanted pack whose record names another release, or whose files are missing or altered,
/// installs, and a pack the player removed or the index no longer lists goes. `records` is the
/// folder of the records, one `<pack>.json` each.
pub fn sync_maps(
    bucket: &dyn Bucket,
    keys: &ContentKeys,
    game: Game,
    maps_dir: &Path,
    records: &Path,
    wanted: &dyn Fn(&PackRef) -> bool,
    cancel: &Cancel,
) -> Result<MapSync, DeliveryError> {
    let index = read_global_index(bucket, keys, game)?;
    let mut sync = MapSync::default();
    let listed: Vec<&PackRef> = index
        .packs
        .iter()
        .filter(|pack| pack.kind == PackKind::Maps && wanted(pack))
        .collect();
    for pack in &listed {
        let record = record_path(records, &pack.name);
        if MapRecord::read(&record).is_some_and(|old| {
            old.release == pack.release
                && old.sequence == pack.sequence
                && record_complete(maps_dir, &old)
        }) {
            continue;
        }
        let manifest = read_manifest(bucket, keys, game, pack)?;
        let installed = install_maps(bucket, &manifest, pack.sequence, maps_dir, &record, cancel)?;
        sync.installed.push((pack.name.clone(), installed));
    }
    for name in recorded_packs(records) {
        if !listed.iter().any(|pack| pack.name == name) {
            remove_maps(maps_dir, &record_path(records, &name))?;
            sync.removed.push(name);
        }
    }
    Ok(sync)
}

/// A map pack the index no longer lists: its unchanged files and its record go.
pub fn remove_maps(maps_dir: &Path, record_path: &Path) -> io::Result<usize> {
    let Some(old) = MapRecord::read(record_path) else {
        return Ok(0);
    };
    let removed = remove_placed(maps_dir, &old.files, &HashSet::new());
    fs::remove_file(record_path)?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str) -> FileEntry {
        FileEntry {
            path: path.to_owned(),
            sha256: "a".repeat(64),
            size: 10,
            executable: false,
        }
    }

    fn manifest(kind: PackKind, files: &[&str]) -> PackManifest {
        PackManifest {
            format: FORMAT,
            kind,
            game: "zerohour".to_owned(),
            name: "pack".to_owned(),
            release: "1.0.1".to_owned(),
            files: files.iter().map(|path| entry(path)).collect(),
            client_release: None,
        }
    }

    #[test]
    fn a_data_pack_holds_one_archive_and_a_map_pack_only_map_files() {
        let check = |m: PackManifest, kind| m.validate(Game::ZeroHour, "pack", "1.0.1", kind);
        assert!(check(manifest(PackKind::Data, &["patch.big"]), PackKind::Data).is_ok());
        assert!(
            check(
                manifest(PackKind::Data, &["a.big", "b.big"]),
                PackKind::Data
            )
            .is_err()
        );
        assert!(
            check(
                manifest(PackKind::Data, &["data/patch.big"]),
                PackKind::Data
            )
            .is_err()
        );
        assert!(check(manifest(PackKind::Data, &["patch.dll"]), PackKind::Data).is_err());
        assert!(
            check(
                manifest(
                    PackKind::Maps,
                    &[
                        "Tournament Desert/Tournament Desert.map",
                        "Tournament Desert/Tournament Desert.tga"
                    ]
                ),
                PackKind::Maps
            )
            .is_ok()
        );
        assert!(check(manifest(PackKind::Maps, &["loose.map"]), PackKind::Maps).is_err());
        assert!(check(manifest(PackKind::Maps, &["A/b/c.map"]), PackKind::Maps).is_err());
        assert!(check(manifest(PackKind::Maps, &["A/run.exe"]), PackKind::Maps).is_err());
        assert!(
            check(
                manifest(PackKind::Maps, &["A/a.map", "a/A.MAP"]),
                PackKind::Maps
            )
            .is_err()
        );
        // The kind of the index must match the manifest.
        assert!(check(manifest(PackKind::Data, &["patch.big"]), PackKind::Maps).is_err());
    }

    #[test]
    fn an_addon_is_one_archive_and_a_plugin_its_folder_for_one_client_release() {
        let mut addon = manifest(PackKind::Addon, &["controlbarpro.big"]);
        addon.name = "pack".to_owned();
        assert!(
            addon
                .validate(Game::ZeroHour, "pack", "1.0.1", PackKind::Addon)
                .is_ok()
        );
        let mut plugin = manifest(
            PackKind::Plugin,
            &["plugins/pack/pack.dll", "plugins/pack/plugin.manifest"],
        );
        let check =
            |m: &PackManifest| m.validate(Game::ZeroHour, "pack", "1.0.1", PackKind::Plugin);
        assert!(check(&plugin).is_err(), "a plugin names its client release");
        plugin.client_release = Some("2026.12.0".to_owned());
        assert!(check(&plugin).is_ok());
        plugin.files[0].path = "plugins/other/pack.dll".to_owned();
        assert!(check(&plugin).is_err(), "only its own folder");
        plugin.files[0].path = "plugins/pack/run.exe".to_owned();
        assert!(check(&plugin).is_err(), "no exe");
        addon.client_release = Some("2026.12.0".to_owned());
        assert!(
            addon
                .validate(Game::ZeroHour, "pack", "1.0.1", PackKind::Addon)
                .is_err()
        );
    }

    #[test]
    fn pack_names_are_plain_tokens() {
        for good in ["community_patch", "maps", "tournament_2026"] {
            assert!(is_pack_name(good), "{good}");
        }
        for bad in ["", "_x", "Maps", "a-b", "a/b", "..", &"x".repeat(65)] {
            assert!(!is_pack_name(bad), "{bad}");
        }
    }
}
