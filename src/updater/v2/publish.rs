//! The v2 publisher (PATCH_FORMAT 10): what `examples/patch_pack`'s `client`, `pack`, `promote`
//! and `verify` commands do, writing a **publish folder** that mirrors the `v2/` tree of a content
//! base (4.1), so uploading is a plain sync.
//!
//! - `client` and `pack` read a folder, refuse what the launcher would refuse (paths, Windows
//!   name collisions, the client scope or the pack scope, the client exe), store every new file
//!   body as an object (`v2/objects/<aa>/<sha256>.zst`, verified with the launcher's own
//!   [`decode_object`] before it is written; an object that exists is verified, never rewritten),
//!   then write the release manifest and, when signed, its `.minisig`. Before anything is
//!   written the manifest goes through the launcher's own [`parse_client`] / [`parse_pack`]. A
//!   release that exists is never replaced: the same bytes are a no-op, other bytes an error.
//! - `promote` checks the pinned releases with [`parse_client`] / [`parse_pack`] and the release
//!   public keys, numbers the pointer from the previous one, signs it and checks it with
//!   [`parse_pointer`].
//! - `verify` re-runs those checks on every pointer and release of a publish folder and decodes
//!   every object they name.
//!
//! Output is deterministic: files in a fixed order, pretty JSON in a fixed key order, and a
//! `created` time only from `--created` or `SOURCE_DATE_EPOCH` ([`created_time`]), never the
//! clock. Signatures are not: minisign randomizes them, so an unchanged release keeps the
//! signature it has.
//!
//! This module is always compiled but needs no crate the launcher does not already link: zstd
//! compression and minisign signing are passed in ([`Compress`], [`Signer`]) by the example and the
//! tests, from `publish/tools.rs`, which uses the `zstd` and `minisign` dev-dependencies and is
//! never part of the launcher. Nothing in the shipped executable calls this module, so the linker
//! drops it (no feature flag, so `cargo clippy --all-targets` still builds the example).

use super::{
    FileEntry, FileSet, Fits, PackPin, Pin, TrustedKeys, V2Game, Verdict,
    client_folder::IDENTITY_FILE, decode_object, max_object_size, packs, parse_client, parse_pack,
    parse_pointer, safe_segment, v2_checked_name, windows_key,
};
use crate::{fsutil, selfupdate::Version, updater::plan};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
};

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) mod tools;

/// The publisher's commands; a first argument naming one starts it ([`is_v2_command`]).
pub const COMMANDS: [&str; 5] = ["keygen", "client", "pack", "promote", "verify"];

/// The channels `promote` writes.
pub const CHANNELS: [&str; 3] = ["live", "stage", "dev"];

/// `expires` defaults to this many days after `created` (5.4).
pub const DEFAULT_EXPIRY_DAYS: i64 = 90;

/// zstd-compresses a file body into one frame with its content size in the header and a window
/// of at most `2^window_log` bytes ([`window_log`]).
pub type Compress = fn(&[u8], u32) -> Result<Vec<u8>, String>;

/// A minisign secret key.
pub trait Signer {
    /// Its public key's base64 line (what `installer/content-<name>.key.pub` lists).
    fn public_key(&self) -> String;
    /// A detached `.minisig` over the exact bytes; `file` names the file in the trusted comment.
    fn sign(&self, data: &[u8], file: &str) -> Result<Vec<u8>, String>;
}

/// Any `min_launcher` is low enough: the publisher checks the manifest, not this launcher.
const ANY_LAUNCHER: Version = Version([u16::MAX; 4]);

/// The arguments start a v2 command (`keygen`, `client`, ...), not the legacy form
/// `<input folder> --version <ver> ...`. The legacy form always has `--version`, which no v2
/// command takes, so a legacy input folder named like a command still packs the legacy way.
pub fn is_v2_command(args: &[String]) -> bool {
    args.first()
        .is_some_and(|first| COMMANDS.contains(&first.as_str()))
        && !args.iter().any(|arg| arg == "--version")
}

/// The window log for an object of `size` bytes: `log2(next_pow2(size))`, within the launcher
/// decoder's bounds (1 MiB to 128 MiB, `objects::decode_stream`), so [`decode_object`] accepts
/// the frame.
pub fn window_log(size: u64) -> u32 {
    size.max(1)
        .checked_next_power_of_two()
        .unwrap_or(u64::MAX)
        .clamp(1 << 20, 128 << 20)
        .trailing_zeros()
}

/// The `created` time: `--created` (RFC 3339) if given, else `SOURCE_DATE_EPOCH` (Unix seconds)
/// if set, else none. Never the clock, so the same input gives the same bytes.
pub fn created_time(
    flag: Option<&str>,
    source_date_epoch: Option<&str>,
) -> Result<Option<DateTime<Utc>>, String> {
    if let Some(text) = flag {
        return parse_time(text, "--created").map(Some);
    }
    match source_date_epoch.map(str::trim).filter(|t| !t.is_empty()) {
        None => Ok(None),
        Some(text) => text
            .parse::<i64>()
            .ok()
            .and_then(|seconds| DateTime::from_timestamp(seconds, 0))
            .map(Some)
            .ok_or_else(|| format!("SOURCE_DATE_EPOCH {text:?} is not a Unix time")),
    }
}

