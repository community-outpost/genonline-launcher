//! PATCH_FORMAT v2, phase A: the signed content check (6.1 steps 1-4, 6.6, 6.7, 11.1, 11.2).
//!
//! The check reads `<base>/v2/channels/<channel>/<game>.json` and its `.minisig` from each content
//! base in order (one pointer per channel and game, [`V2Game`]), and accepts the first pointer
//! whose detached minisign signature verifies with a trusted channel key, whose `format`, `type`,
//! `channel` and `game` match, whose `sequence` is not lower than the highest one stored for that
//! channel and game and that has not expired. It then fetches
//! the client release manifest the pointer names (pinned by its sha256 and signed by a trusted
//! release key) and every official pack manifest (pinned by its sha256; a signature, when one is
//! served, must verify with a release key), with fallback per request over all bases. Only a
//! fully valid check stores the pointer's `sequence` ([`SequenceStore`]).
//!
//! Phase A builds the check. `content_format` is per channel: the shipped configuration keeps
//! `live` on `legacy`, where the legacy `manifest.json` path is unchanged, and puts `test` on
//! `v2`. v2 is [`enabled`] for a channel only when the configuration says `v2` for it **and**
//! both compiled-in key lists ([`RELEASE_KEYS`], [`CHANNEL_KEYS`]) hold a key.
//!
//! Phase B1 adds the hard-link store and the manifest cache
//! ([`store`]), the object download ([`V2Client::fetch_objects`], zstd), and the client release
//! folder build, swap and start-up recovery ([`client_folder`]). Phase B2 adds the official packs:
//! their scope (checked by [`parse_pack`]), the variant and option selection and the pack release
//! folders with `current.json` ([`packs`]), the pack manifest cache, and the whole-target install
//! (packs first, the client last) with the start-up recovery entry point ([`install`]). Not built
//! yet: the channel switch, user and map packs and the `execrc_60` consistency check (13.3), which
//! this check never consults.
//!
//! Phase B3 makes everything per channel and game: the pointer path and its `game` field, the
//! stored sequence and the client folders (`client\<channel>\<game>\`). Channel names are any
//! safe segment (`live`, `test`, `dev`). [`describe()`] runs the client's `-describe` and
//! [`use_v2`] is the 13.2 gate that picks the client to start. The home calls all of it through
//! `crate::v2_home` (T6): the check, the install, the start-up recovery, adopt and the cleanup;
//! the game starts from the client folder (`process::plan_launch_v2`).
//!
//! Release manifests are per game too (for the publisher): the check fetches
//! `v2/releases/<game>/client/<id>.json` and `v2/releases/<game>/pack/<name>/<id>.json`, each
//! manifest's `game` must be the pointer's, a client lists `genonline_<game>.exe` and only files in
//! the client scope ([`packs::client_scope`]), and the manifest cache is
//! `store\manifests\<game>\…`. Objects stay shared. [`TrustedKeys::verify_release`],
//! [`TrustedKeys::verify_channel`], [`packs::check_scope`], [`packs::check_sets`] and
//! [`decode_object`] let the publisher's `verify` run the same checks; [`parse_pointer`] is the
//! pointer check without a stored sequence or expiry. The publisher itself is [`publish`]
//! (`examples/patch_pack`).
//!
//! The parsing and classification functions are pure (bytes, trusted keys, stored sequence, the
//! current time and this launcher's version); [`V2Client`] does the HTTP part.

pub mod adopt;
pub mod cleanup;
pub mod client_folder;
pub mod describe;
mod fetch;
pub mod install;
mod objects;
pub mod packs;
#[cfg(test)]
mod packs_tests;
pub mod publish;
pub mod store;
#[cfg(test)]
mod store_tests;
#[cfg(test)]
mod tests;

