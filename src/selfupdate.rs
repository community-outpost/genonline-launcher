//! Launcher self-update (porting spec section 5, redesigned for the Inno Setup installer in
//! `installer/`).
//!
//! The C# launcher handed self-updates to the cached Burn bundle. The Rust launcher is installed
//! per user by an Inno Setup `Setup.exe` and updates itself with that same Setup:
//!
//! 1. `SelfUpdateClient::fetch` reads the release manifest at `launcher_updates.source_url`
//!    (https, no redirects, at most 64 KiB, the C# `BundleUpdateManifest` rules).
//! 2. `decide` offers the release only when updates are enabled and its version is strictly
//!    greater than the running executable's PE FileVersion (`running_version`).
//! 3. On the user's click `SelfUpdateClient::download` saves Setup into a fresh private folder
//!    below `%LOCALAPPDATA%\GeneralsOnline\LauncherUpdate\`, checks size, SHA-256 (and SHA-512
//!    when given), then `verify_publisher` checks the Authenticode signature and the pinned
//!    signer certificate (hash-only with a logged warning only for the `--data-dir` sandbox override; `launcher.json` rejects enabled updates without pins).
//! 4. `start_setup` runs Setup silently over the current install folder with `/RELAUNCH=1`
//!    (and `/DATADIR=` for a `--data-dir` sandbox); Setup restarts the launcher when it is done
//!    and the launcher exits. Setup is never started while the game runs.
//!
//! Manifest (`schemaVersion` 1; unknown members are rejected, member names are case-sensitive):
//!
//! ```json
//! {
//!   "schemaVersion": 1,
//!   "version": "1.0.14.0",
//!   "fileName": "GeneralsOnlineSetup-1.0.14.0.exe",
//!   "url": "https://cdn.example/launcher/GeneralsOnlineSetup-1.0.14.0.exe",
//!   "size": 9876543,
//!   "sha256": "<64 hex>",
//!   "sha512": "<128 hex, optional>",
//!   "releaseNotesUrl": "https://www.playgenerals.online/... (optional)"
//! }
//! ```
//!
//! `bundleVersion` is accepted as an alias of `version`, so the C# bundle manifest shape (which
//! has `sha512` and an optional `sha256`) maps onto this one once it carries a `sha256`.

use crate::{config::LauncherUpdates, fsutil, log, updater::Cancel};
use reqwest::{Client, header, redirect};
use serde::Deserialize;
use sha2::{Digest, Sha256, Sha512};
use std::{
    fmt, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;

/// Log area of every self-update message.
pub const AREA: &str = "Launcher update";
/// `BundleUpdateManifest.ReadAsync`: the manifest body is capped at 64 KiB.
pub const MAX_MANIFEST_BYTES: usize = 65_536;
/// `BundleUpdateManifest.MaximumBundleBytes`.
pub const MAX_SETUP_BYTES: u64 = 512 * 1024 * 1024;
const MANIFEST_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const USER_AGENT: &str = crate::updater::client::USER_AGENT;

/// A four-part `major.minor.build.revision` version (each part 0..=65535, as a Windows PE
/// FileVersion and `System.Version` in the C# manifest).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version(pub [u16; 4]);

impl Version {
    /// Three or four dot-separated decimal parts (a missing revision is 0). Signs, blanks,
    /// empty parts and values above 65535 are rejected.
    pub fn parse(value: &str) -> Option<Self> {
        let parts: Vec<&str> = value.split('.').collect();
        if !(3..=4).contains(&parts.len()) {
            return None;
        }
        let mut out = [0u16; 4];
        for (slot, part) in out.iter_mut().zip(&parts) {
            if part.is_empty() || part.len() > 5 || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            *slot = part.parse().ok()?;
        }
        Some(Self(out))
    }

    /// `1.0.14` for `1.0.14.0`; the revision is shown only when it is not zero.
    pub fn short(&self) -> String {
        let [a, b, c, d] = self.0;
        if d == 0 {
            format!("{a}.{b}.{c}")
        } else {
            format!("{a}.{b}.{c}.{d}")
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d] = self.0;
        write!(f, "{a}.{b}.{c}.{d}")
    }
}

/// The running launcher's version: the PE FileVersion of `resources/app.rc`, exported by
/// `build.rs` (the installer build reads the same value from the built executable).
pub fn running_version() -> Version {
    Version::parse(env!("GO_LAUNCHER_VERSION")).expect("build.rs exports a valid version")
}

/// Everything that can stop a self-update.
#[derive(Debug)]
pub enum SelfUpdateError {
    /// The manifest could not be loaded (network, HTTP status, redirect, size).
    Manifest(String),
    InvalidManifest(String),
    Download(String),
    /// Size, SHA-256 or SHA-512 of the downloaded Setup does not match the manifest.
    Verification(String),
    /// The Authenticode signature is invalid or the signer is not pinned.
    Signature(String),
    /// "Close Zero Hour before updating the launcher."
    GameRunning,
    Cancelled,
    /// Setup could not be started.
    Start(io::Error),
    Io(io::Error),
}

impl fmt::Display for SelfUpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Manifest(detail) => {
                write!(
                    f,
                    "The launcher release manifest could not be loaded ({detail})"
                )
            }
            Self::InvalidManifest(detail) => {
                write!(f, "The launcher release manifest is invalid ({detail})")
            }
            Self::Download(detail) => write!(f, "The launcher setup download failed ({detail})"),
            Self::Verification(detail) | Self::Signature(detail) => write!(f, "{detail}"),
            Self::GameRunning => write!(f, "Close Zero Hour before updating the launcher."),
            Self::Cancelled => write!(f, "The launcher update was cancelled"),
            Self::Start(error) => write!(f, "The launcher setup could not be started: {error}"),
            Self::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for SelfUpdateError {}

impl From<io::Error> for SelfUpdateError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Where releases come from and how they are trusted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelfUpdateConfig {
    pub enabled: bool,
    /// The manifest URL; the Setup URL must share its origin.
    pub source: Url,
    /// SHA-256 of the signer (leaf) certificate, 64 hex digits each; empty = hash-only (sandbox override only).
    pub pins: Vec<String>,
    /// Sandbox override only: plain http is accepted.
    pub allow_http: bool,
}

impl SelfUpdateConfig {
    /// From `launcher_updates`, or from the sandbox override (`sandbox_source`, honoured by the
    /// caller only together with `--data-dir`), which enables updates and allows plain http.
    /// `None` when the configured source URL does not parse.
    pub fn new(settings: &LauncherUpdates, sandbox_source: Option<&str>) -> Option<Self> {
        let pins = settings.publisher_certificate_thumbprints.clone();
        if let Some(source) = sandbox_source {
            return Url::parse(source).ok().map(|source| Self {
                enabled: true,
                source,
                pins,
                allow_http: true,
            });
        }
        Url::parse(&settings.source_url).ok().map(|source| Self {
            enabled: settings.enabled,
            source,
            pins,
            allow_http: false,
        })
    }
}

/// The release manifest as published next to Setup.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LauncherManifest {
    pub schema_version: u32,
    #[serde(alias = "bundleVersion")]
    pub version: String,
    pub file_name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
    #[serde(default)]
    pub sha512: Option<String>,
    #[serde(default)]
    pub release_notes_url: Option<String>,
}

