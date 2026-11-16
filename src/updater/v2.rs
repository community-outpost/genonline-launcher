//! PATCH_FORMAT v2, phase A: the signed content check (6.1 steps 1-4, 6.6, 6.7, 11.1, 11.2).
//!
//! The check reads `<base>/v2/channels/<channel>.json` and its `.minisig` from each content base
//! in order, and accepts the first pointer whose detached minisign signature verifies with a
//! trusted channel key, whose `format`, `type` and `channel` match, whose `sequence` is not
//! lower than the highest one stored for that channel and that has not expired. It then fetches
//! the client release manifest the pointer names (pinned by its sha256 and signed by a trusted
//! release key) and every official pack manifest (pinned by its sha256; a signature, when one is
//! served, must verify with a release key), with fallback per request over all bases. Only a
//! fully valid check stores the pointer's `sequence` ([`SequenceStore`]).
//!
//! Phase A builds the check only: nothing in the home or the install calls it, the legacy
//! `manifest.json` path is unchanged, and `content_format` stays `legacy` in the shipped
//! configuration. v2 is [`enabled`] only when the configuration says `v2` **and** both
//! compiled-in key lists ([`RELEASE_KEYS`], [`CHANNEL_KEYS`]) hold a key; they ship empty. Not
//! built yet (phase B): the manifest cache, objects (zstd), release folders, the swap, packs on
//! disk, user pack sources and the `execrc_60` consistency check (13.3), which this check never
//! consults.
//!
//! The parsing and classification functions are pure (bytes, trusted keys, stored sequence, the
//! current time and this launcher's version); [`V2Client`] does the HTTP part.

mod fetch;
#[cfg(test)]
mod tests;

pub use fetch::{Timing, V2Client};

use crate::{
    config::{ContentFormat, UpdaterSettings},
    fsutil,
    paths::AppPaths,
    selfupdate::Version,
    updater::extract::checked_name,
};
use chrono::{DateTime, Utc};
use minisign_verify::{PublicKey, Signature};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    io,
    path::PathBuf,
};
use url::Url;

/// Log area of the content check.
pub const AREA: &str = "Content check";
/// Trusted keys for client release manifests (and official pack manifests that carry a
/// signature), PATCH_FORMAT 11.1.
pub const RELEASE_KEYS: &str = include_str!("../../installer/content-release.key.pub");
/// Trusted keys for channel pointers, PATCH_FORMAT 11.1.
pub const CHANNEL_KEYS: &str = include_str!("../../installer/content-channel.key.pub");
/// The only content format this launcher knows; another one means "launcher too old" (6.7).
pub const FORMAT: u64 = 2;
/// A channel pointer is at most 64 KiB (4.1).
pub const MAX_POINTER_BYTES: u64 = 64 * 1024;
/// A release manifest is at most 16 MiB (4.1).
pub const MAX_RELEASE_BYTES: u64 = 16 * 1024 * 1024;
/// A `.minisig` file is a few hundred bytes; anything above this is not one.
pub const MAX_SIGNATURE_BYTES: u64 = 16 * 1024;

// ---- trusted keys --------------------------------------------------------------------------

/// The two trusted key lists. Never built from anything the network serves.
#[derive(Clone, Debug, Default)]
pub struct TrustedKeys {
    release: Vec<PublicKey>,
    channel: Vec<PublicKey>,
}

impl TrustedKeys {
    /// The compiled-in lists (`installer/content-release.key.pub`,
    /// `installer/content-channel.key.pub`).
    pub fn compiled_in() -> Result<Self, String> {
        Self::from_lists(RELEASE_KEYS, CHANNEL_KEYS)
    }

    /// Two key lists in the format of [`parse_key_list`].
    pub fn from_lists(release: &str, channel: &str) -> Result<Self, String> {
        Ok(Self {
            release: parse_key_list(release).map_err(|e| format!("release key list: {e}"))?,
            channel: parse_key_list(channel).map_err(|e| format!("channel key list: {e}"))?,
        })
    }