pub use client_folder::{ClientFolders, ClientProcesses, Installed, Recovery, Swapped};
pub use describe::{
    DescribeOutcome, DescribeRunner, Description, Gate, describe, describe_with, use_v2,
    use_v2_with,
};
pub use fetch::{Timing, V2Client};
pub use install::{
    PackInstalled, PackSettings, StartupRecovery, TargetInstalled, install_target,
    recover_at_startup,
};
pub use objects::{ObjectReport, decode_object};
pub use packs::{PackChoice, PackFolders, PackRecord, Selection, select};
pub use store::{CachedManifest, InstallError, ObjectStore};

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
/// A release holds at most 16 GiB of files (6.2 step 2).
pub const MAX_RELEASE_TOTAL: u64 = 16 * 1024 * 1024 * 1024;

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

    /// A detached signature (`.minisig` text) over the exact bytes by a release key, as the
    /// check verifies a client manifest or a signed pack manifest.
    pub fn verify_release(&self, data: &[u8], signature: &[u8]) -> Result<(), String> {
        verify_detached(data, signature, &self.release)
    }

    /// A detached signature over the exact bytes by a channel key, as the check verifies a
    /// channel pointer.
    pub fn verify_channel(&self, data: &[u8], signature: &[u8]) -> Result<(), String> {
        verify_detached(data, signature, &self.channel)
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

/// v2 is used on `channel` only when `content_format` says `v2` for that channel and both
/// compiled-in key lists hold a key (PATCH_FORMAT 13.2).
pub fn enabled(settings: &UpdaterSettings, channel: &str) -> bool {
    enabled_with(
        settings,
        channel,
        &TrustedKeys::compiled_in().unwrap_or_default(),
    )
}

/// [`enabled`] with explicit key lists.
pub fn enabled_with(settings: &UpdaterSettings, channel: &str, keys: &TrustedKeys) -> bool {
    settings.content_format.of(channel) == ContentFormat::V2 && keys.is_configured()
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

// ---- games ----------------------------------------------------------------------------------

/// The game a channel pointer and a client folder are for (PATCH_FORMAT 5.4, 3.1). Its machine
/// name is used in URLs, folder names, the pointer's `game` and `content-channels.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum V2Game {
    ZeroHour,
    Generals,
}

impl V2Game {
    pub const ALL: [Self; 2] = [Self::ZeroHour, Self::Generals];

    /// `zerohour` or `generals`.
    pub fn machine_name(self) -> &'static str {
        match self {
            Self::ZeroHour => "zerohour",
            Self::Generals => "generals",
        }
    }

    /// The client exe in its client folder, `genonline_<game>.exe` (6.8): started without Easy
    /// Anti-Cheat, and the one asked for `-describe`.
    pub fn client_exe(self) -> String {
        format!("genonline_{}.exe", self.machine_name())
    }

    /// Its Easy Anti-Cheat launcher beside it, `genonline_<game>_protected.exe` (6.8).
    pub fn protected_exe(self) -> String {
        format!("genonline_{}_protected.exe", self.machine_name())
    }

    /// The game of an exact machine name.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|game| game.machine_name() == name)
    }
}

impl From<crate::detect::Game> for V2Game {
    fn from(game: crate::detect::Game) -> Self {
        match game {
            crate::detect::Game::ZeroHour => Self::ZeroHour,
            crate::detect::Game::Generals => Self::Generals,
        }
    }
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
    /// A safe segment, unique among the release's variants (or options).
    pub id: String,
    #[serde(default)]
    pub files: Vec<FileEntry>,
    /// Variants: the vertical resolutions it fits (inclusive).
    #[serde(default)]
    pub fits: Option<Fits>,
    /// Options: on unless the player turned it off.
    #[serde(default)]
    pub default: bool,
}

/// The game resolutions a variant fits (5.2), by height, inclusive.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub struct Fits {
    pub min_height: u32,
    pub max_height: u32,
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
    pub game: V2Game,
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
    game: String,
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
    /// The pinned SHA-256 of the manifest's exact bytes (lowercase hex).
    pub manifest_sha256: String,
    pub files: Vec<FileEntry>,
    pub variants: Vec<FileSet>,
    pub options: Vec<FileSet>,
    /// Normalized (`\` separators): an exact path, or `dir\**` (3.4). Only `generals_online`.
    pub exclude: Vec<String>,
}