/// `--expires`: `<days>d` after `created`, or an RFC 3339 time; 90 days when absent.
pub fn expires_time(flag: Option<&str>, created: DateTime<Utc>) -> Result<DateTime<Utc>, String> {
    let Some(text) = flag else {
        return Ok(created + Duration::days(DEFAULT_EXPIRY_DAYS));
    };
    if let Some(days) = text.strip_suffix('d') {
        return match days.parse::<i64>() {
            Ok(days @ 1..=3650) => Ok(created + Duration::days(days)),
            _ => Err(format!(
                "--expires {text:?}: 1d to 3650d, or an RFC 3339 time"
            )),
        };
    }
    parse_time(text, "--expires")
}

fn parse_time(text: &str, what: &str) -> Result<DateTime<Utc>, String> {
    DateTime::parse_from_rfc3339(text)
        .map(|time| time.with_timezone(&Utc))
        .map_err(|_| format!("{what} {text:?} is not an RFC 3339 time"))
}

fn rfc3339(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Secs, true)
}

// ---- the publish folder (4.1) -------------------------------------------------------------------

/// `<file>.minisig`.
pub fn signature_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".minisig");
    name.into()
}

/// `v2/objects/<aa>/<sha256>.zst` (lowercase hex).
pub fn object_path(publish: &Path, sha256: &str) -> PathBuf {
    let sha256 = sha256.to_ascii_lowercase();
    publish
        .join("v2")
        .join("objects")
        .join(&sha256[..2.min(sha256.len())])
        .join(format!("{sha256}.zst"))
}

fn releases(publish: &Path, game: V2Game) -> PathBuf {
    publish
        .join("v2")
        .join("releases")
        .join(game.machine_name())
}

/// `v2/releases/<game>/client/<id>.json`.
pub fn client_path(publish: &Path, game: V2Game, id: &str) -> PathBuf {
    releases(publish, game)
        .join("client")
        .join(format!("{id}.json"))
}

/// `v2/releases/<game>/pack/<name>/<id>.json`.
pub fn pack_path(publish: &Path, game: V2Game, name: &str, id: &str) -> PathBuf {
    releases(publish, game)
        .join("pack")
        .join(name)
        .join(format!("{id}.json"))
}

/// `v2/channels/<channel>/<game>.json`.
pub fn pointer_path(publish: &Path, channel: &str, game: V2Game) -> PathBuf {
    publish
        .join("v2")
        .join("channels")
        .join(channel)
        .join(format!("{}.json", game.machine_name()))
}

fn path_error(path: &Path, error: impl std::fmt::Display) -> String {
    format!("{}: {error}", path.display())
}

/// Pretty JSON with a final newline; the key order is the order the value was built in.
fn json_bytes(value: &Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec_pretty(value).expect("a JSON value serializes");
    bytes.push(b'\n');
    bytes
}

fn sha256(data: &[u8]) -> String {
    fsutil::sha256_hex_upper(data).to_ascii_lowercase()
}

fn safe(value: &str, what: &str) -> Result<(), String> {
    if safe_segment(value) {
        Ok(())
    } else {
        Err(format!(
            "{what} {value:?} must be letters, digits, '_', '-' or '.' (not first), at most 128"
        ))
    }
}

/// Why a verdict is not valid.
fn detail<T>(verdict: Verdict<T>) -> Result<T, String> {
    match verdict {
        Verdict::Valid(value) => Ok(value),
        Verdict::LauncherTooOld(detail)
        | Verdict::Stale(detail)
        | Verdict::Unreachable(detail)
        | Verdict::Invalid(detail) => Err(detail),
    }
}

/// Every file below `input` as `(path with /, file)`, in a fixed order. Links are refused, every
/// path passes [`v2_checked_name`] and no two name the same file for Windows ([`windows_key`]).
fn collect(input: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    if !input.is_dir() {
        return Err(format!("{} is not a folder", input.display()));
    }
    let files = plan::payload_files(input).map_err(|e| path_error(input, e))?;
    if files.is_empty() {
        return Err(format!("{} contains no files", input.display()));
    }
    let mut seen = HashSet::new();
    for (name, _) in &files {
        v2_checked_name(name)?;
        if !seen.insert(windows_key(name)) {
            return Err(format!(
                "{name:?} names the same file as another one for Windows"
            ));
        }
    }
    Ok(files)
}

/// How one file body was stored.
enum Stored {
    Written,
    Reused,
    /// An empty file needs no object.
    Empty,
}

/// Stores the body of `name` as an object: compressed, checked with [`decode_object`] and
/// written when it is new; an existing object is decoded and checked, never rewritten.
fn store_object(
    publish: &Path,
    name: &str,
    data: &[u8],
    compress: Compress,
) -> Result<(FileEntry, Stored), String> {
    let size = data.len() as u64;
    let sha = sha256(data);
    let entry = |zsize: u64| FileEntry {
        path: name.to_owned(),
        size,
        zsize,
        sha256: sha.clone(),
    };
    if size == 0 {
        return Ok((entry(0), Stored::Empty));
    }
    let path = object_path(publish, &sha);
    let limit = max_object_size(size);
    match fs::read(&path) {
        Ok(existing) => {
            decode_object(&existing, size, limit, &sha).map_err(|e| {
                format!(
                    "the existing object {} of {name}: {e}; it is not rewritten, remove it",
                    path.display()
                )
            })?;
            Ok((entry(existing.len() as u64), Stored::Reused))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let object = compress(data, window_log(size))?;
            decode_object(&object, size, limit, &sha)
                .map_err(|e| format!("the object of {name} does not decode: {e}"))?;
            fsutil::atomic_write(&path, &object).map_err(|e| path_error(&path, e))?;
            Ok((entry(object.len() as u64), Stored::Written))
        }
        Err(error) => Err(path_error(&path, error)),
    }
}