    /// Both lists hold at least one key; otherwise v2 stays off.
    pub fn is_configured(&self) -> bool {
        !self.release.is_empty() && !self.channel.is_empty()
    }
}

/// One minisign public key (the base64 line of a `minisign.pub`) per line. Blank lines, lines
/// starting with `#` and minisign's `untrusted comment:` lines are skipped; any other line must
/// be a key.
pub fn parse_key_list(text: &str) -> Result<Vec<PublicKey>, String> {
    let mut keys = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') || line.starts_with("untrusted comment:") {
            continue;
        }
        let key = PublicKey::from_base64(line)
            .map_err(|e| format!("line {} is not a minisign public key ({e})", number + 1))?;
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    Ok(keys)
}

/// v2 is used only when `content_format` is `v2` and both compiled-in key lists hold a key
/// (PATCH_FORMAT 13.2; phase A: nothing calls the check yet).
pub fn enabled(settings: &UpdaterSettings) -> bool {
    enabled_with(settings, &TrustedKeys::compiled_in().unwrap_or_default())
}

/// [`enabled`] with explicit key lists.
pub fn enabled_with(settings: &UpdaterSettings, keys: &TrustedKeys) -> bool {
    settings.content_format == ContentFormat::V2 && keys.is_configured()
}

/// A detached minisign signature (`.minisig` text) over the exact bytes, by one of `keys`.
/// Only prehashed signatures (what minisign writes) are accepted.
fn verify_detached(data: &[u8], signature: &[u8], keys: &[PublicKey]) -> Result<(), String> {
    let signature = std::str::from_utf8(signature)
        .ok()
        .and_then(|text| Signature::decode(text).ok())
        .ok_or_else(|| "the signature file is malformed".to_owned())?;
    let mut known_key = false;
    for key in keys {
        match key.verify(data, &signature, false) {
            Ok(()) => return Ok(()),
            Err(minisign_verify::Error::UnexpectedKeyId) => {}
            Err(_) => known_key = true,
        }
    }
    Err(if known_key {
        "the signature does not verify".to_owned()
    } else {
        "the signature is by an unknown key id".to_owned()
    })
}

// ---- documents ------------------------------------------------------------------------------

/// One file of a release (5.1, 5.2).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct FileEntry {
    /// As written in the manifest; it passed [`checked_name`].
    pub path: String,
    pub size: u64,
    pub zsize: u64,
    /// Lowercase hex.
    pub sha256: String,
}

/// A pack variant or option: an id and its files (5.2).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct FileSet {
    pub id: String,
    #[serde(default)]
    pub files: Vec<FileEntry>,
}

/// The client release a pointer pins.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Pin {
    pub id: String,
    /// Lowercase hex.
    pub sha256: String,
}

/// An official pack release a pointer pins.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct PackPin {
    pub name: String,
    pub id: String,
    /// Lowercase hex.
    pub sha256: String,
    #[serde(default)]
    pub mandatory: bool,
}

/// A verified channel pointer (5.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pointer {
    pub channel: String,
    pub sequence: u64,
    pub expires: DateTime<Utc>,
    pub client: Pin,
    pub packs: Vec<PackPin>,
    pub stack_crc: BTreeMap<String, String>,
    pub legacy_identity: Option<String>,
}

#[derive(Deserialize)]
struct RawPointer {
    channel: String,
    sequence: u64,
    expires: String,
    client: Pin,
    #[serde(default)]
    packs: Vec<PackPin>,
    #[serde(default)]
    stack_crc: BTreeMap<String, String>,
    #[serde(default)]
    legacy_identity: Option<String>,
}

/// A verified client release manifest (5.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientRelease {
    pub id: String,
    pub min_launcher: Option<Version>,
    pub data_formats: Vec<u64>,
    pub crc: BTreeMap<String, String>,
    pub files: Vec<FileEntry>,
}

