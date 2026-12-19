//! The publisher of the delivery format: turns the
//! finished stage folder of one game into a local copy of the bucket, ready to upload. It writes
//! the zstd objects, the release manifest and the channel pointer with the types the launcher
//! reads them with. It uploads nothing, and it signs only through the callback it is given, so the
//! key never enters this module.

use crate::{
    content::replays::local_identity,
    delivery::{
        self, DISABLED_FORMAT, DisabledPointer, FORMAT, Manifest, PREFIX, Pointer,
        format::FileEntry,
        packs::{self, PackIndex, PackKind, PackManifest, PackRef},
        replays::{self, ReplayClient, ReplayData, ReplayIndex, ReplayPatch},
    },
    game::datapacks::COMMUNITY_PATCH,
    game::detect::Game,
    game::retail_media,
    inicheck::{
        client::GameFiles,
        engine::{GENERALS_RETAIL_CRC, RETAIL_CRC, Source},
    },
    platform::{
        execute_permission::ExecutePermission,
        fsutil,
        profile::{self, Profile},
    },
    settings::json::Channel,
};
use std::{
    fmt, fs,
    io::{self, BufWriter},
    path::{Path, PathBuf},
};

pub struct Request<'a> {
    pub game: Game,
    /// A release id: a tag or a `git describe` string, such as `2026.11.0-rc.1-14-g1344fe4de0`.
    pub release: &'a str,
    pub channel: Channel,
    /// The finished stage folder of the game: the files of its game folder.
    pub stage: &'a Path,
    /// The local copy of the bucket. It holds `v1/` and can hold earlier releases.
    pub out: &'a Path,
    /// The pointer's sequence. Without it the current one plus one, or 1 for a new channel.
    pub sequence: Option<u64>,
    /// What the client writes into its replays and which replays it plays, from the build.
    pub replay: Option<crate::content::replays::ReplayIdentity>,
    /// Plugins the Workbench offers on their own: their files stay in the stage folder for the
    /// anti-cheat catalog, which then lists them, and are left out of the release.
    pub store_plugins: &'a [String],
    /// The pointer is stale after this instant. `None` leaves the field out.
    pub expires: Option<chrono::DateTime<chrono::Utc>>,
    /// The oldest launcher (`2026.12.5`) that may install the release. `None` leaves the field out.
    pub min_launcher: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Published {
    pub sequence: u64,
    pub files: usize,
    pub objects_written: usize,
    /// The size of all files of the release before compression.
    pub bytes: u64,
    pub manifest_sha256: String,
    /// Retail Miles and Bink files of the stage folder that were left out of the release.
    pub excluded: Vec<String>,
}

#[derive(Debug)]
pub enum PublishError {
    /// The request or the stage folder cannot be published as it is.
    Invalid(String),
    Io(io::Error),
}

impl fmt::Display for PublishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(detail) => write!(f, "{detail}"),
            Self::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for PublishError {}

impl From<io::Error> for PublishError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

fn invalid(detail: impl Into<String>) -> PublishError {
    PublishError::Invalid(detail.into())
}

/// Signs a document and returns the text of its `.minisig` file.
pub type Sign<'a> = &'a dyn Fn(&[u8]) -> Result<String, String>;