#[derive(Default)]
struct Objects {
    written: usize,
    reused: usize,
}

/// [`store_object`] for every file, one body in memory at a time.
fn store_objects(
    publish: &Path,
    files: &[(String, PathBuf)],
    compress: Compress,
    objects: &mut Objects,
) -> Result<Vec<FileEntry>, String> {
    let mut entries = Vec::with_capacity(files.len());
    for (name, path) in files {
        let data = fs::read(path).map_err(|e| path_error(path, e))?;
        let (entry, stored) = store_object(publish, name, &data, compress)?;
        match stored {
            Stored::Written => objects.written += 1,
            Stored::Reused => objects.reused += 1,
            Stored::Empty => {}
        }
        entries.push(entry);
    }
    Ok(entries)
}

fn files_json(entries: &[FileEntry]) -> Value {
    entries
        .iter()
        .map(|e| json!({ "path": e.path, "size": e.size, "zsize": e.zsize, "sha256": e.sha256 }))
        .collect()
}

/// Writes a release manifest that must never change: absent, it is written (its signature
/// first); present with the same bytes, nothing is rewritten (a missing signature is added, an
/// existing one must verify with `keys`); present with other bytes, it is an error. Returns
/// whether it was already there.
fn write_release(
    path: &Path,
    body: &[u8],
    signature: Option<&[u8]>,
    keys: &TrustedKeys,
) -> Result<bool, String> {
    let signature_file = signature_path(path);
    match fs::read(path) {
        Ok(existing) if existing != body => Err(format!(
            "{} already exists with different bytes; a published release is never replaced, \
             use a new id",
            path.display()
        )),
        Ok(_) => {
            if let Some(signature) = signature {
                match fs::read(&signature_file) {
                    Ok(old) => keys
                        .verify_release(body, &old)
                        .map_err(|e| path_error(&signature_file, e))?,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        fsutil::atomic_write(&signature_file, signature)
                            .map_err(|e| path_error(&signature_file, e))?
                    }
                    Err(error) => return Err(path_error(&signature_file, error)),
                }
            }
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if let Some(signature) = signature {
                fsutil::atomic_write(&signature_file, signature)
                    .map_err(|e| path_error(&signature_file, e))?;
            }
            fsutil::atomic_write(path, body).map_err(|e| path_error(path, e))?;
            Ok(false)
        }
        Err(error) => Err(path_error(path, error)),
    }
}

/// What `client` or `pack` published.
#[derive(Debug)]
pub struct Published {
    pub manifest: PathBuf,
    /// The SHA-256 of the manifest's bytes, what a pointer pins.
    pub sha256: String,
    pub files: usize,
    pub objects_written: usize,
    pub objects_reused: usize,
    /// The release already existed with these exact bytes.
    pub unchanged: bool,
}

impl Published {
    /// The lines the example prints.
    pub fn summary(&self) -> String {
        [
            format!("manifest: {}", self.manifest.display()),
            format!("sha256:   {}", self.sha256),
            format!("files:    {}", self.files),
            format!(
                "objects:  {} written, {} already there",
                self.objects_written, self.objects_reused
            ),
            if self.unchanged {
                "the release already existed with these exact bytes; nothing was rewritten".into()
            } else {
                "self-check passed: the launcher accepts the manifest".into()
            },
        ]
        .join("\n")
    }
}

// ---- client (5.1) ---------------------------------------------------------------------------------

/// `patch_pack client` (PATCH_FORMAT 10).
pub struct ClientRequest {
    /// The client folder: every file in it is a file of the release.
    pub input: PathBuf,
    pub game: V2Game,
    pub id: String,
    /// `crc.game_exe`, 8 hex digits, supplied by the game build.
    pub game_exe_crc: String,
    pub data_formats: Vec<u64>,
    pub min_launcher: Option<String>,
    pub created: Option<DateTime<Utc>>,
}

/// A client file: in the client scope ([`packs::client_scope`]) and not one of the launcher's
/// identity files, which the scope admits but the launcher writes itself.
fn check_client_file(name: &str) -> Result<(), String> {
    let key = windows_key(name);
    if [IDENTITY_FILE, packs::PACK_IDENTITY_FILE]
        .iter()
        .any(|identity| windows_key(identity) == key)
    {
        return Err(format!(
            "{name} is a launcher identity file; a client release may not ship it"
        ));
    }
    if packs::client_scope(name).is_none() {
        return Err(format!(
            "{name} is not in the client scope (executable code, plugins/, anti-cheat files); \
             publish it in a pack"
        ));
    }
    Ok(())
}