/// A validated manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub manifest: LauncherManifest,
    pub setup_url: Url,
    pub release_notes: Option<Url>,
}

fn is_hex(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `BundleUpdateManifest.ValidateUri`: https (http only for the sandbox), no user info, query
/// or fragment, and the origin of `origin`.
fn url_allowed(value: &Url, origin: &Url, allow_http: bool) -> bool {
    let scheme_ok = value.scheme() == "https" || (allow_http && value.scheme() == "http");
    scheme_ok
        && value.username().is_empty()
        && value.password().is_none()
        && value.query().is_none()
        && value.fragment().is_none()
        && value.origin() == origin.origin()
}

/// Parses and validates a manifest body (size cap, schema, version, Setup URL on the source's
/// origin whose last segment is `fileName`, `0 < size <= 512 MiB`, hashes).
pub fn parse_manifest(
    body: &[u8],
    source: &Url,
    allow_http: bool,
) -> Result<Release, SelfUpdateError> {
    let invalid = |detail: &str| SelfUpdateError::InvalidManifest(detail.to_owned());
    if body.len() > MAX_MANIFEST_BYTES {
        return Err(invalid("larger than 64 KiB"));
    }
    let manifest: LauncherManifest = serde_json::from_slice(body)
        .map_err(|e| SelfUpdateError::InvalidManifest(e.to_string()))?;
    if manifest.schema_version != 1 {
        return Err(invalid("unsupported schemaVersion"));
    }
    let version = Version::parse(manifest.version.trim()).ok_or_else(|| invalid("version"))?;
    if !url_allowed(source, source, allow_http) {
        return Err(invalid(
            "the source must be an https URL without credentials",
        ));
    }
    let setup_url = Url::parse(&manifest.url).map_err(|_| invalid("url"))?;
    if !url_allowed(&setup_url, source, allow_http) {
        return Err(invalid(
            "the setup URL must use the source's https origin without credentials, query or fragment",
        ));
    }
    let name = &manifest.file_name;
    let last_segment = setup_url
        .path_segments()
        .and_then(|mut s| s.next_back())
        .map(|s| {
            percent_encoding::percent_decode_str(s)
                .decode_utf8_lossy()
                .into_owned()
        })
        .unwrap_or_default();
    if name.trim().is_empty()
        || name.contains(['/', '\\', ':'])
        || name.chars().any(char::is_control)
        || !name.to_ascii_lowercase().ends_with(".exe")
        || last_segment != *name
    {
        return Err(invalid(
            "fileName must be an .exe name equal to the last URL segment",
        ));
    }
    if manifest.size == 0 || manifest.size > MAX_SETUP_BYTES {
        return Err(invalid("size"));
    }
    if !is_hex(&manifest.sha256, 64) {
        return Err(invalid("sha256"));
    }
    if manifest.sha512.as_deref().is_some_and(|h| !is_hex(h, 128)) {
        return Err(invalid("sha512"));
    }
    let release_notes = match manifest.release_notes_url.as_deref() {
        None | Some("") => None,
        Some(value) => {
            let url = Url::parse(value).map_err(|_| invalid("releaseNotesUrl"))?;
            let scheme_ok = url.scheme() == "https" || (allow_http && url.scheme() == "http");
            if !scheme_ok || !url.username().is_empty() || url.password().is_some() {
                return Err(invalid("releaseNotesUrl"));
            }
            Some(url)
        }
    };
    Ok(Release {
        version,
        manifest,
        setup_url,
        release_notes,
    })
}

/// What the launcher does with a fetched release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// `launcher_updates.enabled` is off.
    Disabled,
    /// The release is not newer than the running launcher (never downgrade).
    UpToDate,
    /// Offer this version.
    Offer(Version),
}