#[derive(Deserialize)]
struct RawRelease {
    #[serde(rename = "type")]
    kind: String,
    component: String,
    #[serde(default)]
    game: Option<String>,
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
    #[serde(default)]
    exclude: Vec<String>,
}

/// What the check found: the target client release and the official packs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// The base that served the accepted pointer.
    pub source: Url,
    pub pointer: Pointer,
    pub client: ClientRelease,
    /// The client manifest's exact bytes and signature, for the manifest cache (7.1).
    pub client_manifest: SignedBytes,
    pub packs: Vec<PackRelease>,
    /// The exact bytes of each pack manifest, in the order of `packs`, for the cache (7.1).
    pub pack_manifests: Vec<PackManifest>,
}

/// A pack manifest's exact bytes and its `.minisig`, when one was served.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackManifest {
    pub body: Vec<u8>,
    pub signature: Option<Vec<u8>>,
}

/// A document's exact bytes and its detached `.minisig`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedBytes {
    pub body: Vec<u8>,
    pub signature: Vec<u8>,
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
    /// (`main_page::Event::LauncherTooOld`; the home sends it through `v2_home::check_event`).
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
    game: V2Game,
    stored: u64,
    now: DateTime<Utc>,
) -> Verdict<Pointer> {
    if !pointer_shaped(body) {
        return Verdict::Unreachable("the answer is not a channel pointer".into());
    }
    if let Err(error) = verify_detached(body, signature, &keys.channel) {
        return Verdict::Invalid(format!("channel pointer: {error}"));
    }
    match pointer_fields(body, channel, game, stored) {
        Err(reject) => reject.into(),
        Ok(pointer) if pointer.expires <= now => Verdict::Stale(format!(
            "the {channel} {} pointer {} expired at {}",
            game.machine_name(),
            pointer.sequence,
            pointer.expires.to_rfc3339()
        )),
        Ok(pointer) => Verdict::Valid(pointer),
    }
}

