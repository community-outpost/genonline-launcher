//! Delivery of the new clients from the bucket.
//!
//! A channel pointer names a release, the release manifest lists its files, and each file is a
//! zstd object named by its SHA-256. The pointer and the manifest carry a minisign signature of
//! the content key. The client of each platform has its own pointers and manifests, in the platform
//! folder its profile names, and shares the objects. A release installs into its own folder of
//! `versions\`. A file whose hash a kept version has is copied from it and not downloaded, every
//! other file is written as `<file>.gdl`, checked there and then renamed into place, the client exe
//! last. The folder gets its index when it is whole, and `versions::point_channel` then points the
//! channel folder at it.

pub mod format;
pub mod packs;
pub mod publish;
pub mod replays;

use crate::{
    game::detect::Game,
    game::layout,
    game::retail_media,
    game::versions,
    platform::{
        client_feed::ClientFeed,
        execute_permission::ExecutePermission,
        fsutil,
        profile::{self, Profile},
    },
    settings::{
        config::{Delivery, DeliverySource},
        json::Channel,
    },
    updater::{
        Cancel, UpdateError,
        client::{CONNECT_TIMEOUT, IDLE_TIMEOUT, REQUEST_TIMEOUT},
        diskspace::{self, FreeSpace},
        selfupdate,
    },
};
use base64::Engine;
use format::{FileEntry, Marker, channel_name, is_safe_path};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fmt, fs,
    io::{self, Read, Write},
    path::Path,
    time::{Duration, Instant},
};
use url::Url;

/// The format number of every pointer and manifest.
pub const FORMAT: u32 = 1;
/// The format of a pointer that turns its channel off: `{"format":2,"disabled":true,"sequence":N}`.
/// Launchers that read only [`FORMAT`] take it for a newer launcher's pointer and play offline only.
pub const DISABLED_FORMAT: u32 = 2;
/// The bucket folder of the format.
pub const PREFIX: &str = "v1";
const DOCUMENT_LIMIT: u64 = 1 << 20;
const SIGNATURE_LIMIT: u64 = 4096;
const SIGNED_METADATA_TIMEOUT: Duration = Duration::from_secs(5);
pub const FILE_LIMIT: u64 = 4 << 30;
pub const TOTAL_LIMIT: u64 = 8 << 30;
pub const MAX_FILES: usize = 4096;

#[derive(Debug)]
pub enum DeliveryError {
    /// The configuration holds no usable content key, so nothing can be trusted.
    NoKey,
    /// The bucket did not answer.
    Fetch(String),
    /// Every content host answered that there is no such object: it is not published.
    NotFound,
    /// A document does not carry a valid signature of a content key.
    Signature(String),
    /// A pointer, a manifest or an object is not what it claims to be.
    Invalid(String),
    /// The signed pointer has a format that only a newer launcher reads.
    Unsupported(u32),
    /// The signed pointer turns the channel off: nothing plays on it, not even the old client.
    Disabled,
    /// The signed pointer is past its `expires`, so it is not news any more.
    Expired,
    /// The signed pointer names a `min_launcher` newer than this launcher.
    LauncherTooOld(String),
    /// A retail Miles or Bink file is missing or is not a pinned version.
    RetailFiles(String),
    Cancelled,
    /// A volume has less free space than the files still to download need.
    NotEnoughSpace {
        volume: String,
        needed: u64,
        free: u64,
    },
    /// A write failed because its volume is full.
    DiskFull(String),
    Io(io::Error),
}

impl fmt::Display for DeliveryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoKey => write!(f, "No content key is configured"),
            Self::Fetch(detail) => write!(f, "The release could not be downloaded ({detail})"),
            Self::NotFound => write!(f, "The release is not published"),
            Self::Signature(detail) => write!(f, "The release is not signed correctly ({detail})"),
            Self::Invalid(detail) => write!(f, "The release is not valid ({detail})"),
            Self::Unsupported(format) => {
                write!(f, "A newer launcher is needed (pointer format {format})")
            }
            Self::Disabled => write!(f, "The channel is turned off"),
            Self::Expired => write!(f, "The channel pointer is out of date"),
            Self::LauncherTooOld(version) => {
                write!(f, "The release needs launcher {version} or newer")
            }
            Self::RetailFiles(detail) => write!(f, "{detail}"),
            Self::Cancelled => write!(f, "The install was cancelled"),
            Self::NotEnoughSpace {
                volume,
                needed,
                free,
            } => write!(
                f,
                "Not enough free space on {volume}: {needed} bytes needed, {free} bytes free"
            ),
            Self::DiskFull(detail) => write!(f, "The disk is full: {detail}"),
            Self::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for DeliveryError {}

impl From<io::Error> for DeliveryError {
    fn from(error: io::Error) -> Self {
        if diskspace::is_disk_full(&error) {
            Self::DiskFull(error.to_string())
        } else {
            Self::Io(error)
        }
    }
}

/// A full volume reads as the same sentence the legacy update shows.
impl From<DeliveryError> for UpdateError {
    fn from(error: DeliveryError) -> Self {
        match error {
            DeliveryError::Cancelled => Self::Cancelled,
            DeliveryError::Io(error) => error.into(),
            DeliveryError::DiskFull(detail) => Self::DiskFull(detail),
            DeliveryError::NotEnoughSpace {
                volume,
                needed,
                free,
            } => Self::NotEnoughSpace {
                volume,
                needed,
                free,
            },
            other => Self::Download(other.to_string()),
        }
    }
}