pub fn decide(enabled: bool, running: Version, available: Version) -> Decision {
    if !enabled {
        Decision::Disabled
    } else if available > running {
        Decision::Offer(available)
    } else {
        Decision::UpToDate
    }
}

/// Setup closes and replaces the launcher: never while the game runs.
pub fn install_gate(game_running: bool) -> Result<(), SelfUpdateError> {
    if game_running {
        Err(SelfUpdateError::GameRunning)
    } else {
        Ok(())
    }
}

/// `%LOCALAPPDATA%\GeneralsOnline\LauncherUpdate`: one private folder per download.
pub fn downloads_root(local_root: &Path) -> PathBuf {
    local_root.join("LauncherUpdate")
}

/// Deletes the download folders of earlier updates (Setup has finished by the next start; a
/// folder still in use is skipped). Links are never followed.
pub fn cleanup_stale(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let plain_dir = fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir())
            && !fsutil::is_reparse_point(&path).unwrap_or(true);
        if plain_dir && fsutil::is_strictly_within(root, &path) {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// Length, SHA-256 and (when the manifest has one) SHA-512 of the downloaded Setup.
pub fn verify_file(manifest: &LauncherManifest, path: &Path) -> Result<(), SelfUpdateError> {
    if fs::metadata(path)?.len() != manifest.size {
        return Err(SelfUpdateError::Verification(
            "The launcher setup size does not match its release manifest".into(),
        ));
    }
    let mut file = fs::File::open(path)?;
    let (mut sha256, mut sha512) = (Sha256::new(), Sha512::new());
    let mut buffer = vec![0u8; 128 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        sha256.update(&buffer[..read]);
        sha512.update(&buffer[..read]);
    }
    if !fsutil::hex_upper(&sha256.finalize()).eq_ignore_ascii_case(&manifest.sha256) {
        return Err(SelfUpdateError::Verification(
            "The launcher setup failed SHA-256 verification".into(),
        ));
    }
    if let Some(expected) = &manifest.sha512
        && !fsutil::hex_upper(&sha512.finalize()).eq_ignore_ascii_case(expected)
    {
        return Err(SelfUpdateError::Verification(
            "The launcher setup failed SHA-512 verification".into(),
        ));
    }
    Ok(())
}

/// `true` when `thumbprint` (SHA-256 of the signer certificate) equals one of the pins, ignoring
/// case. Malformed pins never match.
pub fn pin_matches(thumbprint: &str, pins: &[String]) -> bool {
    is_hex(thumbprint, 64)
        && pins
            .iter()
            .any(|pin| is_hex(pin, 64) && pin.eq_ignore_ascii_case(thumbprint))
}

/// How the downloaded Setup was trusted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trust {
    /// No pins configured: size and hashes only.
    HashOnly,
    /// Authenticode valid and the signer certificate (this SHA-256) is pinned.
    Pinned(String),
}

/// With pins: Windows trust policy (`WinVerifyTrust`, whole-chain revocation) and the leaf
/// signer certificate's SHA-256 must be pinned (`BundlePublisherTrust.Verify`). Without pins the
/// update is hash-only and a warning is logged.
pub fn verify_publisher(path: &Path, pins: &[String]) -> Result<Trust, SelfUpdateError> {
    if pins.is_empty() {
        log::warning(
            AREA,
            "No publisher certificate pins are configured: the launcher update is verified by size and hash only. Release builds should pin the signing certificate.",
        );
        return Ok(Trust::HashOnly);
    }
    if fsutil::is_reparse_point(path).unwrap_or(true) {
        return Err(SelfUpdateError::Signature(
            "The launcher setup is missing or is a file-system link".into(),
        ));
    }
    let thumbprint = authenticode::signer_thumbprint(path)?;
    if pin_matches(&thumbprint, pins) {
        Ok(Trust::Pinned(thumbprint))
    } else {
        Err(SelfUpdateError::Signature(
            "The launcher setup is not signed by a pinned publisher certificate".into(),
        ))
    }
}

#[cfg(windows)]
mod authenticode {
    use super::SelfUpdateError;
    use crate::fsutil;
    use std::{os::windows::ffi::OsStrExt, path::Path};
    use windows_sys::Win32::Security::WinTrust::{
        WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_FILE_INFO, WTD_CHOICE_FILE,
        WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT, WTD_REVOKE_WHOLECHAIN, WTD_STATEACTION_CLOSE,
        WTD_STATEACTION_VERIFY, WTD_UI_NONE, WTHelperGetProvSignerFromChain,
        WTHelperProvDataFromStateData, WinVerifyTrust,
    };