/// A verified official pack release manifest (5.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackRelease {
    /// The pointer's pack name (`component` is `pack/<name>`).
    pub name: String,
    pub id: String,
    /// From the pointer (5.4: honoured only there).
    pub mandatory: bool,
    pub data_format: u64,
    pub files: Vec<FileEntry>,
    pub variants: Vec<FileSet>,
    pub options: Vec<FileSet>,
}

#[derive(Deserialize)]
struct RawRelease {
    #[serde(rename = "type")]
    kind: String,
    component: String,
    id: String,
    #[serde(default)]
    min_launcher: Option<String>,
    #[serde(default)]
    data_formats: Vec<u64>,
    #[serde(default)]
    data_format: Option<u64>,
    #[serde(default)]
    crc: BTreeMap<String, String>,
    files: Vec<FileEntry>,
    #[serde(default)]
    variants: Vec<FileSet>,
    #[serde(default)]
    options: Vec<FileSet>,
}

/// What the check found: the target client release and the official packs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// The base that served the accepted pointer.
    pub source: Url,
    pub pointer: Pointer,
    pub client: ClientRelease,
    pub packs: Vec<PackRelease>,
}

// ---- classification -------------------------------------------------------------------------

/// The class of one document or one base's answer (6.6, 6.7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict<T> {
    Valid(T),
    LauncherTooOld(String),
    Stale(String),
    Unreachable(String),
    Invalid(String),
}

impl<T> Verdict<T> {
    /// A verdict that is not [`Verdict::Valid`] as the check's outcome; `valid` maps the value.
    fn into_outcome(self, valid: impl FnOnce(T) -> Outcome) -> Outcome {
        match self {
            Self::Valid(value) => valid(value),
            Self::LauncherTooOld(detail) => Outcome::LauncherTooOld(detail),
            Self::Stale(detail) => Outcome::Stale(detail),
            Self::Unreachable(detail) => Outcome::Unreachable(detail),
            Self::Invalid(detail) => Outcome::Invalid(detail),
        }
    }
}

/// A rejected document: the launcher is too old for it, or it is invalid.
enum Reject {
    TooOld(String),
    Invalid(String),
}

impl<T> From<Reject> for Verdict<T> {
    fn from(reject: Reject) -> Self {
        match reject {
            Reject::TooOld(detail) => Self::LauncherTooOld(detail),
            Reject::Invalid(detail) => Self::Invalid(detail),
        }
    }
}

fn invalid(detail: impl Into<String>) -> Reject {
    Reject::Invalid(detail.into())
}

/// The result of the whole check. The best class over all bases wins: valid, then launcher too
/// old, stale, unreachable, invalid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// A trusted key list is empty: v2 is off and nothing was fetched.
    NotConfigured,
    Valid(Box<Target>),
    /// An unknown `format`, or a `min_launcher` above this launcher (6.7).
    LauncherTooOld(String),
    /// A valid pointer that has expired (6.6).
    Stale(String),
    Unreachable(String),
    Invalid(String),
}

impl Outcome {
    fn rank(&self) -> u8 {
        match self {
            Self::NotConfigured => 0,
            Self::Invalid(_) => 1,
            Self::Unreachable(_) => 2,
            Self::Stale(_) => 3,
            Self::LauncherTooOld(_) => 4,
            Self::Valid(_) => 5,
        }
    }

    /// The home's event for this outcome: only "launcher too old" has one
    /// (`main_page::Event::LauncherTooOld`; phase A dispatches nothing).
    pub fn launcher_event(&self) -> Option<crate::main_page::Event> {
        matches!(self, Self::LauncherTooOld(_)).then_some(crate::main_page::Event::LauncherTooOld)
    }
}