/// Where the objects come from. A key is a path such as `v1/store/<sha256>`.
pub trait Bucket {
    fn open(&self, key: &str) -> Result<Box<dyn Read>, DeliveryError>;

    /// Reads and verifies a document with its detached signature.
    fn read_signed(&self, keys: &ContentKeys, key: &str) -> Result<Vec<u8>, DeliveryError> {
        read_signed_pair(keys, key, |key, limit| read_limited(self.open(key)?, limit))
    }

    /// The object from byte `offset` on, and the byte the reader starts at. A source that cannot
    /// resume sends the whole object and returns 0.
    fn open_from(&self, key: &str, offset: u64) -> Result<(Box<dyn Read>, u64), DeliveryError> {
        let _ = offset;
        self.open(key).map(|reader| (reader, 0))
    }
}

/// The bucket behind the content hosts of the configuration, tried in order.
pub struct HttpBucket {
    bases: Vec<Url>,
    client: reqwest::blocking::Client,
}

impl HttpBucket {
    pub fn new(bases: &[String]) -> Result<Self, DeliveryError> {
        let bases: Vec<Url> = bases
            .iter()
            .filter_map(|base| Url::parse(base).ok())
            .filter(|base| base.scheme() == "https")
            .collect();
        if bases.is_empty() {
            return Err(DeliveryError::Fetch("no https content host".to_owned()));
        }
        crate::platform::tls::ensure_provider();
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            // The blocking client applies this to the response headers and to each body read on its
            // own, so it is an idle limit: a big object may take long while bytes keep flowing, and
            // a stall fails the attempt, which the next install resumes with a Range request.
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(IDLE_TIMEOUT)
            .user_agent(concat!("genonline-launcher/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|error| DeliveryError::Fetch(error.to_string()))?;
        Ok(Self { bases, client })
    }
}

/// The validators and body of each channel document fetched, by URL. The bucket is built for each
/// check, so they are kept for the process to make a recheck of an unchanged pointer a 304.
static DOCUMENTS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, CachedDocument>>,
> = std::sync::LazyLock::new(Default::default);

type CachedDocument = (Option<String>, Option<String>, Vec<u8>);

/// Fetches a bounded document, reusing HTTP validators for channel metadata.
/// `Ok(Err(status))` is an answer that is not the document.
fn fetch_document(
    client: &reqwest::blocking::Client,
    url: &Url,
    limit: u64,
    timeout: Option<Duration>,
) -> Result<Result<Vec<u8>, reqwest::StatusCode>, String> {
    use reqwest::header::{ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED};
    let cacheable = url.path().contains("/channels/");
    let cached = if cacheable {
        DOCUMENTS.lock().ok().and_then(|documents| {
            documents
                .get(url.as_str())
                .filter(|(_, _, body)| body.len() as u64 <= limit)
                .cloned()
        })
    } else {
        None
    };
    let mut request = client.get(url.clone());
    if let Some(timeout) = timeout {
        request = request.timeout(timeout);
    }
    if let Some((etag, modified, _)) = &cached {
        if let Some(etag) = etag {
            request = request.header(IF_NONE_MATCH, etag);
        }
        if let Some(modified) = modified {
            request = request.header(IF_MODIFIED_SINCE, modified);
        }
    }
    let response = request.send().map_err(|error| error.to_string())?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_MODIFIED
        && let Some((_, _, body)) = cached
    {
        return Ok(Ok(body));
    }
    if !status.is_success() {
        return Ok(Err(status));
    }
    let header = |name| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    let (etag, modified) = (header(ETAG), header(LAST_MODIFIED));
    let body = read_limited(response, limit).map_err(|error| error.to_string())?;
    if cacheable
        && (etag.is_some() || modified.is_some())
        && let Ok(mut documents) = DOCUMENTS.lock()
    {
        documents.insert(url.as_str().to_owned(), (etag, modified, body.clone()));
    }
    Ok(Ok(body))
}

/// The object at `url` from byte `offset` on. `None` unless the host answers 206 with a range that
/// starts at `offset`, so the caller then downloads the whole object.
fn ranged_get(
    client: &reqwest::blocking::Client,
    url: &Url,
    offset: u64,
) -> Option<reqwest::blocking::Response> {
    use reqwest::header::{CONTENT_RANGE, RANGE};
    let response = client
        .get(url.clone())
        .header(RANGE, format!("bytes={offset}-"))
        .send()
        .ok()?;
    let start = response
        .headers()
        .get(CONTENT_RANGE)?
        .to_str()
        .ok()
        .and_then(crate::updater::client::parse_content_range)?
        .0;
    (response.status() == reqwest::StatusCode::PARTIAL_CONTENT && start == offset)
        .then_some(response)
}

impl Bucket for HttpBucket {
    fn read_signed(&self, keys: &ContentKeys, key: &str) -> Result<Vec<u8>, DeliveryError> {
        let mut failure = DeliveryError::NotFound;
        for base in &self.bases {
            // The body and signature must both arrive from this host within one budget.
            let deadline = Instant::now() + SIGNED_METADATA_TIMEOUT;
            let result = read_signed_pair(keys, key, |object, limit| {
                let left = deadline.saturating_duration_since(Instant::now());
                let host = base.host_str().unwrap_or("");
                if left.is_zero() {
                    return Err(DeliveryError::Fetch(format!(
                        "{host}: metadata request timed out"
                    )));
                }
                let url = base
                    .join(object)
                    .map_err(|error| DeliveryError::Fetch(error.to_string()))?;
                match fetch_document(&self.client, &url, limit, Some(left)) {
                    Ok(Ok(bytes)) => Ok(bytes),
                    Ok(Err(reqwest::StatusCode::NOT_FOUND)) if object == key => {
                        Err(DeliveryError::NotFound)
                    }
                    Ok(Err(status)) => Err(DeliveryError::Fetch(format!(
                        "{host}: {object}: HTTP {status}"
                    ))),
                    Err(error) => Err(DeliveryError::Fetch(format!("{host}: {error}"))),
                }
            });
            match result {
                Ok(document) => return Ok(document),
                // A document 404 cannot erase evidence that another mirror failed. Keep the
                // first signature error over later failures so publication issues stay visible.
                Err(DeliveryError::NotFound) => {}
                Err(error) if !matches!(failure, DeliveryError::Signature(_)) => failure = error,
                Err(_) => {}
            }
        }
        Err(failure)
    }

    fn open_from(&self, key: &str, offset: u64) -> Result<(Box<dyn Read>, u64), DeliveryError> {
        if offset > 0
            && let Some(response) = self
                .bases
                .iter()
                .filter_map(|base| base.join(key).ok())
                .find_map(|url| ranged_get(&self.client, &url, offset))
        {
            return Ok((Box::new(response), offset));
        }
        self.open(key).map(|reader| (reader, 0))
    }

    fn open(&self, key: &str) -> Result<Box<dyn Read>, DeliveryError> {
        let mut last = String::new();
        let mut missing = true;
        for base in &self.bases {
            let Ok(url) = base.join(key) else { continue };
            let answer = if key.contains("/channels/") {
                fetch_document(&self.client, &url, DOCUMENT_LIMIT, Some(REQUEST_TIMEOUT)).map(
                    |answer| answer.map(|body| Box::new(io::Cursor::new(body)) as Box<dyn Read>),
                )
            } else {
                match self.client.get(url).send() {
                    Ok(response) if response.status().is_success() => {
                        Ok(Ok(Box::new(response) as Box<dyn Read>))
                    }
                    Ok(response) => Ok(Err(response.status())),
                    Err(error) => Err(error.to_string()),
                }
            };
            match answer {
                Ok(Ok(reader)) => return Ok(reader),
                Ok(Err(status)) => {
                    missing &= status == reqwest::StatusCode::NOT_FOUND;
                    last = format!("{}: HTTP {status}", base.host_str().unwrap_or(""));
                }
                Err(error) => {
                    missing = false;
                    last = format!("{}: {error}", base.host_str().unwrap_or(""));
                }
            }
        }
        // A host that did not answer may hold the object, so only all hosts saying 404 count.
        if missing && !last.is_empty() {
            return Err(DeliveryError::NotFound);
        }
        Err(DeliveryError::Fetch(last))
    }
}

/// The public keys that may sign a release: the current one and the pinned next one.
pub struct ContentKeys(Vec<minisign_verify::PublicKey>);

impl ContentKeys {
    /// Each key is the base64 of a minisign public key file, as in `launcher_updates`.
    pub fn parse(keys: &[String]) -> Result<Self, DeliveryError> {
        let parsed: Vec<_> = keys
            .iter()
            .filter_map(|key| {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(key.trim())
                    .ok()?;
                minisign_verify::PublicKey::decode(&String::from_utf8(bytes).ok()?).ok()
            })
            .collect();
        if parsed.is_empty() {
            return Err(DeliveryError::NoKey);
        }
        Ok(Self(parsed))
    }

    fn verify(&self, data: &[u8], signature: &str) -> Result<(), DeliveryError> {
        let signature = minisign_verify::Signature::decode(signature)
            .map_err(|_| DeliveryError::Signature("the signature file is malformed".to_owned()))?;
        if self
            .0
            .iter()
            .any(|key| key.verify(data, &signature, true).is_ok())
        {
            Ok(())
        } else {
            Err(DeliveryError::Signature(
                "no content key matches the signature".to_owned(),
            ))
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Pointer {
    pub format: u32,
    pub release: String,
    pub manifest_sha256: String,
    /// Grows with every release of the channel, so an older signed pointer is not taken for news.
    pub sequence: u64,
    /// After this instant the pointer is stale: nothing installs from it. Optional, and launchers
    /// that do not know it ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<chrono::DateTime<chrono::Utc>>,
    /// The oldest launcher (`2026.12.5`) that may install this release. Optional like `expires`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_launcher: Option<String>,
}

/// A pointer of [`DISABLED_FORMAT`]. Its sequence grows like a release pointer's.
#[derive(Serialize, Deserialize)]
pub struct DisabledPointer {
    pub format: u32,
    pub disabled: bool,
    pub sequence: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Latest {
    pub release: String,
    pub sequence: u64,
}

/// Whether the live channel of `game` follows the new feed: its pointer exists and is signed. A
/// missing pointer means the legacy feed. Any other failure, such as no network, keeps `known`.
pub fn resolve_live(bucket: &dyn Bucket, keys: &ContentKeys, game: Game, known: bool) -> bool {
    resolve_pointer(bucket, keys, game, Channel::Live, known)
}

/// Whether `channel` of `game` has a signed pointer to a release. A missing or disabling pointer
/// means the channel has no client, and any other failure, such as no network, keeps `known`.
pub fn resolve_pointer(
    bucket: &dyn Bucket,
    keys: &ContentKeys,
    game: Game,
    channel: Channel,
    known: bool,
) -> bool {
    match latest(bucket, keys, game, channel) {
        Ok(_) => true,
        Err(DeliveryError::NotFound | DeliveryError::Disabled) => false,
        Err(_) => known,
    }
}

/// Whether `channel` of `game` has a signed pointer that turns it off. Any failure other than a
/// release or a missing pointer, such as no network, keeps `known`.
pub fn resolve_disabled(
    bucket: &dyn Bucket,
    keys: &ContentKeys,
    game: Game,
    channel: Channel,
    known: bool,
) -> bool {
    match latest(bucket, keys, game, channel) {
        Err(DeliveryError::Disabled) => true,
        Ok(_) | Err(DeliveryError::NotFound) => false,
        Err(_) => known,
    }
}

/// The games whose live channel followed the new feed at the last check.
pub fn read_live_games(path: &Path) -> Vec<Game> {
    crate::platform::state_file::read(path, 4096)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn write_live_games(path: &Path, games: &[Game]) -> io::Result<()> {
    let json = serde_json::to_vec(games).map_err(io::Error::other)?;
    crate::platform::state_file::write(path, &json)
}

/// A newer release is published than the one the channel points at. A channel with no entry
/// counts as older than any release. Sequences are only compared within one channel.
pub fn update_available(latest: &Latest, installed: Option<&Marker>) -> bool {
    installed.is_none_or(|marker| latest.sequence > marker.sequence)
}

#[derive(Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub game: String,
    pub release: String,
    pub files: Vec<FileEntry>,
    /// What the client writes into its replays and which replays it plays. Optional: launchers
    /// before it ignore the field, and a release without it is matched by the legacy catalog only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<crate::content::replays::ReplayIdentity>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub release: String,
    pub sequence: u64,
    /// The folder of the version in `versions\`.
    pub version: String,
    /// Files downloaded. The ones already in place with the right hash are not counted.
    pub written: usize,
    /// Files copied from a kept version instead of downloaded.
    pub copied: usize,
}

fn read_limited(mut source: impl Read, limit: u64) -> Result<Vec<u8>, DeliveryError> {
    let mut data = Vec::new();
    (&mut source)
        .take(limit + 1)
        .read_to_end(&mut data)
        .map_err(|error| DeliveryError::Fetch(error.to_string()))?;
    if data.len() as u64 > limit {
        return Err(DeliveryError::Invalid(format!(
            "a document exceeds {limit} bytes"
        )));
    }
    Ok(data)
}

/// The bytes of `key` after the signature in `<key>.minisig` checked out.
fn read_signed_pair(
    keys: &ContentKeys,
    key: &str,
    mut read: impl FnMut(&str, u64) -> Result<Vec<u8>, DeliveryError>,
) -> Result<Vec<u8>, DeliveryError> {
    let document = read(key, DOCUMENT_LIMIT)?;
    let signature = read(&format!("{key}.minisig"), SIGNATURE_LIMIT)?;
    let signature = String::from_utf8(signature)
        .map_err(|_| DeliveryError::Signature("the signature file is not text".to_owned()))?;
    keys.verify(&document, &signature)?;
    Ok(document)
}

/// A release id names a folder of the bucket, so it is a plain token.
pub fn is_release_id(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && !value.starts_with('.')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b'+'))
}

impl Manifest {
    fn parse(bytes: &[u8], game: Game, release: &str) -> Result<Self, DeliveryError> {
        let invalid = |what: &str| DeliveryError::Invalid(what.to_owned());
        let manifest: Self = serde_json::from_slice(bytes)
            .map_err(|error| DeliveryError::Invalid(format!("not a manifest: {error}")))?;
        if manifest.format != FORMAT {
            return Err(invalid("unknown manifest format"));
        }
        if manifest.game != game.machine_name() || manifest.release != release {
            return Err(invalid("the manifest is for another game or release"));
        }
        if manifest.files.is_empty() || manifest.files.len() > MAX_FILES {
            return Err(invalid("the manifest lists no files or too many"));
        }
        let mut seen = std::collections::HashSet::new();
        let mut total = 0u64;
        for file in &manifest.files {
            if !is_safe_path(&file.path)
                || !fsutil::is_hex(&file.sha256, 64)
                || file.size > FILE_LIMIT
            {
                return Err(DeliveryError::Invalid(format!("bad entry {}", file.path)));
            }
            if !seen.insert(file.path.to_ascii_lowercase()) {
                return Err(DeliveryError::Invalid(format!(
                    "{} is listed twice",
                    file.path
                )));
            }
            total += file.size;
        }
        if total > TOTAL_LIMIT {
            return Err(invalid("the release is larger than allowed"));
        }
        if !seen.contains(&game.client_exe()) {
            return Err(invalid("the release has no client exe"));
        }
        Ok(manifest)
    }
}

/// The file is in place with the right size and hash.
pub(crate) fn is_current(target: &Path, entry: &FileEntry) -> bool {
    fs::metadata(target).is_ok_and(|meta| meta.len() == entry.size)
        && fsutil::sha256_file_hex_upper(target)
            .is_ok_and(|hash| hash.eq_ignore_ascii_case(&entry.sha256))
}

/// Removes every file below `plugins\<plugin>\` of the version folder that the release does not
/// list, because the game refuses a plugin folder with a file its manifest does not name. Only the
/// plugins the release ships are checked, so a plugin the Workbench installed stays.
fn remove_unlisted_plugin_files(folder: &Path, files: &[FileEntry]) -> io::Result<()> {
    let listed: std::collections::HashSet<String> = files
        .iter()
        .map(|file| file.path.replace('\\', "/").to_ascii_lowercase())
        .collect();
    let shipped: std::collections::HashSet<String> = listed
        .iter()
        .filter_map(|path| Some(path.strip_prefix("plugins/")?.split_once('/')?.0.to_owned()))
        .collect();
    let plugins = folder.join("plugins");
    // A linked plugins folder or plugin folder would widen the removal to its target.
    let linked = || io::Error::other(format!("{} holds a link", plugins.display()));
    let entries = match fs::read_dir(&plugins) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if fsutil::is_reparse_point(&plugins)? {
        return Err(linked());
    }
    let mut stack = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if fsutil::is_reparse_point(&path)? {
            return Err(linked());
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if path.is_dir() && shipped.contains(&name) {
            stack.push(path);
        }
    }
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                stack.push(path);
                continue;
            }
            let relative = path
                .strip_prefix(folder)
                .map_err(io::Error::other)?
                .to_string_lossy()
                .replace('\\', "/")
                .to_ascii_lowercase();
            if !listed.contains(&relative) {
                // A link to a folder is removed as a folder, which leaves its target alone.
                if kind.is_symlink() {
                    fs::remove_file(&path).or_else(|_| fs::remove_dir(&path))?;
                } else {
                    fs::remove_file(&path)?;
                }
            }
        }
    }
    Ok(())
}

/// The compressed object of `target` as far as it arrived, `<target>.gdl.part`.
fn object_path(target: &Path) -> std::path::PathBuf {
    let mut name = layout::download_path(target).into_os_string();
    name.push(".part");
    name.into()
}

/// Copies what it reads into the object file, and notes when the source fails, which tells a
/// dropped connection apart from an object that does not unpack.
struct Tee<R> {
    source: R,
    out: fs::File,
    failed: std::rc::Rc<std::cell::Cell<bool>>,
    /// The write into the object file failed because the volume is full.
    full: std::rc::Rc<std::cell::Cell<bool>>,
}

impl<R: Read> Read for Tee<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self
            .source
            .read(buffer)
            .inspect_err(|_| self.failed.set(true))?;
        self.out
            .write_all(&buffer[..read])
            .inspect_err(|error| self.full.set(diskspace::is_disk_full(error)))?;
        Ok(read)
    }
}