    /// Verifies the signature with the Windows trust policy and returns the upper-case hex
    /// SHA-256 of the leaf signer certificate (`X509Certificate2.GetCertHashString(SHA256)`).
    pub fn signer_thumbprint(path: &Path) -> Result<String, SelfUpdateError> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut file = WINTRUST_FILE_INFO {
            cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
            pcwszFilePath: wide.as_ptr(),
            ..Default::default()
        };
        let mut data = WINTRUST_DATA {
            cbStruct: size_of::<WINTRUST_DATA>() as u32,
            dwUIChoice: WTD_UI_NONE,
            fdwRevocationChecks: WTD_REVOKE_WHOLECHAIN,
            dwUnionChoice: WTD_CHOICE_FILE,
            dwStateAction: WTD_STATEACTION_VERIFY,
            dwProvFlags: WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT,
            ..Default::default()
        };
        data.Anonymous.pFile = &mut file;
        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        // SAFETY: `data` and `file` outlive both calls; the state is closed below.
        let status = unsafe {
            WinVerifyTrust(
                -1isize as _,
                &mut action,
                (&raw mut data).cast::<core::ffi::c_void>(),
            )
        };
        let thumbprint = if status == 0 {
            // SAFETY: after a successful verify the state data holds the provider data; the
            // signer and certificate pointers stay valid until the state is closed.
            unsafe {
                let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
                let signer = if provider.is_null() {
                    std::ptr::null_mut()
                } else {
                    WTHelperGetProvSignerFromChain(provider, 0, 0, 0)
                };
                if signer.is_null() || (*signer).csCertChain == 0 {
                    None
                } else {
                    let cert = (*(*signer).pasCertChain).pCert;
                    if cert.is_null() {
                        None
                    } else {
                        let bytes = std::slice::from_raw_parts(
                            (*cert).pbCertEncoded,
                            (*cert).cbCertEncoded as usize,
                        );
                        Some(fsutil::sha256_hex_upper(bytes))
                    }
                }
            }
        } else {
            None
        };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        // SAFETY: closes the state opened above.
        unsafe {
            WinVerifyTrust(
                -1isize as _,
                &mut action,
                (&raw mut data).cast::<core::ffi::c_void>(),
            );
        }
        if status != 0 {
            return Err(SelfUpdateError::Signature(format!(
                "The launcher setup failed Authenticode verification (0x{:08X})",
                status as u32
            )));
        }
        thumbprint.ok_or_else(|| {
            SelfUpdateError::Signature("The launcher setup signer could not be read".into())
        })
    }
}

#[cfg(not(windows))]
mod authenticode {
    use super::SelfUpdateError;
    use std::path::Path;

    pub fn signer_thumbprint(_path: &Path) -> Result<String, SelfUpdateError> {
        Err(SelfUpdateError::Signature(
            "Authenticode verification is only available on Windows".into(),
        ))
    }
}

/// Quotes a value for Inno Setup's command-line parser (`/NAME="value"`): quotes only toggle,
/// there are no escapes, so a value containing `"` (impossible in Windows paths) is refused.
fn inno_value(value: &Path) -> Result<String, SelfUpdateError> {
    let text = value
        .to_str()
        .ok_or_else(|| SelfUpdateError::Start(io::Error::other("the path is not valid Unicode")))?;
    if text.is_empty() || text.contains('"') || text.chars().any(char::is_control) {
        return Err(SelfUpdateError::Start(io::Error::other(format!(
            "the path cannot be passed to setup: {text}"
        ))));
    }
    Ok(format!("\"{text}\""))
}

/// The raw Setup command line: silent upgrade into `install_dir`, relaunch afterwards (with the
/// same `--data-dir` when one is active), Setup log in the download folder.
pub fn setup_arguments(
    install_dir: &Path,
    data_dir: Option<&Path>,
    log_file: Option<&Path>,
) -> Result<String, SelfUpdateError> {
    let mut args = format!(
        "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /RELAUNCH=1 /DIR={}",
        inno_value(install_dir)?
    );
    if let Some(dir) = data_dir {
        args.push_str(&format!(" /DATADIR={}", inno_value(dir)?));
    }
    if let Some(file) = log_file {
        args.push_str(&format!(" /LOG={}", inno_value(file)?));
    }
    Ok(args)
}

/// Starts Setup (not elevated; it is a per-user installer) and returns at once.
pub fn start_setup(setup: &Path, arguments: &str) -> Result<(), SelfUpdateError> {
    let mut command = std::process::Command::new(setup);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.raw_arg(arguments);
    }
    #[cfg(not(windows))]
    command.args(arguments.split(' '));
    if let Some(dir) = setup.parent() {
        command.current_dir(dir);
    }
    command.spawn().map(drop).map_err(SelfUpdateError::Start)
}

/// HTTP side: manifest and Setup download. Redirects are refused (`AllowAutoRedirect = false`).
pub struct SelfUpdateClient {
    http: Client,
    config: SelfUpdateConfig,
}