/// Publishes a client release (PATCH_FORMAT 5.1, 10): `v2/releases/<game>/client/<id>.json`, its
/// `.minisig` and its objects. `crc.exe_file_crc32` is the CRC-32 of `genonline_<game>.exe`.
pub fn publish_client(
    publish: &Path,
    request: &ClientRequest,
    compress: Compress,
    signer: &dyn Signer,
) -> Result<Published, String> {
    let game = request.game;
    safe(&request.id, "--id")?;
    let game_exe = &request.game_exe_crc;
    if game_exe.len() != 8 || !game_exe.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("--game-exe-crc {game_exe:?} is not 8 hex digits"));
    }
    if let Some(version) = &request.min_launcher
        && Version::parse(version).is_none()
    {
        return Err(format!(
            "--min-launcher {version:?} is not MAJOR.MINOR.PATCH[.REVISION]"
        ));
    }
    let files = collect(&request.input)?;
    for (name, _) in &files {
        check_client_file(name)?;
    }
    let exe_name = game.client_exe();
    let (_, exe) = files
        .iter()
        .find(|(name, _)| windows_key(name) == windows_key(&exe_name))
        .ok_or_else(|| format!("the client must contain {exe_name}"))?;
    let exe_crc = fsutil::crc32_file(exe).map_err(|e| path_error(exe, e))?;

    let mut objects = Objects::default();
    let entries = store_objects(publish, &files, compress, &mut objects)?;
    let mut manifest = Map::new();
    manifest.insert("format".into(), json!(super::FORMAT));
    manifest.insert("type".into(), json!("release"));
    manifest.insert("component".into(), json!("client"));
    manifest.insert("game".into(), json!(game.machine_name()));
    manifest.insert("id".into(), json!(request.id));
    if let Some(created) = request.created {
        manifest.insert("created".into(), json!(rfc3339(created)));
    }
    if let Some(version) = &request.min_launcher {
        manifest.insert("min_launcher".into(), json!(version));
    }
    manifest.insert(
        "crc".into(),
        json!({
            "exe_file_crc32": format!("{exe_crc:08X}"),
            "game_exe": game_exe.to_ascii_uppercase(),
        }),
    );
    manifest.insert("data_formats".into(), json!(request.data_formats));
    manifest.insert("files".into(), files_json(&entries));
    let body = json_bytes(&Value::Object(manifest));

    let signature = signer.sign(&body, &format!("{}.json", request.id))?;
    let keys = TrustedKeys::from_lists(&signer.public_key(), "")?;
    let pin = Pin {
        id: request.id.clone(),
        sha256: sha256(&body),
    };
    detail(parse_client(
        &body,
        &signature,
        &pin,
        game,
        &keys,
        ANY_LAUNCHER,
    ))
    .map_err(|e| format!("self-check: the launcher refuses the manifest: {e}"))?;
    let path = client_path(publish, game, &request.id);
    let unchanged = write_release(&path, &body, Some(&signature), &keys)?;
    Ok(Published {
        manifest: path,
        sha256: pin.sha256,
        files: entries.len(),
        objects_written: objects.written,
        objects_reused: objects.reused,
        unchanged,
    })
}

// ---- pack (5.2) -----------------------------------------------------------------------------------

/// One variant or option of `--variants` / `--options` (a JSON array of these): its files are
/// paths in the pack folder, which then are not among the release's own `files`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetSpec {
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    /// Variants only.
    #[serde(default)]
    pub fits: Option<Fits>,
    /// Options only.
    #[serde(default)]
    pub default: bool,
    pub files: Vec<String>,
}

/// Reads a `--variants` or `--options` file.
pub fn read_sets(path: &Path) -> Result<Vec<SetSpec>, String> {
    let text = fs::read(path).map_err(|e| path_error(path, e))?;
    serde_json::from_slice(&text).map_err(|e| path_error(path, e))
}

/// `patch_pack pack` (PATCH_FORMAT 10).
pub struct PackRequest {
    /// The pack folder: every file in it is a file of the release, its variants or its options.
    pub input: PathBuf,
    pub game: V2Game,
    pub name: String,
    pub id: String,
    pub data_format: u64,
    /// Exact paths or `dir/**`; only `generals_online` may exclude (3.4).
    pub exclude: Vec<String>,
    pub variants: Vec<SetSpec>,
    pub options: Vec<SetSpec>,
    pub created: Option<DateTime<Utc>>,
}

fn set_json(set: &SetSpec, files: Vec<FileEntry>, variant: bool) -> Value {
    let mut value = Map::new();
    value.insert("id".into(), json!(set.id));
    if let Some(label) = &set.label {
        value.insert("label".into(), json!(label));
    }
    if variant {
        if let Some(fits) = set.fits {
            value.insert(
                "fits".into(),
                json!({ "min_height": fits.min_height, "max_height": fits.max_height }),
            );
        }
    } else {
        value.insert("default".into(), json!(set.default));
    }
    value.insert("files".into(), files_json(&files));
    Value::Object(value)
}