/// Writes one file as `<target>.gdl` from its object, checks size and hash, then renames it into
/// place. The object arrives in `<target>.gdl.part`, which a dropped connection or a cancel keeps,
/// so the next install continues it with a Range request. A failed download leaves no `.gdl`.
fn fetch_file(
    bucket: &dyn Bucket,
    entry: &FileEntry,
    target: &Path,
    cancel: &Cancel,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<(), DeliveryError> {
    let (partial, object) = (layout::download_path(target), object_path(target));
    let mut resumed = fs::metadata(&object).is_ok_and(|meta| meta.len() > 0);
    loop {
        let result = write_partial(bucket, entry, &partial, &object, cancel, on_bytes);
        if result.is_err() {
            let _ = fs::remove_file(&partial);
        }
        match result {
            Ok(()) => break,
            Err(error @ DeliveryError::Invalid(_)) => {
                let _ = fs::remove_file(&object);
                // A kept part of another object fails the hash, so it starts once more from zero.
                if !std::mem::take(&mut resumed) {
                    return Err(error);
                }
            }
            Err(error) => return Err(error),
        }
    }
    let _ = fs::remove_file(&object);
    layout::commit_download(target)?;
    Ok(())
}

fn write_partial(
    bucket: &dyn Bucket,
    entry: &FileEntry,
    partial: &Path,
    object_file: &Path,
    cancel: &Cancel,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<(), DeliveryError> {
    let have = fs::metadata(object_file).map_or(0, |meta| meta.len());
    let (source, start) = bucket.open_from(
        &format!("{PREFIX}/store/{}", entry.sha256.to_ascii_lowercase()),
        have,
    )?;
    let kept: Box<dyn Read> = if start > 0 {
        Box::new(fs::File::open(object_file)?.take(start))
    } else {
        Box::new(io::empty())
    };
    let mut out = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(object_file)?;
    out.set_len(start)?;
    io::Seek::seek(&mut out, io::SeekFrom::End(0))?;
    let failed = std::rc::Rc::new(std::cell::Cell::new(false));
    let full = std::rc::Rc::new(std::cell::Cell::new(false));
    let object = kept.chain(Tee {
        source,
        out,
        failed: failed.clone(),
        full: full.clone(),
    });
    // A zstd frame of data that does not shrink is a little larger than the data.
    let compressed_limit = entry.size + entry.size / 64 + 65536;
    let unpack_error = |error: &dyn fmt::Display| {
        if full.get() {
            DeliveryError::DiskFull(error.to_string())
        } else if failed.get() {
            DeliveryError::Fetch(error.to_string())
        } else {
            DeliveryError::Invalid(format!("{} does not unpack: {error}", entry.path))
        }
    };
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(object.take(compressed_limit))
        .map_err(|error| unpack_error(&error))?;
    let mut out = fs::File::create(partial)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    let mut written = 0u64;
    loop {
        cancel.check().map_err(|_| DeliveryError::Cancelled)?;
        let read = decoder
            .read(&mut buffer)
            .map_err(|error| unpack_error(&error))?;
        if read == 0 {
            break;
        }
        written += read as u64;
        if written > entry.size {
            return Err(DeliveryError::Invalid(format!(
                "{} is larger than listed",
                entry.path
            )));
        }
        hasher.update(&buffer[..read]);
        out.write_all(&buffer[..read])?;
        on_bytes(read as u64);
    }
    out.flush()?;
    if written != entry.size
        || !fsutil::hex_upper(&hasher.finalize()).eq_ignore_ascii_case(&entry.sha256)
    {
        return Err(DeliveryError::Invalid(format!(
            "{} does not match its hash",
            entry.path
        )));
    }
    Ok(())
}

/// What comes before the game in the key of a client document: the platform folder, or nothing for
/// the original documents. `None` when the feed carries no client for this system.
fn platform_folder(feed: ClientFeed) -> Option<String> {
    match feed {
        ClientFeed::Absent => None,
        ClientFeed::Original => Some(String::new()),
        ClientFeed::Platform(_) => feed.platform().map(|platform| format!("{platform}/")),
    }
}

/// The key of the channel pointer of `game` in `feed`, such as
/// `v1/channels/live/darwin-aarch64/zerohour.json`.
pub fn pointer_key(feed: ClientFeed, game: Game, channel: Channel) -> Option<String> {
    let platform = platform_folder(feed)?;
    Some(format!(
        "{PREFIX}/channels/{}/{platform}{}.json",
        channel_name(channel),
        game.machine_name()
    ))
}

/// The key of the manifest of `release` of `game` in `feed`, such as
/// `v1/releases/darwin-aarch64/zerohour/<release>/manifest.json`.
pub fn manifest_key(feed: ClientFeed, game: Game, release: &str) -> Option<String> {
    let platform = platform_folder(feed)?;
    Some(format!(
        "{PREFIX}/releases/{platform}{}/{release}/manifest.json",
        game.machine_name()
    ))
}

/// The keys and hosts the client of this system is read with. A system without a client has none.
pub fn client_source(delivery: &Delivery) -> DeliverySource {
    let feed = profile::Active::CLIENT_FEED;
    if feed == ClientFeed::Absent {
        return DeliverySource::default();
    }
    delivery.client_source(feed.platform().as_deref())
}

fn read_pointer(
    bucket: &dyn Bucket,
    keys: &ContentKeys,
    game: Game,
    channel: Channel,
) -> Result<Pointer, DeliveryError> {
    let pointer_key =
        pointer_key(profile::Active::CLIENT_FEED, game, channel).ok_or(DeliveryError::NotFound)?;
    let bytes = bucket.read_signed(keys, &pointer_key)?;
    #[derive(Deserialize)]
    struct Format {
        format: u32,
    }
    // A newer format may change every other field, so its number is read on its own first.
    if let Ok(Format { format }) = serde_json::from_slice(&bytes) {
        if format == DISABLED_FORMAT {
            return match serde_json::from_slice::<DisabledPointer>(&bytes) {
                Ok(pointer) if pointer.disabled => Err(DeliveryError::Disabled),
                _ => Err(DeliveryError::Invalid(
                    "the channel pointer is not valid".to_owned(),
                )),
            };
        }
        if format > FORMAT {
            return Err(DeliveryError::Unsupported(format));
        }
    }
    let pointer: Pointer = serde_json::from_slice(&bytes)
        .map_err(|error| DeliveryError::Invalid(format!("not a pointer: {error}")))?;
    if pointer.format != FORMAT
        || !is_release_id(&pointer.release)
        || !fsutil::is_hex(&pointer.manifest_sha256, 64)
    {
        return Err(DeliveryError::Invalid(
            "the channel pointer is not valid".to_owned(),
        ));
    }
    // The launcher check comes first: updating the launcher is what the player can act on.
    if let Some(min) = &pointer.min_launcher {
        match selfupdate::Version::parse(min) {
            Some(version) if version <= selfupdate::running_version() => {}
            Some(_) => return Err(DeliveryError::LauncherTooOld(min.clone())),
            None => {
                return Err(DeliveryError::Invalid(
                    "the channel pointer is not valid".to_owned(),
                ));
            }
        }
    }
    if pointer.expires.is_some_and(|at| at <= chrono::Utc::now()) {
        return Err(DeliveryError::Expired);
    }
    Ok(pointer)
}

/// The release the channel of `game` points at, after the pointer's signature checked out.
pub fn latest(
    bucket: &dyn Bucket,
    keys: &ContentKeys,
    game: Game,
    channel: Channel,
) -> Result<Latest, DeliveryError> {
    let pointer = read_pointer(bucket, keys, game, channel)?;
    Ok(Latest {
        release: pointer.release,
        sequence: pointer.sequence,
    })
}

/// Where an install goes: the game folder, and the lowest pointer sequence of the channel it
/// accepts, so an old signed pointer cannot take the channel back to an older release.
pub struct Target<'a> {
    /// The game folder, with `versions\` in it.
    pub root: &'a Path,
    pub floor: u64,
    /// The retail game folder: its Miles and Bink files are written into the version folder first.
    /// `None` leaves them out.
    pub retail: Option<&'a Path>,
    /// The game folder is inside the retail folder, where no file below `versions\` may end in
    /// `.big`.
    pub inside_retail: bool,
    /// The free space of the volume, which tests fake.
    pub space: &'a dyn FreeSpace,
}

/// Lets the files the manifest marks as programs run, whether they were downloaded, copied from a
/// kept version or already in place.
fn allow_programs(
    permission: &impl ExecutePermission,
    folder: &Path,
    files: &[FileEntry],
) -> Result<(), DeliveryError> {
    for entry in files.iter().filter(|entry| entry.executable) {
        let target = fsutil::resolve_below(folder, &entry.path)
            .map_err(|error| DeliveryError::Invalid(format!("{}: {error}", entry.path)))?;
        permission.allow_execute(&target)?;
    }
    Ok(())
}

/// Installs the release the channel pointer of `game` names into its folder of `versions\`. It does
/// not touch the channel folders. `progress` gets the bytes written and the bytes to write. The
/// game must not run.
pub fn install(
    bucket: &dyn Bucket,
    keys: &ContentKeys,
    game: Game,
    channel: Channel,
    target: &Target,
    cancel: &Cancel,
    progress: &dyn Fn(u64, u64),
) -> Result<Installed, DeliveryError> {
    let pointer = read_pointer(bucket, keys, game, channel)?;
    if pointer.sequence < target.floor {
        return Err(DeliveryError::Invalid(
            "the channel points at an older release than the installed one".to_owned(),
        ));
    }
    let manifest_key = manifest_key(profile::Active::CLIENT_FEED, game, &pointer.release)
        .ok_or(DeliveryError::NotFound)?;
    let manifest_bytes = bucket.read_signed(keys, &manifest_key)?;
    if !fsutil::sha256_hex_upper(&manifest_bytes).eq_ignore_ascii_case(&pointer.manifest_sha256) {
        return Err(DeliveryError::Invalid(
            "the manifest is not the one the pointer names".to_owned(),
        ));
    }
    let manifest = Manifest::parse(&manifest_bytes, game, &pointer.release)?;
    layout::prepare_game_folder(target.root)?;
    install_files(
        bucket,
        game,
        manifest,
        pointer.sequence,
        target,
        None,
        cancel,
        progress,
    )
}

/// Installs the files of a checked `manifest` into its folder of `versions\` of `target.root`. Files
/// are also copied from the versions of the game folder `reuse`.
#[allow(clippy::too_many_arguments)]
fn install_files(
    bucket: &dyn Bucket,
    game: Game,
    manifest: Manifest,
    sequence: u64,
    target: &Target,
    reuse: Option<&Path>,
    cancel: &Cancel,
    progress: &dyn Fn(u64, u64),
) -> Result<Installed, DeliveryError> {
    // An archive that ends in .big inside the retail folder would be loaded by the game itself.
    if target.inside_retail
        && let Some(file) = manifest
            .files
            .iter()
            .find(|file| file.path.to_ascii_lowercase().ends_with(".big"))
    {
        return Err(DeliveryError::Invalid(format!(
            "{} would be a BIG archive inside the retail folder",
            file.path
        )));
    }
    let version = versions::client_folder_name(game, &manifest.release);
    let folder = layout::versions_dir(target.root).join(&version);
    fs::create_dir_all(&folder)?;
    // The catalog of this version covers the retail Miles and Bink files, so they come first.
    if let Some(retail) = target.retail {
        retail_media::sync(game, retail, &folder)
            .map_err(|error| DeliveryError::RetailFiles(error.to_string()))?;
    }
    let mut reusable = versions::reusable_files(target.root, game, &folder);
    if let Some(reuse) = reuse {
        for (hash, file) in versions::reusable_files(reuse, game, &folder) {
            reusable.entry(hash).or_insert(file);
        }
    }
    let index = versions::Index {
        release: manifest.release.clone(),
        sequence,
        files: manifest.files.clone(),
        replay: manifest.replay.clone(),
    };
    let mut pending = Vec::new();
    let mut copied = 0;
    let exe = game.client_exe();
    for entry in manifest.files {
        let target = fsutil::resolve_below(&folder, &entry.path)
            .map_err(|error| DeliveryError::Invalid(format!("{}: {error}", entry.path)))?;
        fsutil::ensure_no_reparse_below(&folder, &target)
            .map_err(|error| DeliveryError::Invalid(format!("{}: {error}", entry.path)))?;
        if is_current(&target, &entry) {
            continue;
        }
        let kept = reusable
            .get(&entry.sha256.to_ascii_lowercase())
            .filter(|(source, size)| *size == entry.size && is_current(source, &entry));
        match kept {
            Some((source, _)) => {
                versions::place(source, &target)?;
                copied += 1;
            }
            None => pending.push((entry, target)),
        }
    }
    // The client exe goes last, then the other exes: a folder with the client exe is whole.
    pending.sort_by_key(|(entry, _)| {
        if entry.path.eq_ignore_ascii_case(&exe) {
            2
        } else {
            u8::from(entry.path.to_ascii_lowercase().ends_with(".exe"))
        }
    });
    let total: u64 = pending.iter().map(|(entry, _)| entry.size).sum();
    // The object of one file lies next to its unpacked file, so the largest counts twice.
    let largest = pending
        .iter()
        .map(|(entry, _)| entry.size)
        .max()
        .unwrap_or(0);
    diskspace::ensure(
        target.space,
        &[(folder.clone(), total.saturating_add(largest))],
    )
    .map_err(|error| match error {
        UpdateError::NotEnoughSpace {
            volume,
            needed,
            free,
        } => DeliveryError::NotEnoughSpace {
            volume,
            needed,
            free,
        },
        other => DeliveryError::Io(io::Error::other(other.to_string())),
    })?;
    let mut done = 0u64;
    progress(0, total);
    for (entry, target) in &pending {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fetch_file(bucket, entry, target, cancel, &mut |bytes| {
            done += bytes;
            progress(done, total);
        })?;
    }
    let execute_permission = profile::Active::execute_permission();
    allow_programs(&execute_permission, &folder, &index.files)?;
    remove_unlisted_plugin_files(&folder, &index.files)?;
    index.write(&folder)?;
    Ok(Installed {
        release: index.release,
        sequence,
        version,
        written: pending.len(),
        copied,
    })
}

#[cfg(test)]
mod mirror_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Reply, Server};

    /// Records the files it is asked to let run.
    #[derive(Default)]
    struct RecordedPermission(std::cell::RefCell<Vec<std::path::PathBuf>>);

    impl ExecutePermission for RecordedPermission {
        fn is_executable(&self, path: &Path) -> io::Result<bool> {
            Ok(self.0.borrow().iter().any(|allowed| allowed == path))
        }

        fn allow_execute(&self, path: &Path) -> io::Result<()> {
            self.0.borrow_mut().push(path.to_path_buf());
            Ok(())
        }
    }

    fn file(path: &str, executable: bool) -> FileEntry {
        FileEntry {
            path: path.to_owned(),
            sha256: "a".repeat(64),
            size: 1,
            executable,
        }
    }

    #[test]
    fn only_the_marked_programs_are_let_run() {
        let folder = Path::new("versions").join("genonline_zerohour@1");
        let permission = RecordedPermission::default();
        let files = [
            file("genonline_zerohour", true),
            file("libSDL3.0.dylib", false),
            file("data/genonline_zerohour@1.gpk", false),
            file("tools/helper", true),
        ];

        allow_programs(&permission, &folder, &files).unwrap();

        assert_eq!(
            permission.0.into_inner(),
            [
                folder.join("genonline_zerohour"),
                folder.join("tools").join("helper"),
            ]
        );
    }

    #[test]
    fn a_marked_program_outside_the_version_folder_is_refused() {
        let permission = RecordedPermission::default();

        let refused = allow_programs(&permission, Path::new("versions"), &[file("../x", true)]);

        assert!(matches!(refused, Err(DeliveryError::Invalid(_))));
        assert!(permission.0.into_inner().is_empty());
    }

    #[test]
    fn the_original_documents_keep_the_paths_the_feed_began_with() {
        let feed = ClientFeed::Original;

        assert_eq!(
            pointer_key(feed, Game::ZeroHour, Channel::Live).unwrap(),
            "v1/channels/live/zerohour.json"
        );
        assert_eq!(
            manifest_key(feed, Game::Generals, "r1").unwrap(),
            "v1/releases/generals/r1/manifest.json"
        );
    }

    #[test]
    fn a_platform_client_has_its_documents_in_its_platform_folder() {
        let feed = ClientFeed::Platform("darwin");
        let platform = feed.platform().unwrap();

        assert_eq!(
            pointer_key(feed, Game::ZeroHour, Channel::Test).unwrap(),
            format!("v1/channels/test/{platform}/zerohour.json")
        );
        assert_eq!(
            manifest_key(feed, Game::ZeroHour, "r1").unwrap(),
            format!("v1/releases/{platform}/zerohour/r1/manifest.json")
        );
    }

    #[test]
    fn a_system_without_a_client_has_no_client_documents() {
        assert_eq!(
            pointer_key(ClientFeed::Absent, Game::ZeroHour, Channel::Live),
            None
        );
        assert_eq!(manifest_key(ClientFeed::Absent, Game::ZeroHour, "r1"), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_unchanged_channel_document_is_asked_for_conditionally() {
        let server = Server::start().await;
        let path = "/v1/channels/test/zero_hour.json";
        server.route(
            &format!("GET {path}"),
            Reply::ok("pointer").header("ETag", "\"one\""),
        );
        let url = Url::parse(&server.url(path)).unwrap();
        let fetch = |url: Url| {
            tokio::task::spawn_blocking(move || {
                let client = reqwest::blocking::Client::builder()
                    .no_proxy()
                    .build()
                    .unwrap();
                fetch_document(&client, &url, DOCUMENT_LIMIT, None)
            })
        };
        assert_eq!(
            fetch(url.clone()).await.unwrap().unwrap(),
            Ok(b"pointer".to_vec())
        );
        server.route(&format!("GET {path}"), Reply::status(304));
        assert_eq!(
            fetch(url.clone()).await.unwrap().unwrap(),
            Ok(b"pointer".to_vec())
        );
        assert_eq!(
            server.requests(),
            [format!("GET {path}"), format!("GET {path} [conditional]")]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_download_resumes_only_on_a_206_that_starts_at_the_offset() {
        let server = Server::start().await;
        let route = |path: &str, reply: Reply| {
            server.route(&format!("GET {path}"), reply);
            Url::parse(&server.url(path)).unwrap()
        };
        let resumed = route(
            "/v1/store/a",
            Reply {
                body: b"3456789".to_vec(),
                ..Reply::status(206).header("Content-Range", "bytes 3-9/10")
            },
        );
        let other_range = route(
            "/v1/store/b",
            Reply::status(206).header("Content-Range", "bytes 0-9/10"),
        );
        let refused = route("/v1/store/c", Reply::status(416));
        let answers = tokio::task::spawn_blocking(move || {
            crate::platform::tls::ensure_provider();
            let client = reqwest::blocking::Client::builder()
                .no_proxy()
                .build()
                .unwrap();
            [resumed, other_range, refused].map(|url| {
                ranged_get(&client, &url, 3).map(|response| response.bytes().unwrap().to_vec())
            })
        })
        .await
        .unwrap();
        assert_eq!(answers, [Some(b"3456789".to_vec()), None, None]);
        assert!(
            server
                .requests()
                .iter()
                .all(|request| request.ends_with("[range]"))
        );
    }
}