impl SelfUpdateClient {
    pub fn new(config: SelfUpdateConfig) -> Result<Self, reqwest::Error> {
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::ACCEPT,
            header::HeaderValue::from_static("application/json, application/octet-stream;q=0.9"),
        );
        let http = Client::builder()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .tcp_nodelay(true)
            .user_agent(USER_AGENT)
            .default_headers(headers)
            .build()?;
        Ok(Self { http, config })
    }

    pub fn config(&self) -> &SelfUpdateConfig {
        &self.config
    }

    /// Reads and validates the manifest (30 s overall, body capped at 64 KiB).
    pub async fn fetch(&self) -> Result<Release, SelfUpdateError> {
        let source = self.config.source.clone();
        let body = tokio::time::timeout(MANIFEST_TIMEOUT, async {
            let mut response = self
                .http
                .get(source.clone())
                .send()
                .await
                .map_err(|e| SelfUpdateError::Manifest(e.to_string()))?;
            if !response.status().is_success() {
                return Err(SelfUpdateError::Manifest(format!(
                    "HTTP {}",
                    response.status()
                )));
            }
            if response
                .content_length()
                .is_some_and(|n| n > MAX_MANIFEST_BYTES as u64)
            {
                return Err(SelfUpdateError::Manifest("larger than 64 KiB".into()));
            }
            let mut body = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|e| SelfUpdateError::Manifest(e.to_string()))?
            {
                if body.len() + chunk.len() > MAX_MANIFEST_BYTES {
                    return Err(SelfUpdateError::Manifest("larger than 64 KiB".into()));
                }
                body.extend_from_slice(&chunk);
            }
            Ok(body)
        })
        .await
        .map_err(|_| SelfUpdateError::Manifest("timed out".into()))??;
        parse_manifest(&body, &source, self.config.allow_http)
    }

    /// Downloads Setup into a new private folder `<root>\<token>\` (never an existing file),
    /// verifies size and hashes and returns its path. The folder is deleted on any failure.
    pub async fn download(
        &self,
        release: &Release,
        root: &Path,
        progress: &(dyn Fn(u64, u64) + Send + Sync),
        cancel: &Cancel,
    ) -> Result<PathBuf, SelfUpdateError> {
        fs::create_dir_all(root)?;
        let folder = root.join(fsutil::unique_token());
        fs::create_dir(&folder)?;
        let target = folder.join(&release.manifest.file_name);
        let outcome = tokio::time::timeout(
            DOWNLOAD_TIMEOUT,
            self.download_into(release, &target, progress, cancel),
        )
        .await
        .unwrap_or_else(|_| Err(SelfUpdateError::Download("timed out".into())));
        let outcome = match outcome {
            Ok(()) => {
                let (manifest, file) = (release.manifest.clone(), target.clone());
                tokio::task::spawn_blocking(move || verify_file(&manifest, &file))
                    .await
                    .map_err(|e| SelfUpdateError::Io(io::Error::other(e)))
                    .and_then(|verified| verified)
            }
            Err(error) => Err(error),
        };
        match outcome {
            Ok(()) => Ok(target),
            Err(error) => {
                let _ = fs::remove_dir_all(&folder);
                Err(error)
            }
        }
    }

    async fn download_into(
        &self,
        release: &Release,
        target: &Path,
        progress: &(dyn Fn(u64, u64) + Send + Sync),
        cancel: &Cancel,
    ) -> Result<(), SelfUpdateError> {
        if cancel.is_cancelled() {
            return Err(SelfUpdateError::Cancelled);
        }
        let size = release.manifest.size;
        progress(0, size);
        let request = self.http.get(release.setup_url.clone()).send();
        let mut response = tokio::select! {
            () = cancel.cancelled() => return Err(SelfUpdateError::Cancelled),
            response = request => response.map_err(|e| SelfUpdateError::Download(e.to_string()))?,
        };
        if !response.status().is_success() {
            return Err(SelfUpdateError::Download(format!(
                "HTTP {}",
                response.status()
            )));
        }
        if response.content_length().is_some_and(|n| n != size) {
            return Err(SelfUpdateError::Verification(
                "The launcher setup size reported by the server does not match its release manifest"
                    .into(),
            ));
        }
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(target)?;
        let mut received = 0u64;
        loop {
            let chunk = tokio::select! {
                () = cancel.cancelled() => return Err(SelfUpdateError::Cancelled),
                chunk = response.chunk() => chunk.map_err(|e| SelfUpdateError::Download(e.to_string()))?,
            };
            let Some(chunk) = chunk else { break };
            received += chunk.len() as u64;
            if received > size {
                return Err(SelfUpdateError::Verification(
                    "The launcher setup download exceeded its expected size".into(),
                ));
            }
            file.write_all(&chunk)?;
            progress(received, size);
        }
        file.sync_all()?;
        Ok(())
    }
}

/// What the home shows about a launcher update (rendered by `text::launcher_update_notice`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    None,
    Available(Version),
    Downloading {
        version: Version,
        percent: u32,
    },
    Verifying(Version),
    /// Setup was started; the launcher is closing.
    Starting(Version),
    /// The last attempt failed; a click retries.
    Failed(Version),
}

impl Notice {
    /// Only an offer or a failed attempt can be clicked (and never while the game runs or a
    /// game update is installed).
    pub fn clickable(&self) -> bool {
        matches!(self, Self::Available(_) | Self::Failed(_))
    }