/// Publishes a pack release (PATCH_FORMAT 5.2, 10): `v2/releases/<game>/pack/<name>/<id>.json`,
/// its objects and, with a signer, its `.minisig`. The pack scope is the launcher's
/// ([`packs::check_scope`], [`packs::check_sets`]).
pub fn publish_pack(
    publish: &Path,
    request: &PackRequest,
    compress: Compress,
    signer: Option<&dyn Signer>,
) -> Result<Published, String> {
    let game = request.game;
    safe(&request.name, "--name")?;
    safe(&request.id, "--id")?;
    let files = collect(&request.input)?;
    let index: HashMap<String, usize> = files
        .iter()
        .enumerate()
        .map(|(at, (name, _))| (windows_key(name), at))
        .collect();
    // Which files each variant and option takes; the rest are the release's own files.
    let mut claimed = HashSet::new();
    let mut take = |kind: &str, sets: &[SetSpec]| -> Result<Vec<Vec<usize>>, String> {
        sets.iter()
            .map(|set| {
                let mut taken = Vec::with_capacity(set.files.len());
                for path in &set.files {
                    let at = *index.get(&windows_key(path)).ok_or_else(|| {
                        format!(
                            "{kind} {:?} names {path}, which is not in {}",
                            set.id,
                            request.input.display()
                        )
                    })?;
                    if !claimed.insert(at) {
                        return Err(format!("{path} is in more than one variant or option"));
                    }
                    taken.push(at);
                }
                taken.sort_unstable();
                Ok(taken)
            })
            .collect()
    };
    let variants = take("variant", &request.variants)?;
    let options = take("option", &request.options)?;
    let own: Vec<usize> = (0..files.len())
        .filter(|at| !claimed.contains(at))
        .collect();

    // The launcher's scope and set rules, before anything is written.
    let stubs: Vec<FileEntry> = files
        .iter()
        .map(|(name, _)| FileEntry {
            path: name.clone(),
            size: 0,
            zsize: 0,
            sha256: String::new(),
        })
        .collect();
    packs::check_scope(&request.name, &stubs, &request.exclude)?;
    let as_sets = |sets: &[SetSpec]| -> Vec<FileSet> {
        sets.iter()
            .map(|set| FileSet {
                id: set.id.clone(),
                files: Vec::new(),
                fits: set.fits,
                default: set.default,
            })
            .collect()
    };
    packs::check_sets(&as_sets(&request.variants), &as_sets(&request.options))?;

    let mut objects = Objects::default();
    let entries = store_objects(publish, &files, compress, &mut objects)?;
    let pick = |indexes: &[usize]| -> Vec<FileEntry> {
        indexes.iter().map(|at| entries[*at].clone()).collect()
    };
    let mut manifest = Map::new();
    manifest.insert("format".into(), json!(super::FORMAT));
    manifest.insert("type".into(), json!("release"));
    manifest.insert("component".into(), json!(format!("pack/{}", request.name)));
    manifest.insert("game".into(), json!(game.machine_name()));
    manifest.insert("id".into(), json!(request.id));
    if let Some(created) = request.created {
        manifest.insert("created".into(), json!(rfc3339(created)));
    }
    manifest.insert("data_format".into(), json!(request.data_format));
    if !request.exclude.is_empty() {
        manifest.insert("exclude".into(), json!(request.exclude));
    }
    if !request.variants.is_empty() {
        let sets = (request.variants.iter().zip(&variants))
            .map(|(set, taken)| set_json(set, pick(taken), true))
            .collect();
        manifest.insert("variants".into(), Value::Array(sets));
    }
    if !request.options.is_empty() {
        let sets = (request.options.iter().zip(&options))
            .map(|(set, taken)| set_json(set, pick(taken), false))
            .collect();
        manifest.insert("options".into(), Value::Array(sets));
    }
    manifest.insert("files".into(), files_json(&pick(&own)));
    let body = json_bytes(&Value::Object(manifest));

    let (signature, keys) = match signer {
        Some(signer) => (
            Some(signer.sign(&body, &format!("{}.json", request.id))?),
            TrustedKeys::from_lists(&signer.public_key(), "")?,
        ),
        None => (None, TrustedKeys::default()),
    };
    let pin = PackPin {
        name: request.name.clone(),
        id: request.id.clone(),
        sha256: sha256(&body),
        mandatory: false,
    };
    detail(parse_pack(
        &body,
        signature.as_deref(),
        &pin,
        game,
        &keys,
        ANY_LAUNCHER,
        &[request.data_format],
    ))
    .map_err(|e| format!("self-check: the launcher refuses the manifest: {e}"))?;
    let path = pack_path(publish, game, &request.name, &request.id);
    let unchanged = write_release(&path, &body, signature.as_deref(), &keys)?;
    Ok(Published {
        manifest: path,
        sha256: pin.sha256,
        files: entries.len(),
        objects_written: objects.written,
        objects_reused: objects.reused,
        unchanged,
    })
}

// ---- promote (5.4) --------------------------------------------------------------------------------

/// `patch_pack promote` (PATCH_FORMAT 10).
pub struct PromoteRequest {
    /// `live`, `stage` or `dev`.
    pub channel: String,
    pub game: V2Game,
    pub client: String,
    /// `(name, id)` of each official pack, in pointer order.
    pub packs: Vec<(String, String)>,
    /// Pack names that are not mandatory.
    pub optional: Vec<String>,
    pub legacy_identity: Option<String>,
    pub created: DateTime<Utc>,
    pub expires: DateTime<Utc>,
    /// The current time: a pointer that would already be expired is refused (the command passes
    /// the clock; it never goes into the pointer).
    pub now: DateTime<Utc>,
}