/// A JSON object with `"type": "channel"`; anything else from a base is "unreachable" (6.6).
pub fn pointer_shaped(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| value.get("type").map(|kind| kind == "channel"))
        .unwrap_or(false)
}

/// An id, name or channel used in a URL path: ASCII letters, digits, `_`, `-` and `.`, not
/// starting with `.`, at most 128 characters.
pub fn safe_segment(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !value.starts_with('.')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn is_hex(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The sha256 of `body` equals `expected` (hex, compared case-insensitively).
pub fn sha256_matches(body: &[u8], expected: &str) -> bool {
    fsutil::sha256_hex_upper(body).eq_ignore_ascii_case(expected)
}

/// `format` comes first (5): 2 is known, another number means a newer launcher is needed.
fn check_format(value: &Value, what: &str) -> Result<(), Reject> {
    match value.get("format").and_then(Value::as_u64) {
        Some(FORMAT) => Ok(()),
        Some(other) => Err(Reject::TooOld(format!("{what} has format {other}"))),
        None => Err(invalid(format!("{what} has no numeric format"))),
    }
}

/// Classifies one base's channel pointer (6.1 step 3, 6.6). The signature is checked before
/// anything inside the pointer is believed.
pub fn classify_pointer(
    body: &[u8],
    signature: &[u8],
    keys: &TrustedKeys,
    channel: &str,
    stored: u64,
    now: DateTime<Utc>,
) -> Verdict<Pointer> {
    if !pointer_shaped(body) {
        return Verdict::Unreachable("the answer is not a channel pointer".into());
    }
    if let Err(error) = verify_detached(body, signature, &keys.channel) {
        return Verdict::Invalid(format!("channel pointer: {error}"));
    }
    match pointer_fields(body, channel, stored) {
        Err(reject) => reject.into(),
        Ok(pointer) if pointer.expires <= now => Verdict::Stale(format!(
            "the {channel} channel pointer {} expired at {}",
            pointer.sequence,
            pointer.expires.to_rfc3339()
        )),
        Ok(pointer) => Verdict::Valid(pointer),
    }
}

fn pointer_fields(body: &[u8], channel: &str, stored: u64) -> Result<Pointer, Reject> {
    let value: Value =
        serde_json::from_slice(body).map_err(|e| invalid(format!("channel pointer: {e}")))?;
    check_format(&value, "the channel pointer")?;
    let raw: RawPointer =
        serde_json::from_value(value).map_err(|e| invalid(format!("channel pointer: {e}")))?;
    if raw.channel != channel {
        return Err(invalid(format!(
            "the pointer is for channel {:?}, not {channel:?}",
            raw.channel
        )));
    }
    if raw.sequence < stored {
        return Err(invalid(format!(
            "the {channel} pointer has sequence {}, lower than the accepted {stored}",
            raw.sequence
        )));
    }
    let expires = DateTime::parse_from_rfc3339(&raw.expires)
        .map_err(|_| {
            invalid(format!(
                "the pointer expiry {:?} is not RFC 3339",
                raw.expires
            ))
        })?
        .with_timezone(&Utc);
    if !safe_segment(&raw.client.id) || !is_hex(&raw.client.sha256, 64) {
        return Err(invalid("the pointer's client entry is malformed"));
    }
    let mut names = HashSet::new();
    for pack in &raw.packs {
        if !safe_segment(&pack.name) || !safe_segment(&pack.id) || !is_hex(&pack.sha256, 64) {
            return Err(invalid(format!(
                "the pointer's pack {:?} is malformed",
                pack.name
            )));
        }
        if !names.insert(pack.name.to_ascii_lowercase()) {
            return Err(invalid(format!(
                "the pointer names pack {:?} twice",
                pack.name
            )));
        }
    }
    let lower = |pin: Pin| Pin {
        sha256: pin.sha256.to_ascii_lowercase(),
        ..pin
    };
    Ok(Pointer {
        channel: raw.channel,
        sequence: raw.sequence,
        expires,
        client: lower(raw.client),
        packs: raw
            .packs
            .into_iter()
            .map(|pack| PackPin {
                sha256: pack.sha256.to_ascii_lowercase(),
                ..pack
            })
            .collect(),
        stack_crc: raw.stack_crc,
        legacy_identity: raw.legacy_identity,
    })
}

/// Hash, signature, `format`, then the fields of a release manifest; `type` must be `release`,
/// `component` and `id` the ones asked for, `min_launcher` not above this launcher.
fn release_fields(
    body: &[u8],
    signature: Option<&[u8]>,
    keys: &TrustedKeys,
    expected_component: &str,
    expected_id: &str,
    expected_sha256: &str,
    launcher: Version,
) -> Result<(RawRelease, Option<Version>), Reject> {
    let what = format!("release manifest {expected_component} {expected_id}");
    if !sha256_matches(body, expected_sha256) {
        return Err(invalid(format!(
            "{what}: its SHA-256 differs from the channel pointer"
        )));
    }
    if let Some(signature) = signature {
        verify_detached(body, signature, &keys.release)
            .map_err(|e| invalid(format!("{what}: {e}")))?;
    }
    let value: Value = serde_json::from_slice(body).map_err(|e| invalid(format!("{what}: {e}")))?;
    if !value.is_object() {
        return Err(invalid(format!("{what} is not a JSON object")));
    }
    check_format(&value, &what)?;
    let raw: RawRelease =
        serde_json::from_value(value).map_err(|e| invalid(format!("{what}: {e}")))?;
    if raw.kind != "release" || raw.component != expected_component || raw.id != expected_id {
        return Err(invalid(format!(
            "{what}: the file is {} {} {}",
            raw.kind, raw.component, raw.id
        )));
    }
    let min_launcher =
        match &raw.min_launcher {
            None => None,
            Some(text) => Some(Version::parse(text).ok_or_else(|| {
                invalid(format!("{what}: min_launcher {text:?} is not a version"))
            })?),
        };
    if let Some(required) = min_launcher.filter(|required| *required > launcher) {
        return Err(Reject::TooOld(format!(
            "{what} needs launcher {} (this is {})",
            required.short(),
            launcher.short()
        )));
    }
    if let Some((name, value)) = raw.crc.iter().find(|(_, value)| !is_hex(value, 8)) {
        return Err(invalid(format!(
            "{what}: crc {name} {value:?} is not 8 hex digits"
        )));
    }
    Ok((raw, min_launcher))
}

/// Every path passes [`checked_name`], no two are equal ignoring case, and every sha256 is 64
/// hex digits (`size` and `zsize` are required by the schema).
fn check_files<'a>(
    files: impl IntoIterator<Item = &'a FileEntry>,
    what: &str,
) -> Result<(), Reject> {
    let mut seen = HashSet::new();
    for file in files {
        let name = checked_name(&file.path)
            .map_err(|_| invalid(format!("{what}: unsafe path {:?}", file.path)))?;
        if !seen.insert(name.to_lowercase()) {
            return Err(invalid(format!("{what}: {:?} is listed twice", file.path)));
        }
        if !is_hex(&file.sha256, 64) {
            return Err(invalid(format!(
                "{what}: {:?} has no valid sha256",
                file.path
            )));
        }
    }
    Ok(())
}

fn lowercase_hashes(files: Vec<FileEntry>) -> Vec<FileEntry> {
    files
        .into_iter()
        .map(|file| FileEntry {
            sha256: file.sha256.to_ascii_lowercase(),
            ..file
        })
        .collect()
}

/// The client release manifest a pointer pins (5.1, 6.1 step 4): the pinned bytes, signed by a
/// trusted release key.
pub fn parse_client(
    body: &[u8],
    signature: &[u8],
    pin: &Pin,
    keys: &TrustedKeys,
    launcher: Version,
) -> Verdict<ClientRelease> {
    let checked = || -> Result<ClientRelease, Reject> {
        let (raw, min_launcher) = release_fields(
            body,
            Some(signature),
            keys,
            "client",
            &pin.id,
            &pin.sha256,
            launcher,
        )?;
        let what = format!("client release {}", pin.id);
        if raw.files.is_empty() {
            return Err(invalid(format!("{what} lists no files")));
        }
        check_files(&raw.files, &what)?;
        Ok(ClientRelease {
            id: raw.id,
            min_launcher,
            data_formats: raw.data_formats,
            crc: raw.crc,
            files: lowercase_hashes(raw.files),
        })
    };
    checked().map_or_else(Verdict::from, Verdict::Valid)
}

/// An official pack release manifest a pointer pins (5.2, 6.1 step 4): the pinned bytes; a
/// signature, when served, must verify with a trusted release key; its `data_format` must be one
/// the client loads.
pub fn parse_pack(
    body: &[u8],
    signature: Option<&[u8]>,
    pin: &PackPin,
    keys: &TrustedKeys,
    launcher: Version,
    client_formats: &[u64],
) -> Verdict<PackRelease> {
    let checked = || -> Result<PackRelease, Reject> {
        let component = format!("pack/{}", pin.name);
        let (raw, _) = release_fields(
            body,
            signature,
            keys,
            &component,
            &pin.id,
            &pin.sha256,
            launcher,
        )?;
        let what = format!("pack release {component} {}", pin.id);
        let data_format = raw
            .data_format
            .ok_or_else(|| invalid(format!("{what} has no data_format")))?;
        if !client_formats.contains(&data_format) {
            return Err(invalid(format!(
                "{what} needs data format {data_format}, the client loads {client_formats:?}"
            )));
        }
        let sets = raw.variants.iter().chain(&raw.options);
        check_files(
            raw.files.iter().chain(sets.flat_map(|set| &set.files)),
            &what,
        )?;
        let lower = |sets: Vec<FileSet>| -> Vec<FileSet> {
            sets.into_iter()
                .map(|set| FileSet {
                    id: set.id,
                    files: lowercase_hashes(set.files),
                })
                .collect()
        };
        Ok(PackRelease {
            name: pin.name.clone(),
            id: raw.id,
            mandatory: pin.mandatory,
            data_format,
            files: lowercase_hashes(raw.files),
            variants: lower(raw.variants),
            options: lower(raw.options),
        })
    };
    checked().map_or_else(Verdict::from, Verdict::Valid)
}

// ---- stored sequence -------------------------------------------------------------------------

/// The highest pointer `sequence` accepted per channel (5.4), in `content-channels.json` under
/// the launcher data root ([`AppPaths::content_channels`]). A missing or unreadable file reads
/// as 0 for every channel.
#[derive(Clone, Debug)]
pub struct SequenceStore {
    path: PathBuf,
}

impl SequenceStore {
    pub fn new(paths: &AppPaths) -> Self {
        Self {
            path: paths.content_channels(),
        }
    }

    fn read(&self) -> BTreeMap<String, u64> {
        fsutil::read_limited(&self.path, MAX_POINTER_BYTES)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// The highest accepted sequence of `channel`, 0 when none was stored.
    pub fn get(&self, channel: &str) -> u64 {
        self.read().get(channel).copied().unwrap_or(0)
    }

    /// Raises the stored sequence of `channel` to `sequence` (never lowers it), atomically.
    pub fn record(&self, channel: &str, sequence: u64) -> io::Result<()> {
        let mut channels = self.read();
        let stored = channels.entry(channel.to_owned()).or_insert(0);
        if *stored >= sequence && self.path.is_file() {
            return Ok(());
        }
        *stored = (*stored).max(sequence);
        let json = serde_json::to_vec_pretty(&channels).map_err(io::Error::other)?;
        fsutil::atomic_write(&self.path, &json)
    }
}