    pub fn version(&self) -> Option<Version> {
        match self {
            Self::None => None,
            Self::Available(v)
            | Self::Verifying(v)
            | Self::Starting(v)
            | Self::Failed(v)
            | Self::Downloading { version: v, .. } => Some(*v),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Reply, Server};

    const SHA: &str = "0000000000000000000000000000000000000000000000000000000000000000";

    fn source() -> Url {
        Url::parse("https://cdn.example.com/launcher/installer-release.json").unwrap()
    }

    fn manifest_json(version: &str, url: &str, size: u64, sha256: &str) -> String {
        format!(
            r#"{{"schemaVersion":1,"version":"{version}","fileName":"GeneralsOnlineSetup-{version}.exe","url":"{url}","size":{size},"sha256":"{sha256}"}}"#
        )
    }

    fn good(version: &str) -> String {
        manifest_json(
            version,
            &format!("https://cdn.example.com/launcher/GeneralsOnlineSetup-{version}.exe"),
            10,
            SHA,
        )
    }

    #[test]
    fn versions_parse_compare_and_print() {
        let v = Version::parse("1.0.14.0").unwrap();
        assert_eq!(v, Version([1, 0, 14, 0]));
        assert_eq!(Version::parse("1.0.14"), Some(v));
        assert_eq!(v.short(), "1.0.14");
        assert_eq!(v.to_string(), "1.0.14.0");
        assert_eq!(Version::parse("1.2.3.4").unwrap().short(), "1.2.3.4");
        assert!(Version::parse("1.0.10").unwrap() > Version::parse("1.0.9").unwrap());
        assert!(Version::parse("2.0.0").unwrap() > Version::parse("1.65535.0").unwrap());
        for bad in [
            "",
            "1",
            "1.0",
            "1.0.0.0.0",
            "1..0",
            "1.0.x",
            "+1.0.0",
            "1.0.65536",
            " 1.0.0",
            "1.0.-1",
            "1.0.000001",
        ] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn running_version_matches_the_resource_script() {
        let rc = include_str!("../resources/app.rc");
        let v = running_version();
        let [a, b, c, d] = v.0;
        assert!(rc.contains(&format!("FILEVERSION {a},{b},{c},{d}")));
        assert!(rc.contains(&format!("\"FileVersion\", \"{v}\"")));
        assert!(rc.contains(&format!("\"ProductVersion\", \"{v}\"")));
        assert!(
            v >= Version([1, 0, 13, 0]),
            "the Burn worker contract needs >= 1.0.13"
        );
    }

    #[test]
    fn a_valid_manifest_parses() {
        let release = parse_manifest(good("1.0.14.0").as_bytes(), &source(), false).unwrap();
        assert_eq!(release.version, Version([1, 0, 14, 0]));
        assert_eq!(release.manifest.size, 10);
        assert_eq!(
            release.setup_url.as_str(),
            "https://cdn.example.com/launcher/GeneralsOnlineSetup-1.0.14.0.exe"
        );
        assert_eq!(release.release_notes, None);
        // The C# key and the optional fields.
        let json = format!(
            r#"{{"schemaVersion":1,"bundleVersion":"1.0.14.0","fileName":"A.exe","url":"https://cdn.example.com/x/A.exe","size":5,"sha256":"{SHA}","sha512":"{}","releaseNotesUrl":"https://www.playgenerals.online/notes"}}"#,
            "a".repeat(128)
        );
        let release = parse_manifest(json.as_bytes(), &source(), false).unwrap();
        assert!(release.release_notes.is_some());
    }

    #[test]
    fn invalid_manifests_are_refused() {
        let other_origin = manifest_json(
            "1.0.14.0",
            "https://evil.example.com/launcher/GeneralsOnlineSetup-1.0.14.0.exe",
            10,
            SHA,
        );
        let http = manifest_json(
            "1.0.14.0",
            "http://cdn.example.com/launcher/GeneralsOnlineSetup-1.0.14.0.exe",
            10,
            SHA,
        );
        let query = manifest_json(
            "1.0.14.0",
            "https://cdn.example.com/launcher/GeneralsOnlineSetup-1.0.14.0.exe?x=1",
            10,
            SHA,
        );
        let wrong_name = manifest_json(
            "1.0.14.0",
            "https://cdn.example.com/launcher/Other.exe",
            10,
            SHA,
        );
        let zero = manifest_json(
            "1.0.14.0",
            "https://cdn.example.com/launcher/GeneralsOnlineSetup-1.0.14.0.exe",
            0,
            SHA,
        );
        let huge = manifest_json(
            "1.0.14.0",
            "https://cdn.example.com/launcher/GeneralsOnlineSetup-1.0.14.0.exe",
            MAX_SETUP_BYTES + 1,
            SHA,
        );
        let short_hash = manifest_json(
            "1.0.14.0",
            "https://cdn.example.com/launcher/GeneralsOnlineSetup-1.0.14.0.exe",
            10,
            "abc",
        );
        let bad_version = good("1.0.x");
        let schema = good("1.0.14.0").replace("\"schemaVersion\":1", "\"schemaVersion\":2");
        let unknown = good("1.0.14.0").replace('}', ",\"extra\":true}");
        let not_exe = good("1.0.14.0").replace(".exe", ".msi");
        let too_large = format!("{}{}", good("1.0.14.0"), " ".repeat(MAX_MANIFEST_BYTES));
        for (name, body) in [
            ("other origin", other_origin),
            ("http", http.clone()),
            ("query", query),
            ("wrong name", wrong_name),
            ("zero size", zero),
            ("huge", huge),
            ("short hash", short_hash),
            ("version", bad_version),
            ("schema", schema),
            ("unknown member", unknown),
            ("not exe", not_exe),
            ("too large", too_large),
            ("not json", "nope".to_owned()),
        ] {
            assert!(
                matches!(
                    parse_manifest(body.as_bytes(), &source(), false),
                    Err(SelfUpdateError::InvalidManifest(_))
                ),
                "{name}"
            );
        }
        // An http source is refused unless the sandbox allows it.
        let http_source = Url::parse("http://cdn.example.com/launcher/r.json").unwrap();
        assert!(parse_manifest(http.as_bytes(), &http_source, false).is_err());
        assert!(parse_manifest(http.as_bytes(), &http_source, true).is_ok());
    }

    #[test]
    fn decisions() {
        let running = Version([1, 0, 13, 0]);
        let newer = Version([1, 0, 14, 0]);
        let older = Version([1, 0, 12, 9]);
        assert_eq!(decide(false, running, newer), Decision::Disabled);
        assert_eq!(decide(true, running, newer), Decision::Offer(newer));
        assert_eq!(decide(true, running, running), Decision::UpToDate);
        assert_eq!(decide(true, running, older), Decision::UpToDate);
        assert!(matches!(
            install_gate(true),
            Err(SelfUpdateError::GameRunning)
        ));
        assert!(install_gate(false).is_ok());
    }

    #[test]
    fn config_follows_settings_or_the_sandbox_override() {
        let settings = LauncherUpdates {
            enabled: false,
            source_url: "https://cdn.example.com/launcher/r.json".into(),
            publisher_certificate_thumbprints: vec![SHA.into()],
        };
        let config = SelfUpdateConfig::new(&settings, None).unwrap();
        assert!(!config.enabled && !config.allow_http);
        assert_eq!(config.pins, vec![SHA.to_owned()]);
        let sandbox = SelfUpdateConfig::new(&settings, Some("http://127.0.0.1:1/r.json")).unwrap();
        assert!(sandbox.enabled && sandbox.allow_http);
        assert_eq!(sandbox.source.as_str(), "http://127.0.0.1:1/r.json");
        assert!(SelfUpdateConfig::new(&settings, Some("not a url")).is_none());
    }

    #[test]
    fn pins_match_case_insensitively_and_only_when_well_formed() {
        let pin = "AB".repeat(32);
        assert!(pin_matches(&pin, &[pin.to_lowercase()]));
        assert!(pin_matches(&pin.to_lowercase(), std::slice::from_ref(&pin)));
        assert!(!pin_matches(&pin, &["CD".repeat(32)]));
        assert!(!pin_matches(&pin, &[]));
        assert!(!pin_matches("AB", &["AB".into()]));
        assert!(!pin_matches(&pin, &[format!("{pin} ")]));
    }

    #[test]
    fn no_pins_is_hash_only_and_unsigned_files_fail_with_pins() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Setup.exe");
        fs::write(&file, b"not signed").unwrap();
        assert_eq!(verify_publisher(&file, &[]).unwrap(), Trust::HashOnly);
        assert!(matches!(
            verify_publisher(&file, &[SHA.into()]),
            Err(SelfUpdateError::Signature(_))
        ));
    }

    /// Read-only check of the Windows trust path on a real signed executable, for example the
    /// pinned VC++ runtime the installer build downloads:
    /// `GO_SIGNED_FILE=<path> cargo test -- --ignored live_authenticode --nocapture`.
    #[test]
    #[ignore]
    fn live_authenticode() {
        let path = std::env::var("GO_SIGNED_FILE").expect("GO_SIGNED_FILE");
        let thumbprint = authenticode::signer_thumbprint(Path::new(&path)).unwrap();
        println!("signer SHA-256 {thumbprint}");
        assert!(is_hex(&thumbprint, 64));
        assert_eq!(
            verify_publisher(Path::new(&path), &[thumbprint.to_lowercase()]).unwrap(),
            Trust::Pinned(thumbprint)
        );
        assert!(verify_publisher(Path::new(&path), &["0".repeat(64)]).is_err());
    }

    #[test]
    fn setup_arguments_are_quoted_for_inno_setup() {
        let args = setup_arguments(
            Path::new(r"C:\Users\A B\AppData\Local\Programs\GeneralsOnline"),
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            args,
            r#"/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /RELAUNCH=1 /DIR="C:\Users\A B\AppData\Local\Programs\GeneralsOnline""#
        );
        let args = setup_arguments(
            Path::new(r"D:\Apps\GO"),
            Some(Path::new(r"D:\Scratch\Data Dir")),
            Some(Path::new(r"D:\Scratch\setup.log")),
        )
        .unwrap();
        assert_eq!(
            args,
            r#"/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /RELAUNCH=1 /DIR="D:\Apps\GO" /DATADIR="D:\Scratch\Data Dir" /LOG="D:\Scratch\setup.log""#
        );
        assert!(setup_arguments(Path::new("C:\\a\"b"), None, None).is_err());
        assert!(setup_arguments(Path::new(""), None, None).is_err());
    }

    #[test]
    fn notice_clickability() {
        let v = Version([1, 0, 14, 0]);
        assert!(Notice::Available(v).clickable());
        assert!(Notice::Failed(v).clickable());
        assert!(!Notice::Verifying(v).clickable());
        assert!(!Notice::Starting(v).clickable());
        assert!(
            !Notice::Downloading {
                version: v,
                percent: 3
            }
            .clickable()
        );
        assert!(!Notice::None.clickable());
        assert_eq!(Notice::None.version(), None);
        assert_eq!(Notice::Failed(v).version(), Some(v));
    }

    #[test]
    fn stale_download_folders_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let root = downloads_root(dir.path());
        fs::create_dir_all(root.join("old")).unwrap();
        fs::write(root.join("old").join("Setup.exe"), b"x").unwrap();
        cleanup_stale(&root);
        assert!(root.is_dir());
        assert!(!root.join("old").exists());
        cleanup_stale(&dir.path().join("missing"));
    }