/// What `promote` wrote.
#[derive(Debug)]
pub struct Promoted {
    pub pointer: PathBuf,
    pub sequence: u64,
    /// The difference against the previous pointer, one line per change.
    pub diff: Vec<String>,
}

/// A release manifest's bytes; `None` when it does not exist.
fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(path_error(path, error)),
    }
}

/// The client release `id` of `game`, checked as the launcher checks the one a pointer pins.
fn pinned_client(
    publish: &Path,
    game: V2Game,
    id: &str,
    expected_sha256: Option<&str>,
    keys: &TrustedKeys,
) -> Result<(Pin, super::ClientRelease), String> {
    let path = client_path(publish, game, id);
    let what = format!("client release {}/{id}", game.machine_name());
    let body = read_optional(&path)?.ok_or_else(|| format!("{what} does not exist"))?;
    let signature =
        read_optional(&signature_path(&path))?.ok_or_else(|| format!("{what} has no signature"))?;
    let pin = Pin {
        id: id.to_owned(),
        sha256: expected_sha256.map_or_else(|| sha256(&body), str::to_owned),
    };
    let client = detail(parse_client(
        &body,
        &signature,
        &pin,
        game,
        keys,
        ANY_LAUNCHER,
    ))?;
    Ok((pin, client))
}

/// The pack release a pointer pins (or would pin), checked as the launcher checks it.
fn pinned_pack(
    publish: &Path,
    game: V2Game,
    pin: &PackPin,
    keys: &TrustedKeys,
    client_formats: &[u64],
) -> Result<super::PackRelease, String> {
    let path = pack_path(publish, game, &pin.name, &pin.id);
    let body = read_optional(&path)?.ok_or_else(|| {
        format!(
            "pack release {}/{}/{} does not exist",
            game.machine_name(),
            pin.name,
            pin.id
        )
    })?;
    let signature = read_optional(&signature_path(&path))?;
    detail(parse_pack(
        &body,
        signature.as_deref(),
        pin,
        game,
        keys,
        ANY_LAUNCHER,
        client_formats,
    ))
}

/// Writes and signs `v2/channels/<channel>/<game>.json` (PATCH_FORMAT 5.4, 10): every pinned
/// release must pass the launcher's own checks with `release_keys`, every pack's `data_format`
/// must be one the client loads; the sequence is the previous pointer's plus one (1 without
/// one). No `stack_crc` yet.
pub fn promote(
    publish: &Path,
    request: &PromoteRequest,
    release_keys: &TrustedKeys,
    signer: &dyn Signer,
) -> Result<Promoted, String> {
    let game = request.game;
    if !CHANNELS.contains(&request.channel.as_str()) {
        return Err(format!(
            "--channel {:?} must be one of {}",
            request.channel,
            CHANNELS.join(", ")
        ));
    }
    safe(&request.client, "--client")?;
    let (client_pin, client) = pinned_client(publish, game, &request.client, None, release_keys)?;
    let mut names = HashSet::new();
    let mut pins = Vec::with_capacity(request.packs.len());
    for (name, id) in &request.packs {
        safe(name, "--pack name")?;
        safe(id, "--pack id")?;
        if !names.insert(name.to_ascii_lowercase()) {
            return Err(format!("--pack {name} is given twice"));
        }
        let path = pack_path(publish, game, name, id);
        let body = read_optional(&path)?.ok_or_else(|| {
            format!(
                "pack release {}/{name}/{id} does not exist",
                game.machine_name()
            )
        })?;
        let pin = PackPin {
            name: name.clone(),
            id: id.clone(),
            sha256: sha256(&body),
            mandatory: !request.optional.contains(name),
        };
        pinned_pack(publish, game, &pin, release_keys, &client.data_formats)?;
        pins.push(pin);
    }
    // Exactly as given to --pack: a name that differs only in case would otherwise be accepted
    // here and still pinned as mandatory.
    if let Some(name) =
        (request.optional.iter()).find(|name| !request.packs.iter().any(|(pack, _)| pack == *name))
    {
        return Err(format!(
            "--optional {name} is not one of the --pack names (names are compared exactly)"
        ));
    }
    if let Some(identity) = &request.legacy_identity {
        safe(identity, "--legacy-identity")?;
    }
    if request.expires <= request.created {
        return Err("--expires must be after --created".into());
    }
    if request.expires <= request.now {
        return Err(format!(
            "the pointer would already have expired at {}; give a later --created or --expires",
            rfc3339(request.expires)
        ));
    }

    let path = pointer_path(publish, &request.channel, game);
    let previous = match read_optional(&path)? {
        None => None,
        Some(bytes) => {
            let value: Value = serde_json::from_slice(&bytes).map_err(|e| path_error(&path, e))?;
            value["sequence"].as_u64().ok_or_else(|| {
                format!(
                    "{} has no readable sequence; fix or remove it",
                    path.display()
                )
            })?;
            Some(value)
        }
    };
    let sequence = match &previous {
        None => 1,
        Some(value) => value["sequence"]
            .as_u64()
            .and_then(|sequence| sequence.checked_add(1))
            .ok_or("the previous sequence cannot grow")?,
    };
    let mut pointer = Map::new();
    pointer.insert("format".into(), json!(super::FORMAT));
    pointer.insert("type".into(), json!("channel"));
    pointer.insert("channel".into(), json!(request.channel));
    pointer.insert("game".into(), json!(game.machine_name()));
    pointer.insert("sequence".into(), json!(sequence));
    pointer.insert("created".into(), json!(rfc3339(request.created)));
    pointer.insert("expires".into(), json!(rfc3339(request.expires)));
    pointer.insert(
        "client".into(),
        json!({ "id": client_pin.id, "sha256": client_pin.sha256 }),
    );
    let packs: Vec<Value> = pins
        .iter()
        .map(|pin| {
            json!({ "name": pin.name, "id": pin.id, "sha256": pin.sha256,
                    "mandatory": pin.mandatory })
        })
        .collect();
    pointer.insert("packs".into(), Value::Array(packs));
    if let Some(identity) = &request.legacy_identity {
        pointer.insert("legacy_identity".into(), json!(identity));
    }
    let value = Value::Object(pointer);
    let body = json_bytes(&value);
    let signature = signer.sign(&body, &format!("{}.json", game.machine_name()))?;
    let channel_keys = TrustedKeys::from_lists("", &signer.public_key())?;
    parse_pointer(&body, &signature, &channel_keys, &request.channel, game)
        .map_err(|e| format!("self-check: the launcher refuses the pointer: {e}"))?;
    fsutil::atomic_write(&path, &body).map_err(|e| path_error(&path, e))?;
    let signature_file = signature_path(&path);
    fsutil::atomic_write(&signature_file, &signature)
        .map_err(|e| path_error(&signature_file, e))?;
    Ok(Promoted {
        pointer: path,
        sequence,
        diff: diff(previous.as_ref(), &value),
    })
}