/// Every file below `folder` as a `/` separated path and its full path. A link is refused, so the
/// release holds only what is in the stage folder.
fn list_files(folder: &Path) -> Result<Vec<(String, PathBuf)>, PublishError> {
    let mut found = Vec::new();
    let mut pending = vec![(folder.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = format!("{prefix}{name}");
            let kind = entry.file_type()?;
            if kind.is_symlink() || fsutil::is_reparse_point(&entry.path())? {
                return Err(invalid(format!("{relative} is a link")));
            }
            if kind.is_dir() {
                pending.push((entry.path(), format!("{relative}/")));
            } else {
                found.push((relative, entry.path()));
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Writes `bytes` to `path` unless the file already holds exactly them.
fn write_if_changed(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if fs::read(path).is_ok_and(|current| current == bytes) {
        return Ok(());
    }
    fsutil::atomic_write(path, bytes)
}

/// The object of one file: its zstd frame under the hash of the file. It is written through a
/// temporary file, so an interrupted run leaves no half object. Returns whether it was new.
fn write_object(out: &Path, hash: &str, source: &Path) -> Result<bool, PublishError> {
    let object = out.join(PREFIX).join("store").join(hash);
    if object.is_file() {
        return Ok(false);
    }
    fs::create_dir_all(out.join(PREFIX).join("store"))?;
    let partial = object.with_extension("tmp");
    let result = (|| -> io::Result<()> {
        let target = BufWriter::new(fs::File::create(&partial)?);
        ruzstd::encoding::compress(
            io::BufReader::new(fs::File::open(source)?),
            target,
            ruzstd::encoding::CompressionLevel::Fastest,
        );
        fs::rename(&partial, &object)
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&partial);
        return Err(error.into());
    }
    Ok(true)
}

/// The sequence of the pointer already in the bucket copy, if there is one.
fn current_sequence(pointer: &Path) -> Result<Option<u64>, PublishError> {
    let bytes = match fs::read(pointer) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    // A release pointer and a disabling one both carry the sequence.
    #[derive(serde::Deserialize)]
    struct Sequence {
        sequence: u64,
    }
    let pointer: Sequence = serde_json::from_slice(&bytes)
        .map_err(|error| invalid(format!("the current pointer is not readable: {error}")))?;
    Ok(Some(pointer.sequence))
}

/// The sequence of the next pointer of a channel: `wanted` when it is above the current one,
/// else the current one plus one, or 1 for a new channel.
fn next_sequence(pointer: &Path, wanted: Option<u64>) -> Result<u64, PublishError> {
    match (current_sequence(pointer)?, wanted) {
        (Some(current), Some(wanted)) if wanted <= current => Err(invalid(format!(
            "sequence {wanted} is not above the current {current}"
        ))),
        (_, Some(wanted)) => Ok(wanted),
        (Some(current), None) => Ok(current + 1),
        (None, None) => Ok(1),
    }
}

/// Turns `channel` of `game` off in `out`: its pointer becomes a signed [`DisabledPointer`], so
/// nothing plays on it, not even the old client on Live. Publishing a release turns it on again.
/// Returns the pointer's sequence.
pub fn disable(
    out: &Path,
    game: Game,
    channel: Channel,
    sequence: Option<u64>,
    sign: Option<Sign>,
) -> Result<u64, PublishError> {
    let path = client_document(
        out,
        delivery::pointer_key(profile::Active::CLIENT_FEED, game, channel),
    )?;
    let sequence = next_sequence(&path, sequence)?;
    let pointer = serde_json::to_vec_pretty(&DisabledPointer {
        format: DISABLED_FORMAT,
        disabled: true,
        sequence,
    })
    .map_err(io::Error::other)?;
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    write_signed(&path, &pointer, sign)?;
    Ok(sequence)
}

/// Writes the release into `request.out`: objects, then the manifest, then the pointer last, so a
/// copy that stops half way never names a release that is not there. With `sign` the manifest and
/// the pointer get a `.minisig`, without it the files are written unsigned and any older
/// signature of the same file is removed. A release id is never published twice with different
/// content, and the pointer's sequence only goes up.
pub fn publish(request: &Request, sign: Option<Sign>) -> Result<Published, PublishError> {
    if !delivery::is_release_id(request.release) {
        return Err(invalid(
            "the release id must be 1 to 64 letters, digits or . - _ + and not start with a dot",
        ));
    }
    if request
        .min_launcher
        .is_some_and(|version| crate::updater::selfupdate::Version::parse(version).is_none())
    {
        return Err(invalid(
            "the minimum launcher must be a version such as 2026.12.5",
        ));
    }
    let machine = request.game.machine_name();
    // The catalog of the stage covers the retail media files, but the release must never carry them.
    let store_plugin = |relative: &str| {
        let lower = relative.to_ascii_lowercase();
        request
            .store_plugins
            .iter()
            .any(|name| lower.starts_with(&format!("plugins/{}/", name.to_ascii_lowercase())))
    };
    let (excluded, files): (Vec<_>, Vec<_>) =
        list_files(request.stage)?
            .into_iter()
            .partition(|(relative, _)| {
                retail_media::is_retail_media(relative) || store_plugin(relative)
            });
    let excluded: Vec<String> = excluded.into_iter().map(|(relative, _)| relative).collect();
    if files.is_empty() || files.len() > delivery::MAX_FILES {
        return Err(invalid("the stage folder has no files or too many"));
    }
    let execute_permission = profile::Active::execute_permission();
    let mut entries = Vec::new();
    let mut total = 0u64;
    for (relative, path) in &files {
        if !delivery::format::is_safe_path(relative) {
            return Err(invalid(format!("{relative} is not a plain file name")));
        }
        let size = fs::metadata(path)?.len();
        if size > delivery::FILE_LIMIT {
            return Err(invalid(format!("{relative} is larger than allowed")));
        }
        total += size;
        entries.push(FileEntry {
            path: relative.clone(),
            sha256: fsutil::sha256_file_hex_upper(path)?.to_ascii_lowercase(),
            size,
            executable: execute_permission.is_executable(path)?,
        });
    }
    if total > delivery::TOTAL_LIMIT {
        return Err(invalid("the release is larger than allowed"));
    }
    let exe = request.game.client_exe();
    if !entries.iter().any(|entry| entry.path == exe) {
        return Err(invalid(format!("the stage folder has no {exe}")));
    }

    let feed = profile::Active::CLIENT_FEED;
    let pointer_path = client_document(
        request.out,
        delivery::pointer_key(feed, request.game, request.channel),
    )?;
    let sequence = next_sequence(&pointer_path, request.sequence)?;

    let manifest = serde_json::to_vec_pretty(&Manifest {
        format: FORMAT,
        game: machine.to_owned(),
        release: request.release.to_owned(),
        files: entries.clone(),
        replay: request.replay.clone(),
    })
    .map_err(io::Error::other)?;
    let manifest_path = client_document(
        request.out,
        delivery::manifest_key(feed, request.game, request.release),
    )?;
    if fs::read(&manifest_path).is_ok_and(|existing| existing != manifest) {
        return Err(invalid(format!(
            "release {} is already published with different content",
            request.release
        )));
    }
    let manifest_sha256 = fsutil::sha256_hex_upper(&manifest).to_ascii_lowercase();
    let pointer = serde_json::to_vec_pretty(&Pointer {
        format: FORMAT,
        release: request.release.to_owned(),
        manifest_sha256: manifest_sha256.clone(),
        sequence,
        expires: request.expires,
        min_launcher: request.min_launcher.map(str::to_owned),
    })
    .map_err(io::Error::other)?;

    let mut objects_written = 0;
    for ((_, path), entry) in files.iter().zip(&entries) {
        if write_object(request.out, &entry.sha256, path)? {
            objects_written += 1;
        }
    }
    for (path, bytes) in [(&manifest_path, &manifest), (&pointer_path, &pointer)] {
        write_signed(path, bytes, sign)?;
    }
    Ok(Published {
        sequence,
        files: entries.len(),
        objects_written,
        bytes: total,
        manifest_sha256,
        excluded,
    })
}

/// Writes a document and, with `sign`, its `.minisig`. Without it an older signature goes.
fn write_signed(path: &Path, bytes: &[u8], sign: Option<Sign>) -> Result<(), PublishError> {
    write_if_changed(path, bytes)?;
    let signature = path.with_file_name(format!(
        "{}.minisig",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    match sign {
        Some(sign) => {
            let text = sign(bytes).map_err(|error| invalid(format!("signing failed: {error}")))?;
            fsutil::atomic_write(&signature, text.as_bytes())?;
        }
        None => match fs::remove_file(&signature) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        },
    }
    Ok(())
}

pub struct ReplaysRequest<'a> {
    pub game: Game,
    /// The local copy of the bucket, with the releases and the community patches to list.
    pub out: &'a Path,
    /// An unmodified game folder, whose files are part of both CRCs.
    pub retail: &'a Path,
    /// The client releases to list. Empty lists every release in the bucket copy.
    pub releases: &'a [String],
    /// Client and community patch releases to take off the list.
    pub remove: &'a [String],
}

/// Writes the signed list of what replays need ([`ReplayIndex`]) into `request.out`. A release that is
/// on the list and not in the bucket copy stays as it is.
pub fn publish_replays(
    request: &ReplaysRequest,
    sign: Option<Sign>,
) -> Result<ReplayIndex, PublishError> {
    let retail_crc = match request.game {
        Game::ZeroHour => RETAIL_CRC,
        Game::Generals => GENERALS_RETAIL_CRC,
    };
    publish_replays_for(request, retail_crc, sign)
}

/// [`publish_replays`] with the INI CRC the retail folder must have, which the tests make up.
#[doc(hidden)]
pub fn publish_replays_for(
    request: &ReplaysRequest,
    retail_crc: u32,
    sign: Option<Sign>,
) -> Result<ReplayIndex, PublishError> {
    let work = request
        .out
        .join(format!(".replays-{}.tmp", std::process::id()));
    fs::create_dir_all(&work)?;
    let index = build_replays(request, retail_crc, &work);
    let _ = fs::remove_dir_all(&work);
    let index = index?;
    let bytes = serde_json::to_vec_pretty(&index).map_err(io::Error::other)?;
    let path = request
        .out
        .join(replays::index_key(replays::WINDOWS_I686, request.game));
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    write_signed(&path, &bytes, sign)?;
    Ok(index)
}

fn build_replays(
    request: &ReplaysRequest,
    retail_crc: u32,
    work: &Path,
) -> Result<ReplayIndex, PublishError> {
    let (game, out) = (request.game, request.out);
    let files = GameFiles::read(game.into(), request.retail)
        .ok_or_else(|| invalid("the retail folder has no INI files"))?;
    // A mod in this folder would put CRCs on the list that no player's replay holds.
    if files.retail_crc(None) != retail_crc || files.has_mods() {
        return Err(invalid("the retail folder has changed or added INI files"));
    }
    let mut index = match fs::read(out.join(replays::index_key(replays::WINDOWS_I686, game))) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| {
            invalid(format!("the current replay list is not readable: {error}"))
        })?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => ReplayIndex::empty(),
        Err(error) => return Err(error.into()),
    };
    let removed = |release: &str| request.remove.iter().any(|gone| gone == release);

    let packs_dir = out_dir(out)
        .join("packs")
        .join(game.machine_name())
        .join(COMMUNITY_PATCH);
    let mut patches: Vec<(String, Source)> = Vec::new();
    for release in release_folders(&packs_dir)? {
        if removed(&release) {
            continue;
        }
        let bytes = fs::read(packs_dir.join(&release).join("manifest.json"))?;
        let manifest: PackManifest = serde_json::from_slice(&bytes)
            .map_err(|error| invalid(format!("patch {release}: {error}")))?;
        manifest
            .validate(game, COMMUNITY_PATCH, &release, PackKind::Data)
            .map_err(invalid)?;
        let archive = read_object(out, &manifest.files[0], &work.join("patch.gpk"))?;
        let source = files
            .pack(&archive)
            .ok_or_else(|| invalid(format!("the archive of patch {release} is not readable")))?;
        let listed = ReplayPatch {
            release: release.clone(),
            manifest_sha256: fsutil::sha256_hex_upper(&bytes).to_ascii_lowercase(),
        };
        index.patches.retain(|patch| patch.release != release);
        index.patches.push(listed);
        patches.push((release, source));
    }

    let releases_dir = out_dir(out).join("releases").join(game.machine_name());
    let releases = if request.releases.is_empty() {
        release_folders(&releases_dir)?
    } else {
        request.releases.to_vec()
    };
    for release in releases {
        if removed(&release) {
            continue;
        }
        let bytes = fs::read(out.join(replays::manifest_key(game, &release)))
            .map_err(|error| invalid(format!("release {release}: {error}")))?;
        let manifest = Manifest::parse(&bytes, game, &release)
            .map_err(|error| invalid(format!("release {release}: {error}")))?;
        let identity = match &manifest.replay {
            Some(identity) => identity.clone(),
            None => {
                let exe = manifest
                    .files
                    .iter()
                    .find(|file| file.path.eq_ignore_ascii_case(&game.client_exe()))
                    .ok_or_else(|| invalid(format!("release {release} has no client exe")))?;
                let exe = read_object(out, exe, &work.join("client.exe"))?;
                local_identity(&exe, request.retail).ok_or_else(|| {
                    invalid(format!(
                        "the replay identity of {release} could not be computed"
                    ))
                })?
            }
        };
        let baseline = replays::baseline_entry(game, &manifest.files)
            .ok_or_else(|| invalid(format!("release {release} has no baseline pack")))?;
        let baseline = read_object(out, baseline, &work.join("baseline.gpk"))?;
        let baseline = files
            .pack(&baseline)
            .ok_or_else(|| invalid(format!("the baseline pack of {release} is not readable")))?;
        let mut data = vec![ReplayData {
            ini_crc: files.client_crc(&[&baseline]),
            patch: None,
        }];
        data.extend(patches.iter().map(|(patch, source)| ReplayData {
            ini_crc: files.client_crc(&[&baseline, source]),
            patch: Some(patch.clone()),
        }));
        // The data sets of patches that are not in the bucket copy stay.
        if let Some(old) = index.client(&release) {
            let kept: Vec<ReplayData> = old
                .data
                .iter()
                .filter(|old| !data.iter().any(|new| new.patch == old.patch))
                .cloned()
                .collect();
            data.extend(kept);
        }
        index.clients.retain(|client| client.release != release);
        index.clients.push(ReplayClient {
            release,
            manifest_sha256: fsutil::sha256_hex_upper(&bytes).to_ascii_lowercase(),
            replay: identity,
            data,
        });
    }
    index.clients.retain(|client| !removed(&client.release));
    index.patches.retain(|patch| !removed(&patch.release));
    for client in &mut index.clients {
        client
            .data
            .retain(|data| data.patch.as_deref().is_none_or(|patch| !removed(patch)));
    }
    index.clients.sort_by_key(|client| client.replay.build_time);
    index
        .patches
        .sort_by(|a, b| crate::game::datapacks::cmp_versions(&a.release, &b.release));
    Ok(index)
}

/// The releases with a manifest below `folder`, in name order.
fn release_folders(folder: &Path) -> Result<Vec<String>, PublishError> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut found: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.path().join("manifest.json").is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    found.sort();
    Ok(found)
}

/// Unpacks the object of `entry` to `target` and checks it against its size and hash.
fn read_object(out: &Path, entry: &FileEntry, target: &Path) -> Result<PathBuf, PublishError> {
    let object = out_dir(out)
        .join("store")
        .join(entry.sha256.to_ascii_lowercase());
    let source = fs::File::open(&object).map_err(|error| {
        invalid(format!(
            "the object of {} is not in the bucket copy: {error}",
            entry.path
        ))
    })?;
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(io::BufReader::new(source))
        .map_err(|error| invalid(format!("{} does not unpack: {error}", entry.path)))?;
    let mut unpacked = fs::File::create(target)?;
    let size = io::copy(
        &mut io::Read::take(&mut decoder, entry.size + 1),
        &mut unpacked,
    )?;
    drop(unpacked);
    if size != entry.size
        || !fsutil::sha256_file_hex_upper(target)?.eq_ignore_ascii_case(&entry.sha256)
    {
        return Err(invalid(format!("{} does not match its hash", entry.path)));
    }
    Ok(target.to_path_buf())
}

/// `<out>\v1`.
fn out_dir(out: &Path) -> PathBuf {
    out.join(PREFIX)
}

/// The file of a client document `key` in the bucket copy `out`. The publisher writes the client of
/// the system it runs on, so a system without a client in the feed has nothing to publish.
fn client_document(out: &Path, key: Option<String>) -> Result<PathBuf, PublishError> {
    let key = key.ok_or_else(|| invalid("the feed carries no client for this system"))?;
    Ok(key
        .split('/')
        .fold(out.to_path_buf(), |path, part| path.join(part)))
}

pub struct PackRequest<'a> {
    pub game: Game,
    /// The channel of a data pack. Map packs have none: one index serves every channel.
    pub channel: Option<Channel>,
    pub kind: PackKind,
    /// A pack name such as `community_patch`.
    pub name: &'a str,
    pub release: &'a str,
    /// A data pack's folder holds its one archive, a map pack's folder holds one folder per map.
    pub stage: &'a Path,
    pub out: &'a Path,
    /// The pack's sequence in the index. Without it the current one plus one, or 1 for a new pack.
    pub sequence: Option<u64>,
    /// What the Workbench shows. Left out, the index keeps what the pack had.
    pub title: Option<&'a str>,
    pub summary: Option<&'a str>,
    /// A plugin's client release, whose anti-cheat catalog lists the plugin's files.
    pub client_release: Option<&'a str>,
    /// Whether every profile keeps the map pack on. Left out, the index keeps what the pack had.
    pub required: Option<bool>,
}