    fn sandbox_client(server: &Server) -> SelfUpdateClient {
        SelfUpdateClient::new(SelfUpdateConfig {
            enabled: true,
            source: Url::parse(&server.url("/launcher/release.json")).unwrap(),
            pins: Vec::new(),
            allow_http: true,
        })
        .unwrap()
    }

    fn served_manifest(server: &Server, payload: &[u8], sha256: &str) {
        let name = "GeneralsOnlineSetup-9.0.0.0.exe";
        let body = format!(
            r#"{{"schemaVersion":1,"version":"9.0.0.0","fileName":"{name}","url":"{}","size":{},"sha256":"{sha256}"}}"#,
            server.url(&format!("/launcher/{name}")),
            payload.len()
        );
        server.route("GET /launcher/release.json", Reply::ok(body));
        server.route(
            &format!("GET /launcher/{name}"),
            Reply::ok(payload.to_vec()),
        );
    }

    #[tokio::test]
    async fn fetch_download_and_verify_against_a_mock_server() {
        let server = Server::start().await;
        let payload = b"MZ fake setup payload";
        served_manifest(&server, payload, &fsutil::sha256_hex_upper(payload));
        let client = sandbox_client(&server);
        let release = client.fetch().await.unwrap();
        assert_eq!(release.version, Version([9, 0, 0, 0]));
        assert_eq!(
            decide(true, running_version(), release.version),
            Decision::Offer(release.version)
        );
        let dir = tempfile::tempdir().unwrap();
        let root = downloads_root(dir.path());
        let seen = std::sync::Mutex::new(Vec::new());
        let setup = client
            .download(
                &release,
                &root,
                &|received, total| seen.lock().unwrap().push((received, total)),
                &Cancel::new(),
            )
            .await
            .unwrap();
        assert_eq!(fs::read(&setup).unwrap(), payload);
        assert!(fsutil::is_strictly_within(&root, &setup));
        assert_eq!(
            seen.lock().unwrap().last(),
            Some(&(payload.len() as u64, payload.len() as u64))
        );
        // A second download never reuses the first file or folder.
        let again = client
            .download(&release, &root, &|_, _| {}, &Cancel::new())
            .await
            .unwrap();
        assert_ne!(again.parent(), setup.parent());
    }