/// The difference between two pointers, for the maintainer to read before uploading.
fn diff(previous: Option<&Value>, next: &Value) -> Vec<String> {
    let packs = |value: &Value| -> BTreeMap<String, (String, bool)> {
        (value["packs"].as_array().into_iter().flatten())
            .map(|pack| {
                (
                    pack["name"].as_str().unwrap_or("?").to_owned(),
                    (
                        pack["id"].as_str().unwrap_or("?").to_owned(),
                        pack["mandatory"].as_bool().unwrap_or(false),
                    ),
                )
            })
            .collect()
    };
    let text = |value: &Value| value.as_str().unwrap_or("(none)").to_owned();
    let kind = |mandatory: bool| if mandatory { "mandatory" } else { "optional" };
    let mut lines = Vec::new();
    let empty = Value::Null;
    let old = previous.unwrap_or(&empty);
    match previous {
        None => lines.push(format!("new pointer, sequence {}", next["sequence"])),
        Some(_) => lines.push(format!(
            "sequence: {} -> {}",
            old["sequence"], next["sequence"]
        )),
    }
    let (old_client, new_client) = (text(&old["client"]["id"]), text(&next["client"]["id"]));
    if previous.is_some() && old["client"] == next["client"] {
        lines.push(format!("client: {new_client} (unchanged)"));
    } else {
        lines.push(format!("client: {old_client} -> {new_client}"));
    }
    let (old_packs, new_packs) = (packs(old), packs(next));
    let names: BTreeSet<&String> = old_packs.keys().chain(new_packs.keys()).collect();
    for name in names {
        lines.push(match (old_packs.get(name), new_packs.get(name)) {
            (None, Some((id, mandatory))) => format!("+ pack {name} {id} ({})", kind(*mandatory)),
            (Some((id, _)), None) => format!("- pack {name} {id}"),
            (Some(before), Some(after)) if before == after => {
                format!("pack {name}: {} (unchanged)", after.0)
            }
            (Some((old_id, old_m)), Some((new_id, new_m))) => format!(
                "pack {name}: {old_id} ({}) -> {new_id} ({})",
                kind(*old_m),
                kind(*new_m)
            ),
            (None, None) => continue,
        });
    }
    for key in ["legacy_identity", "expires"] {
        if old[key] != next[key] {
            lines.push(format!(
                "{key}: {} -> {}",
                text(&old[key]),
                text(&next[key])
            ));
        }
    }
    lines
}

// ---- verify ---------------------------------------------------------------------------------------

/// One checked item of `verify`: a pointer, a release or an object; `problem` is `None` when it
/// passed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub item: String,
    pub problem: Option<String>,
}

/// The entries of a folder, sorted by name: `(name, path, is a folder)`. A missing folder is
/// empty.
fn listing(dir: &Path) -> Result<Vec<(String, PathBuf, bool)>, String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(path_error(dir, error)),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| path_error(dir, e))?;
        let is_dir = entry.file_type().map_err(|e| path_error(dir, e))?.is_dir();
        out.push((
            entry.file_name().to_string_lossy().into_owned(),
            entry.path(),
            is_dir,
        ));
    }
    out.sort();
    Ok(out)
}

/// The `<stem>.json` manifests of a folder (not their `.minisig`, not `index.json`).
fn manifests(dir: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    Ok(listing(dir)?
        .into_iter()
        .filter(|(_, _, is_dir)| !is_dir)
        .filter_map(|(name, path, _)| {
            let stem = name.strip_suffix(".json")?.to_owned();
            (stem != "index").then_some((stem, path))
        })
        .collect())
}