/// Writes a pack release into `request.out`: objects, then the manifest, then the channel's pack
/// index last. The same rules hold as for a client: a release is never published twice with
/// different content, the sequence of the pack only goes up, and a pack keeps its kind.
pub fn publish_pack(request: &PackRequest, sign: Option<Sign>) -> Result<Published, PublishError> {
    if !packs::is_pack_name(request.name) {
        return Err(invalid(
            "the pack name must be 1 to 64 lowercase letters, digits or _ and start with a letter or digit",
        ));
    }
    if !delivery::is_release_id(request.release) {
        return Err(invalid(
            "the release id must be 1 to 64 letters, digits or . - _ + and not start with a dot",
        ));
    }
    let files = list_files(request.stage)?;
    let mut entries = Vec::new();
    for (relative, path) in &files {
        entries.push(FileEntry {
            path: relative.clone(),
            sha256: fsutil::sha256_file_hex_upper(path)?.to_ascii_lowercase(),
            size: fs::metadata(path)?.len(),
            executable: false,
        });
    }
    let manifest = PackManifest {
        format: FORMAT,
        kind: request.kind,
        game: request.game.machine_name().to_owned(),
        name: request.name.to_owned(),
        release: request.release.to_owned(),
        files: entries.clone(),
        client_release: request.client_release.map(str::to_owned),
    };
    manifest
        .validate(request.game, request.name, request.release, request.kind)
        .map_err(invalid)?;
    let manifest = serde_json::to_vec_pretty(&manifest).map_err(io::Error::other)?;
    let manifest_path = request.out.join(packs::manifest_key(
        request.game,
        request.name,
        request.release,
    ));
    if fs::read(&manifest_path).is_ok_and(|existing| existing != manifest) {
        return Err(invalid(format!(
            "pack release {} is already published with different content",
            request.release
        )));
    }
    let manifest_sha256 = fsutil::sha256_hex_upper(&manifest).to_ascii_lowercase();

    let index_key =
        packs::index_key_for(request.kind, request.game, request.channel).ok_or_else(|| {
            match request.kind {
                kind if kind.per_channel() => invalid("data packs and plugins need a channel"),
                _ => invalid("map packs and add-ons have no channel, every channel shares them"),
            }
        })?;
    let index_path = request.out.join(index_key);
    let mut index = match fs::read(&index_path) {
        Ok(bytes) => serde_json::from_slice::<PackIndex>(&bytes)
            .map_err(|error| invalid(format!("the current pack index is not readable: {error}")))?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => PackIndex {
            format: FORMAT,
            packs: Vec::new(),
        },
        Err(error) => return Err(error.into()),
    };
    // Both kinds keep their manifests below `packs/<game>/<name>/`, so a name has one kind.
    let other_indexes: Vec<String> = match request.kind {
        kind if kind.per_channel() => vec![packs::global_index_key(request.game)],
        _ => [Channel::Live, Channel::Test]
            .map(|channel| packs::index_key(request.game, channel))
            .into(),
    };
    for key in other_indexes {
        let taken = fs::read(request.out.join(&key))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<PackIndex>(&bytes).ok())
            .is_some_and(|other| other.get(request.name).is_some());
        if taken {
            return Err(invalid(format!(
                "{} is published as another kind of pack",
                request.name
            )));
        }
    }
    let current = index.get(request.name).cloned();
    if let Some(current) = &current
        && current.kind != request.kind
    {
        return Err(invalid(format!(
            "{} is published as another kind of pack",
            request.name
        )));
    }
    let sequence = match (current.map(|pack| pack.sequence), request.sequence) {
        (Some(current), Some(wanted)) if wanted <= current => {
            return Err(invalid(format!(
                "sequence {wanted} is not above the current {current}"
            )));
        }
        (_, Some(wanted)) => wanted,
        (Some(current), None) => current + 1,
        (None, None) => 1,
    };
    let (title, summary, required) = index
        .get(request.name)
        .map(|pack| (pack.title.clone(), pack.summary.clone(), pack.required))
        .unwrap_or_default();
    index.packs.retain(|pack| pack.name != request.name);
    index.packs.push(PackRef {
        name: request.name.to_owned(),
        kind: request.kind,
        release: request.release.to_owned(),
        manifest_sha256: manifest_sha256.clone(),
        sequence,
        title: request.title.map(str::to_owned).or(title),
        summary: request.summary.map(str::to_owned).or(summary),
        required: request.required.unwrap_or(required),
    });
    index.packs.sort_by(|a, b| a.name.cmp(&b.name));
    let index_bytes = serde_json::to_vec_pretty(&index).map_err(io::Error::other)?;

    let mut objects_written = 0;
    for ((_, path), entry) in files.iter().zip(&entries) {
        if write_object(request.out, &entry.sha256, path)? {
            objects_written += 1;
        }
    }
    write_signed(&manifest_path, &manifest, sign)?;
    write_signed(&index_path, &index_bytes, sign)?;
    Ok(Published {
        sequence,
        files: entries.len(),
        objects_written,
        bytes: entries.iter().map(|entry| entry.size).sum(),
        manifest_sha256,
        excluded: Vec::new(),
    })
}