fn pointer_fields(
    body: &[u8],
    channel: &str,
    game: V2Game,
    stored: u64,
) -> Result<Pointer, Reject> {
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
    if V2Game::parse(&raw.game) != Some(game) {
        return Err(invalid(format!(
            "the pointer is for game {:?}, not {:?}",
            raw.game,
            game.machine_name()
        )));
    }
    if raw.sequence < stored {
        return Err(invalid(format!(
            "the {channel} {} pointer has sequence {}, lower than the accepted {stored}",
            game.machine_name(),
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
    if let Some((name, value)) = raw.stack_crc.iter().find(|(_, value)| !is_hex(value, 8)) {
        return Err(invalid(format!(
            "the pointer's stack_crc {name} {value:?} is not 8 hex digits"
        )));
    }
    if let Some(identity) = raw
        .legacy_identity
        .as_ref()
        .filter(|identity| !safe_segment(identity))
    {
        return Err(invalid(format!(
            "the pointer's legacy_identity {identity:?} is not a safe token"
        )));
    }
    let lower = |pin: Pin| Pin {
        sha256: pin.sha256.to_ascii_lowercase(),
        ..pin
    };
    Ok(Pointer {
        channel: raw.channel,
        game,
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

/// A channel pointer as the check reads it (5.4), for the publisher's `promote` and `verify`: the
/// signature by a trusted channel key, then every field ([`classify_pointer`] without the stored
/// sequence and the expiry). The error says why it is refused.
pub fn parse_pointer(
    body: &[u8],
    signature: &[u8],
    keys: &TrustedKeys,
    channel: &str,
    game: V2Game,
) -> Result<Pointer, String> {
    verify_detached(body, signature, &keys.channel)
        .map_err(|error| format!("channel pointer: {error}"))?;
    pointer_fields(body, channel, game, 0).map_err(|reject| match reject {
        Reject::TooOld(detail) | Reject::Invalid(detail) => detail,
    })
}

/// Hash, signature, `format`, then the fields of a release manifest; `type` must be `release`,
/// `component`, `game` and `id` the ones asked for, `min_launcher` not above this launcher.
#[allow(clippy::too_many_arguments)]
fn release_fields(
    body: &[u8],
    signature: Option<&[u8]>,
    keys: &TrustedKeys,
    expected_game: V2Game,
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
    if raw.game.as_deref().and_then(V2Game::parse) != Some(expected_game) {
        return Err(invalid(format!(
            "{what}: the release is for game {:?}, not {:?}",
            raw.game.as_deref().unwrap_or("(none)"),
            expected_game.machine_name()
        )));
    }
    let min_launcher = match &raw.min_launcher {
        None => None,
        Some(text) => Some(check_min_launcher(text, launcher, &what)?),
    };
    if let Some((name, value)) = raw.crc.iter().find(|(_, value)| !is_hex(value, 8)) {
        return Err(invalid(format!(
            "{what}: crc {name} {value:?} is not 8 hex digits"
        )));
    }
    Ok((raw, min_launcher))
}

/// `min_launcher` (5.1): `MAJOR.MINOR.PATCH[.REVISION]`, decimal parts of at most 65535. A
/// higher one than this launcher means "launcher too old" (6.7). A version this launcher cannot
/// read but that is still version-shaped (decimal parts separated by dots, optionally followed by
/// `-` or `+` and a suffix of letters, digits, `.` and `-`; `2.1.0-beta`, `99999.0.0`, `1.1`) is
/// compared by its numeric parts: newer means launcher too old, otherwise it is invalid.
fn check_min_launcher(text: &str, launcher: Version, what: &str) -> Result<Version, Reject> {
    let too_old = || {
        Reject::TooOld(format!(
            "{what} needs launcher {text} (this is {})",
            launcher.short()
        ))
    };
    if let Some(required) = Version::parse(text) {
        return if required > launcher {
            Err(too_old())
        } else {
            Ok(required)
        };
    }
    match version_shaped_is_newer(text, launcher) {
        Some(true) => Err(too_old()),
        _ => Err(invalid(format!(
            "{what}: min_launcher {text:?} is not a version this launcher reads"
        ))),
    }
}

/// For a version-shaped text (see [`check_min_launcher`]): whether its numeric parts are above
/// `launcher`. `None` when the text is not version-shaped.
fn version_shaped_is_newer(text: &str, launcher: Version) -> Option<bool> {
    let (numbers, suffix) = match text.find(['-', '+']) {
        Some(at) => (&text[..at], Some(&text[at + 1..])),
        None => (text, None),
    };
    if let Some(suffix) = suffix
        && (suffix.is_empty()
            || !suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+')))
    {
        return None;
    }
    let parts: Vec<&str> = numbers.split('.').collect();
    if parts
        .iter()
        .any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    // Compare part by part as unbounded decimals (no leading zeros: longer is larger).
    let ours = launcher.0.map(|part| part.to_string());
    for index in 0..parts.len().max(ours.len()) {
        let theirs = parts.get(index).map_or("0", |part| {
            let trimmed = part.trim_start_matches('0');
            if trimmed.is_empty() { "0" } else { trimmed }
        });
        let mine = ours.get(index).map_or("0", String::as_str);
        match (theirs.len(), theirs).cmp(&(mine.len(), mine)) {
            std::cmp::Ordering::Equal => {}
            ordering => return Some(ordering.is_gt()),
        }
    }
    Some(false)
}

/// Every path passes [`v2_checked_name`], no two name the same file for Windows
/// ([`windows_key`]), every sha256 is 64 hex digits, a non-empty file has an object no larger
/// than [`max_object_size`], and the files total at most [`MAX_RELEASE_TOTAL`] (`size` and
/// `zsize` are required by the schema).
fn check_files<'a>(
    files: impl IntoIterator<Item = &'a FileEntry>,
    what: &str,
) -> Result<(), Reject> {
    let mut seen = HashSet::new();
    let mut total = 0u64;
    for file in files {
        let name = v2_checked_name(&file.path).map_err(|e| invalid(format!("{what}: {e}")))?;
        if !seen.insert(windows_key(&name)) {
            return Err(invalid(format!("{what}: {:?} is listed twice", file.path)));
        }
        if file.size > 0 && file.zsize == 0 {
            return Err(invalid(format!("{what}: {:?} has no object", file.path)));
        }
        if file.zsize > max_object_size(file.size) {
            return Err(invalid(format!(
                "{what}: the object of {:?} ({} bytes) is too large for {} bytes",
                file.path, file.zsize, file.size
            )));
        }
        total = total.saturating_add(file.size);
        if total > MAX_RELEASE_TOTAL {
            return Err(invalid(format!("{what} is larger than 16 GiB")));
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

/// A device name Windows reserves in every folder, with or without an extension and with
/// trailing spaces before the extension (`CON`, `nul.txt`, `COM1 .dat`, `LPT²`).
fn reserved_device(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_lowercase();
    if matches!(
        stem.as_str(),
        "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
    ) {
        return true;
    }
    let number = stem
        .strip_prefix("com")
        .or_else(|| stem.strip_prefix("lpt"));
    let mut chars = number.unwrap_or_default().chars();
    matches!(
        (chars.next(), chars.next()),
        (Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'), None)
    )
}

/// A release file path (PATCH_FORMAT 5.1, 11.4): [`checked_name`] (containment, no drive or
/// stream, no control characters), and no component that is a Windows reserved device name or
/// ends with a dot or a space (Windows would strip those and alias another name). Returns the
/// normalized relative path with `\` separators.
pub fn v2_checked_name(name: &str) -> Result<String, String> {
    let checked = checked_name(name).map_err(|_| format!("unsafe path {name:?}"))?;
    for component in checked.split('\\') {
        if component.ends_with(['.', ' ']) {
            return Err(format!("{name:?} ends a name with a dot or a space"));
        }
        if reserved_device(component) {
            return Err(format!("{name:?} names a Windows device"));
        }
    }
    Ok(checked)
}

/// The name Windows uses for a relative path, for uniqueness: `\` separators, no empty or `.`
/// components, trailing dots and spaces stripped, case-insensitive.
pub fn windows_key(name: &str) -> String {
    name.split(['/', '\\'])
        .filter(|segment| !segment.is_empty() && *segment != ".")
        .map(|segment| segment.trim_end_matches(['.', ' ']).to_lowercase())
        .collect::<Vec<_>>()
        .join("\\")
}

/// The largest object accepted for a file of `size` bytes: zstd's worst case for incompressible
/// data is a little above the size, plus the frame header and checksum.
pub fn max_object_size(size: u64) -> u64 {
    size.saturating_add(size / 128).saturating_add(1024)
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
/// trusted release key, for `game` (the pointer's), listing `genonline_<game>.exe` and only files
/// in the client scope ([`packs::client_scope`]).
pub fn parse_client(
    body: &[u8],
    signature: &[u8],
    pin: &Pin,
    game: V2Game,
    keys: &TrustedKeys,
    launcher: Version,
) -> Verdict<ClientRelease> {
    let checked = || -> Result<ClientRelease, Reject> {
        let (raw, min_launcher) = release_fields(
            body,
            Some(signature),
            keys,
            game,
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
        if let Some(file) = raw
            .files
            .iter()
            .find(|file| packs::client_scope(&file.path).is_none())
        {
            return Err(invalid(format!(
                "{what}: {:?} is not in the client scope",
                file.path
            )));
        }
        let exe = game.client_exe();
        if !raw
            .files
            .iter()
            .any(|file| windows_key(&file.path) == windows_key(&exe))
        {
            return Err(invalid(format!("{what} does not list {exe}")));
        }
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

/// An official pack release manifest a pointer pins (5.2, 6.1 step 4): the pinned bytes, for
/// `game` (the pointer's); a signature, when served, must verify with a trusted release key; its
/// `data_format` must be one the client loads.
pub fn parse_pack(
    body: &[u8],
    signature: Option<&[u8]>,
    pin: &PackPin,
    game: V2Game,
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
            game,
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
        packs::check_sets(&raw.variants, &raw.options)
            .map_err(|e| invalid(format!("{what}: {e}")))?;
        let sets = raw.variants.iter().chain(&raw.options);
        let exclude = packs::check_scope(
            &pin.name,
            raw.files.iter().chain(sets.flat_map(|set| &set.files)),
            &raw.exclude,
        )
        .map_err(|e| invalid(format!("{what}: {e}")))?;
        let lower = |sets: Vec<FileSet>| -> Vec<FileSet> {
            sets.into_iter()
                .map(|set| FileSet {
                    files: lowercase_hashes(set.files),
                    ..set
                })
                .collect()
        };
        Ok(PackRelease {
            name: pin.name.clone(),
            id: raw.id,
            mandatory: pin.mandatory,
            data_format,
            manifest_sha256: pin.sha256.to_ascii_lowercase(),
            files: lowercase_hashes(raw.files),
            variants: lower(raw.variants),
            options: lower(raw.options),
            exclude,
        })
    };
    checked().map_or_else(Verdict::from, Verdict::Valid)
}

// ---- stored sequence -------------------------------------------------------------------------

/// The highest pointer `sequence` accepted per channel and game (5.4), in `content-channels.json`
/// under the launcher data root ([`AppPaths::content_channels`]) as
/// `{"<channel>": {"<game>": <sequence>}}`. A missing or unreadable file reads as 0 for every
/// channel and game.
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

    /// The stored map; a missing file is empty, and an unreadable or corrupt one too (logged).
    fn read(&self) -> BTreeMap<String, BTreeMap<String, u64>> {
        let bytes = match fsutil::read_limited(&self.path, MAX_POINTER_BYTES) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return BTreeMap::new(),
            Err(error) => {
                crate::log::warning(
                    AREA,
                    &format!(
                        "{} is not valid ({error}); every channel reads as 0",
                        self.path.display()
                    ),
                );
                return BTreeMap::new();
            }
        };
        serde_json::from_slice(&bytes).unwrap_or_else(|error| {
            crate::log::warning(
                AREA,
                &format!(
                    "{} is not valid JSON ({error}); every channel reads as 0",
                    self.path.display()
                ),
            );
            BTreeMap::new()
        })
    }

    /// The highest accepted sequence of `game` on `channel`, 0 when none was stored.
    pub fn get(&self, channel: &str, game: V2Game) -> u64 {
        self.read()
            .get(channel)
            .and_then(|games| games.get(game.machine_name()))
            .copied()
            .unwrap_or(0)
    }

    /// An exclusive lock over the read-modify-write of [`Self::record`], across threads and
    /// processes (`content-channels.json.lock`, `LockFileEx`; released when the handle closes,
    /// also when the process dies).
    fn lock(&self) -> io::Result<std::fs::File> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut path = self.path.clone().into_os_string();
        path.push(".lock");
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(PathBuf::from(path))?;
        file.lock()?;
        Ok(file)
    }

    /// Raises the stored sequence of `game` on `channel` to `sequence` (never lowers it),
    /// atomically. The file is re-read under [`Self::lock`], so records of other channels and
    /// games are never lost.
    pub fn record(&self, channel: &str, game: V2Game, sequence: u64) -> io::Result<()> {
        let _lock = self.lock()?;
        let mut channels = self.read();
        let stored = channels
            .entry(channel.to_owned())
            .or_default()
            .entry(game.machine_name().to_owned())
            .or_insert(0);
        if *stored >= sequence && self.path.is_file() {
            return Ok(());
        }
        *stored = (*stored).max(sequence);
        let json = serde_json::to_vec_pretty(&channels).map_err(io::Error::other)?;
        fsutil::atomic_write(&self.path, &json)
    }
}