/// A pointer as the launcher checks it: signature, fields, not expired, and the client and pack
/// releases it pins.
fn check_pointer(
    publish: &Path,
    channel: &str,
    stem: &str,
    path: &Path,
    keys: &TrustedKeys,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let game = V2Game::parse(stem).ok_or_else(|| format!("{stem:?} is not a game"))?;
    let body = fs::read(path).map_err(|e| path_error(path, e))?;
    let signature =
        read_optional(&signature_path(path))?.ok_or("the pointer has no signature".to_owned())?;
    let pointer = parse_pointer(&body, &signature, keys, channel, game)?;
    if pointer.expires <= now {
        return Err(format!("it expired at {}", rfc3339(pointer.expires)));
    }
    let (_, client) = pinned_client(
        publish,
        game,
        &pointer.client.id,
        Some(&pointer.client.sha256),
        keys,
    )?;
    for pin in &pointer.packs {
        pinned_pack(publish, game, pin, keys, &client.data_formats)?;
    }
    Ok(())
}

/// Re-runs the launcher's checks on a publish folder (PATCH_FORMAT 10 `verify`): every pointer
/// (`v2/channels/<channel>/<game>.json`: its signature by a channel key, its fields, its expiry
/// against `now`, the releases it pins), every client and pack release manifest (its signature
/// by a release key, its fields, scope and files) and every object they name (decoded with
/// [`decode_object`]). One finding per pointer and release; objects only when one fails.
pub fn verify(publish: &Path, keys: &TrustedKeys, now: DateTime<Utc>) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut found = |item: String, result: Result<(), String>| {
        findings.push(Finding {
            item,
            problem: result.err(),
        })
    };
    let channels = publish.join("v2").join("channels");
    match listing(&channels) {
        Err(error) => found("channels".into(), Err(error)),
        Ok(list) => {
            for (channel, dir, is_dir) in list {
                if !is_dir {
                    continue;
                }
                match manifests(&dir) {
                    Err(error) => found(format!("channel {channel}"), Err(error)),
                    Ok(pointers) => {
                        for (stem, path) in pointers {
                            let result = check_pointer(publish, &channel, &stem, &path, keys, now);
                            found(format!("pointer {channel}/{stem}"), result);
                        }
                    }
                }
            }
        }
    }

    // Every release, pinned or not: (item, its files) once it passed.
    let mut checked: Vec<(String, Vec<FileEntry>)> = Vec::new();
    for game in V2Game::ALL {
        let machine = game.machine_name();
        let root = releases(publish, game);
        match manifests(&root.join("client")) {
            Err(error) => found(format!("clients of {machine}"), Err(error)),
            Ok(list) => {
                for (id, _) in list {
                    let item = format!("client {machine}/{id}");
                    let result = safe(&id, "release id")
                        .and_then(|()| pinned_client(publish, game, &id, None, keys))
                        .map(|(_, client)| client.files);
                    match result {
                        Ok(files) => {
                            found(item.clone(), Ok(()));
                            checked.push((item, files));
                        }
                        Err(error) => found(item, Err(error)),
                    }
                }
            }
        }
        let names = match listing(&root.join("pack")) {
            Ok(names) => names,
            Err(error) => {
                found(format!("packs of {machine}"), Err(error));
                Vec::new()
            }
        };
        for (name, dir, is_dir) in names {
            if !is_dir {
                continue;
            }
            let list = match manifests(&dir) {
                Ok(list) => list,
                Err(error) => {
                    found(format!("pack {machine}/{name}"), Err(error));
                    continue;
                }
            };
            for (id, path) in list {
                let item = format!("pack {machine}/{name}/{id}");
                let result = (|| {
                    safe(&name, "pack name")?;
                    safe(&id, "release id")?;
                    let body = fs::read(&path).map_err(|e| path_error(&path, e))?;
                    let format: Vec<u64> = serde_json::from_slice::<Value>(&body)
                        .ok()
                        .and_then(|value| value["data_format"].as_u64())
                        .into_iter()
                        .collect();
                    let pin = PackPin {
                        name: name.clone(),
                        id: id.clone(),
                        sha256: sha256(&body),
                        mandatory: false,
                    };
                    let release = pinned_pack(publish, game, &pin, keys, &format)?;
                    let sets = release.variants.iter().chain(&release.options);
                    let mut files = release.files.clone();
                    files.extend(sets.flat_map(|set| set.files.iter().cloned()));
                    Ok::<_, String>(files)
                })();
                match result {
                    Ok(files) => {
                        found(item.clone(), Ok(()));
                        checked.push((item, files));
                    }
                    Err(error) => found(item, Err(error)),
                }
            }
        }
    }

    // Every object those releases name, each body once.
    let mut decoded = HashSet::new();
    for (release, files) in &checked {
        for file in files {
            if file.size == 0 || !decoded.insert(file.sha256.clone()) {
                continue;
            }
            let path = object_path(publish, &file.sha256);
            let result = fs::read(&path)
                .map_err(|e| path_error(&path, e))
                .and_then(|bytes| decode_object(&bytes, file.size, file.zsize, &file.sha256))
                .map(drop);
            if result.is_err() {
                found(
                    format!("object {} ({release}: {})", file.sha256, file.path),
                    result,
                );
            }
        }
    }
    if findings.is_empty() {
        findings.push(Finding {
            item: publish.display().to_string(),
            problem: Some("no channel pointer and no release found".into()),
        });
    }
    findings
}