    #[tokio::test]
    async fn a_hash_mismatch_is_refused_and_leaves_nothing() {
        let server = Server::start().await;
        let payload = b"MZ tampered payload";
        served_manifest(&server, payload, &"A".repeat(64));
        let client = sandbox_client(&server);
        let release = client.fetch().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = downloads_root(dir.path());
        let error = client
            .download(&release, &root, &|_, _| {}, &Cancel::new())
            .await
            .unwrap_err();
        assert!(matches!(error, SelfUpdateError::Verification(_)), "{error}");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn redirects_and_errors_are_not_followed() {
        let server = Server::start().await;
        server.route(
            "GET /launcher/release.json",
            Reply::status(302).header("Location", &server.url("/elsewhere.json")),
        );
        server.route("GET /elsewhere.json", Reply::ok(good("9.0.0.0")));
        let error = sandbox_client(&server).fetch().await.unwrap_err();
        assert!(matches!(error, SelfUpdateError::Manifest(_)), "{error}");
        assert!(!server.requests().iter().any(|r| r.contains("elsewhere")));
    }

    #[tokio::test]
    async fn cancelling_stops_the_download() {
        let server = Server::start().await;
        let payload = b"MZ payload";
        served_manifest(&server, payload, &fsutil::sha256_hex_upper(payload));
        let client = sandbox_client(&server);
        let release = client.fetch().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let cancel = Cancel::new();
        cancel.cancel();
        let error = client
            .download(&release, &downloads_root(dir.path()), &|_, _| {}, &cancel)
            .await
            .unwrap_err();
        assert!(matches!(error, SelfUpdateError::Cancelled));
    }
}
