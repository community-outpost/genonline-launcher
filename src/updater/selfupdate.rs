//! Launcher self-update. It is required: the home installs a newer
//! launcher before the game update check, any game update, Repair or Play (`main_page`, the
//! `LauncherUpdate` gate). The launcher replaces its own exe, and neither Setup nor elevation is
//! involved (everything lives in the user's profile).
//!
//! 1. `SelfUpdateClient::check` reads the release manifest at `launcher_updates.source_url`
//!    (`installer-release.json`, cargo-packager-updater's static layout: `version`, `notes`,
//!    `pub_date` and `platforms.<entry>.{url, signature, format}`, where the entry of this system
//!    is `Profile::LAUNCHER_RELEASE`, `windows-i686` on Windows). Only `format: "exe"` is
//!    accepted, and anything else (such as `nsis`) is an invalid manifest, which the home treats like
//!    an unreachable one. The request has no redirects, a 64 KiB cap and the source's origin
//!    rules, and the exe URL must share that origin.
//! 2. `SelfUpdateClient::download` fetches the signed `genonline_launcher.exe` (same origin, no
//!    redirects, at most `MAX_EXE_BYTES`, enforced from Content-Length and while streaming),
//!    verifies its minisign signature against `PUBLIC_KEY` (`installer/updater.key.pub`, compiled
//!    in) and binds the version to the signed bytes: the exe's PE product version (stamped by
//!    `build.rs` from the Cargo version) must equal the offered version and be newer than the
//!    running one, so an older but validly signed exe cannot be passed off as an update. There is
//!    no unsigned path.
//! 3. `stage` writes the verified bytes to `genonline-launcher-<version>\genonline_launcher.exe`
//!    in the system temp folder, and `start_replacing_copy` starts it with
//!    `--replace-launcher --parent-pid <pid> [--data-dir <dir>]`, and the launcher then exits.
//! 4. `replace` is that copy: it waits for the old launcher to exit, checks that it runs from its
//!    own staging folder and is newer than the installed exe, puts itself in place through
//!    `install::install_exe` (the installed exe becomes `genonline_launcher.exe.old`), sets
//!    `DisplayVersion` of the uninstall entry, writes `launcher-update-result.json` next to the
//!    launcher settings and
//!    starts the installed launcher. A failure restores the old exe and reports it the same way.
//! 5. The next start reads that result (`take_last_result`) and deletes the `.old` exe and the
//!    staging folders (`clean_up`).

use crate::{
    game::{
        launch,
        paths::{AppPaths, installed_exe_name},
    },
    launcher::{
        install,
        uninstall::{
            EntryStore, {self as uninstall_entry},
        },
    },
    platform::{
        execute_permission::ExecutePermission,
        fsutil, log,
        profile::{self, Profile},
    },
    settings::config::LauncherUpdates,
};
use reqwest::{blocking::Client, redirect};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fmt, fs, io,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;

/// Log area of every self-update message.
pub const AREA: &str = "Launcher update";
/// The updater public key in minisign form, base64 encoded, whose private key lives outside the repository (`installer/README.md`).
pub const PUBLIC_KEY: &str = include_str!("../../installer/updater.key.pub");
/// The release manifest is at most this large.
pub const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
/// A launcher exe larger than this is refused, because the whole exe is held in memory until its signature is verified.
pub const MAX_EXE_BYTES: u64 = 200 * 1024 * 1024;
/// The only payload format the launcher installs: the signed exe itself.
pub const FORMAT: &str = "exe";
/// The first argument of the replacing copy.
pub const ARG_REPLACE: &str = "--replace-launcher";
const ARG_PARENT_PID: &str = "--parent-pid";
const ARG_DATA_DIR: &str = "--data-dir";
/// What the replacing copy reports to the next start, next to the launcher settings.
pub const RESULT_FILE: &str = "launcher-update-result.json";
const STAGING_PREFIX: &str = "genonline-launcher-";
/// How long the replacing copy waits for the old launcher to exit.
const PARENT_TIMEOUT: Duration = Duration::from_secs(60);
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const USER_AGENT: &str = crate::updater::client::USER_AGENT;

/// A four-part `major.minor.build.revision` version, where each part is 0..=65535 as in a Windows PE FileVersion and releases carry three parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version(pub [u16; 4]);

impl Version {
    /// Parses three or four dot-separated decimal parts, rejecting signs, blanks, empty parts, pre-release or build suffixes and values above 65535.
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

    /// Shows `1.0.14` for `1.0.14.0`, with the revision only when it is not zero.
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

/// The running launcher's version: the Cargo package version (also stamped into the PE
/// FileVersion by `build.rs`).
pub fn running_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("the package version is major.minor.patch")
}

/// Everything that can stop a self-update.
#[derive(Debug)]
pub enum SelfUpdateError {
    /// The release manifest could not be loaded or is invalid.
    Check(String),
    /// The download failed (network, size cap, redirect).
    Download(String),
    /// The signature is missing or wrong, or the signed exe is not the offered, newer version.
    Verification(String),
    /// "Close Zero Hour before updating the launcher."
    GameRunning,
    /// The replacing copy could not be started.
    Install(String),
    Io(io::Error),
}

impl fmt::Display for SelfUpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Check(detail) => {
                write!(f, "The launcher release could not be checked ({detail})")
            }
            Self::Download(detail) => write!(f, "The launcher download failed ({detail})"),
            Self::Verification(detail) => {
                write!(f, "The downloaded launcher was rejected ({detail})")
            }
            Self::GameRunning => write!(f, "Close Zero Hour before updating the launcher."),
            Self::Install(detail) => {
                write!(f, "The new launcher could not be started ({detail})")
            }
            Self::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for SelfUpdateError {}

/// Why a launcher update failed, as the banner names it (the error text goes only to the log).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    Download,
    Signature,
    Disk,
    GameRunning,
    Other,
}

impl SelfUpdateError {
    pub fn kind(&self) -> FailureKind {
        match self {
            Self::Download(_) => FailureKind::Download,
            Self::Verification(_) => FailureKind::Signature,
            Self::Io(_) => FailureKind::Disk,
            Self::GameRunning => FailureKind::GameRunning,
            Self::Check(_) | Self::Install(_) => FailureKind::Other,
        }
    }
}

impl From<io::Error> for SelfUpdateError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Where releases come from and how they are trusted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelfUpdateConfig {
    pub enabled: bool,
    /// The manifest URL, and the exe URL must share its origin.
    pub source: Url,
    /// The manifest entry of this system, `Profile::LAUNCHER_RELEASE`.
    pub platform: &'static str,
    /// Minisign public key (base64) the exe signature must verify against.
    pub public_key: String,
    /// Sandbox override only: plain http is accepted.
    pub allow_http: bool,
    /// Largest exe accepted (`MAX_EXE_BYTES`, though tests use a small value).
    pub max_exe_bytes: u64,
}

impl SelfUpdateConfig {
    /// Builds the config of the manifest entry `platform` from `launcher_updates`, or from the sandbox override that the caller honours only with `--data-dir`, and returns `None` when the source URL does not parse.
    pub fn new(
        settings: &LauncherUpdates,
        sandbox_source: Option<&str>,
        platform: &'static str,
    ) -> Option<Self> {
        let public_key = PUBLIC_KEY.trim().to_owned();
        if let Some(source) = sandbox_source {
            return Url::parse(source).ok().map(|source| Self {
                enabled: true,
                source,
                platform,
                public_key,
                allow_http: true,
                max_exe_bytes: MAX_EXE_BYTES,
            });
        }
        Url::parse(&settings.source_url).ok().map(|source| Self {
            enabled: settings.enabled,
            source,
            platform,
            public_key,
            allow_http: false,
            max_exe_bytes: MAX_EXE_BYTES,
        })
    }
}

/// An offered release: the validated version and where to get the signed exe.
#[derive(Clone, Debug)]
pub struct Release {
    pub version: Version,
    pub notes: Option<String>,
    exe_url: Url,
    signature: String,
}

/// The manifest as published (unknown fields are ignored).
#[derive(Deserialize)]
struct Manifest {
    version: String,
    #[serde(default)]
    notes: Option<String>,
    platforms: BTreeMap<String, PlatformEntry>,
}

#[derive(Deserialize)]
struct PlatformEntry {
    url: String,
    signature: String,
    format: String,
}

/// `https` (http only for the sandbox), no user info, query or fragment, and the origin of `origin`.
fn url_allowed(value: &Url, origin: &Url, allow_http: bool) -> bool {
    let scheme_ok = value.scheme() == "https" || (allow_http && value.scheme() == "http");
    scheme_ok
        && value.username().is_empty()
        && value.password().is_none()
        && value.query().is_none()
        && value.fragment().is_none()
        && value.origin() == origin.origin()
}

/// The replacing copy closes and replaces the launcher: never while the game runs.
pub fn install_gate(game_running: bool) -> Result<(), SelfUpdateError> {
    if game_running {
        Err(SelfUpdateError::GameRunning)
    } else {
        Ok(())
    }
}

/// The version of a launcher exe, from its PE version resource (`build.rs` writes the Cargo
/// package version): the fixed product version `major.minor.patch.build`.
pub fn exe_version(exe: &[u8]) -> Result<Version, SelfUpdateError> {
    use pelite::PeFile;
    let reject = |detail: &str| SelfUpdateError::Verification(detail.to_owned());
    let file = PeFile::from_bytes(exe).map_err(|_| reject("the file is not a PE file"))?;
    let resources = file
        .resources()
        .map_err(|_| reject("the file has no resources"))?;
    let info = resources
        .version_info()
        .map_err(|_| reject("the file has no version resource"))?;
    let fixed = info
        .fixed()
        .ok_or_else(|| reject("the file has no fixed version information"))?;
    let v = fixed.dwProductVersion;
    Ok(Version([v.Major, v.Minor, v.Patch, v.Build]))
}

/// minisign verification as `cargo-packager-updater` does it: both the public key and the
/// signature are base64 of the minisign text files written by `cargo packager signer`.
fn verify_signature(data: &[u8], signature: &str, public_key: &str) -> Result<(), SelfUpdateError> {
    use base64::Engine;
    let reject = |detail: &str| SelfUpdateError::Verification(detail.to_owned());
    let decode = |value: &str| -> Option<String> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(value.trim())
            .ok()?;
        String::from_utf8(bytes).ok()
    };
    let key = decode(public_key)
        .and_then(|text| minisign_verify::PublicKey::decode(&text).ok())
        .ok_or_else(|| reject("the compiled-in public key is invalid"))?;
    let signature = decode(signature)
        .and_then(|text| minisign_verify::Signature::decode(&text).ok())
        .ok_or_else(|| reject("the release signature is malformed"))?;
    key.verify(data, &signature, true)
        .map_err(|_| reject("the signature does not match the download"))
}

/// The updater side: blocking calls, run them off the UI thread (`spawn_blocking`).
pub struct SelfUpdateClient {
    config: SelfUpdateConfig,
}

impl SelfUpdateClient {
    pub fn new(config: SelfUpdateConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &SelfUpdateConfig {
        &self.config
    }

    /// No redirects (the same-origin rule must hold for the final URL too) and no system proxy.
    fn http(timeout: Duration) -> Result<Client, String> {
        crate::platform::tls::ensure_provider();
        Client::builder()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .connect_timeout(Duration::from_secs(30))
            .timeout(timeout)
            .user_agent(USER_AGENT)
            .build()
            .map_err(|e| e.to_string())
    }

    /// Reads at most `limit` bytes of a successful response, refusing an announced length above the limit and aborting once the stream exceeds it.
    fn read_capped(
        mut response: reqwest::blocking::Response,
        limit: u64,
        progress: &dyn Fn(u64, u64),
    ) -> Result<Vec<u8>, String> {
        let status = response.status();
        if !status.is_success() {
            return Err(format!("HTTP {status}"));
        }
        let total = response.content_length();
        if total.is_some_and(|n| n > limit) {
            return Err(format!("the server announces more than {limit} bytes"));
        }
        let mut body = Vec::new();
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let read = response.read(&mut buffer).map_err(|e| e.to_string())?;
            if read == 0 {
                return Ok(body);
            }
            if body.len() as u64 + read as u64 > limit {
                return Err(format!("the response exceeds {limit} bytes"));
            }
            body.extend_from_slice(&buffer[..read]);
            progress(body.len() as u64, total.unwrap_or(0));
        }
    }

    /// Reads and validates the release manifest, returning the release only when it is newer than `running` and names an exe on the manifest's origin.
    pub fn check(&self, running: Version) -> Result<Option<Release>, SelfUpdateError> {
        let source = &self.config.source;
        let fail = SelfUpdateError::Check;
        if !url_allowed(source, source, self.config.allow_http) {
            return Err(fail(
                "the source must be an https URL without credentials".into(),
            ));
        }
        let response = Self::http(CHECK_TIMEOUT)
            .map_err(fail)?
            .get(source.clone())
            .header("Accept", "application/json")
            .send()
            .map_err(|e| fail(e.to_string()))?;
        let body = Self::read_capped(response, MAX_MANIFEST_BYTES, &|_, _| {}).map_err(fail)?;
        let manifest: Manifest =
            serde_json::from_slice(&body).map_err(|e| fail(format!("invalid manifest: {e}")))?;
        let platform = self.config.platform;
        let entry = manifest
            .platforms
            .get(platform)
            .ok_or_else(|| fail(format!("the release has no {platform} entry")))?;
        if entry.format != FORMAT {
            return Err(fail(format!(
                "the release format is {:?}, this launcher installs only {FORMAT:?}",
                entry.format
            )));
        }
        let version = Version::parse(&manifest.version)
            .ok_or_else(|| fail("unsupported release version".into()))?;
        if version <= running {
            return Ok(None);
        }
        let exe_url = Url::parse(&entry.url).map_err(|e| fail(format!("invalid url: {e}")))?;
        if !url_allowed(&exe_url, source, self.config.allow_http) {
            return Err(fail(
                "the launcher URL must use the source's origin without credentials, query or fragment"
                    .into(),
            ));
        }
        Ok(Some(Release {
            version,
            notes: manifest.notes,
            exe_url,
            signature: entry.signature.clone(),
        }))
    }

    /// Downloads the capped exe, verifies its minisign signature and binds the offered version to the signed bytes, as the module docs describe.
    pub fn download(
        &self,
        release: &Release,
        running: Version,
        progress: &dyn Fn(u64, u64),
        downloaded: impl FnOnce(),
    ) -> Result<Vec<u8>, SelfUpdateError> {
        let fail = SelfUpdateError::Download;
        let response = Self::http(DOWNLOAD_TIMEOUT)
            .map_err(fail)?
            .get(release.exe_url.clone())
            .header("Accept", "application/octet-stream")
            .send()
            .map_err(|e| fail(e.to_string()))?;
        let bytes =
            Self::read_capped(response, self.config.max_exe_bytes, progress).map_err(fail)?;
        downloaded();
        verify_signature(&bytes, &release.signature, &self.config.public_key)?;
        let embedded = exe_version(&bytes)?;
        if embedded != release.version || embedded <= running {
            return Err(SelfUpdateError::Verification(format!(
                "the signed launcher is version {embedded}, but {} was offered and {running} is running",
                release.version
            )));
        }
        Ok(bytes)
    }
}

/// Returns `<temp root>\genonline-launcher-<version>\genonline_launcher.exe`, where the version lets the replacing copy check where it runs.
pub fn staged_exe(paths: &AppPaths, version: Version) -> PathBuf {
    paths
        .temp_root()
        .join(format!("{STAGING_PREFIX}{}", version.short()))
        .join(installed_exe_name())
}

pub fn stage(paths: &AppPaths, version: Version, bytes: &[u8]) -> io::Result<PathBuf> {
    stage_program(
        &profile::Active::execute_permission(),
        paths,
        version,
        bytes,
    )
}

/// The staged exe is started as the replacing copy, so it must be allowed to run.
fn stage_program(
    permission: &impl ExecutePermission,
    paths: &AppPaths,
    version: Version,
    bytes: &[u8],
) -> io::Result<PathBuf> {
    let exe = staged_exe(paths, version);
    let folder = exe.parent().expect("the staged exe has a folder");
    match fs::remove_dir_all(folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    fs::create_dir_all(folder)?;
    fsutil::atomic_write(&exe, bytes)?;
    permission.allow_execute(&exe)?;
    Ok(exe)
}

pub fn replace_args(parent_pid: u32, data_dir: Option<&Path>) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![
        ARG_REPLACE.into(),
        ARG_PARENT_PID.into(),
        parent_pid.to_string().into(),
    ];
    if let Some(dir) = data_dir {
        args.push(ARG_DATA_DIR.into());
        args.push(dir.as_os_str().to_owned());
    }
    args
}

/// Starts the staged exe as the replacing copy (unelevated, like this launcher), in its folder.
pub fn start_replacing_copy(
    staged: &Path,
    parent_pid: u32,
    data_dir: Option<&Path>,
) -> Result<(), SelfUpdateError> {
    std::process::Command::new(staged)
        .args(replace_args(parent_pid, data_dir))
        .current_dir(staged.parent().unwrap_or(Path::new(".")))
        .spawn()
        .map(drop)
        .map_err(|e| SelfUpdateError::Install(e.to_string()))
}

pub fn is_replace_invocation(args: &[OsString]) -> bool {
    args.first().is_some_and(|a| a == ARG_REPLACE)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplaceArgs {
    pub parent_pid: u32,
    pub data_dir: Option<PathBuf>,
}

/// `--replace-launcher --parent-pid <pid> [--data-dir <absolute dir>]`, nothing else.
pub fn parse_replace(args: &[OsString]) -> Result<ReplaceArgs, String> {
    if !is_replace_invocation(args) {
        return Err(format!("{ARG_REPLACE} must come first"));
    }
    let mut parent_pid = None;
    let mut data_dir = None;
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        let mut value = || {
            rest.next()
                .ok_or_else(|| format!("{} needs a value", arg.to_string_lossy()))
        };
        match arg.to_str() {
            Some(ARG_PARENT_PID) if parent_pid.is_none() => {
                let text = value()?;
                parent_pid = Some(
                    text.to_str()
                        .and_then(|t| t.parse::<u32>().ok())
                        .filter(|pid| *pid != 0)
                        .ok_or_else(|| format!("invalid {ARG_PARENT_PID}"))?,
                );
            }
            Some(ARG_DATA_DIR) if data_dir.is_none() => {
                let dir = PathBuf::from(value()?);
                if !dir.is_absolute() {
                    return Err(format!("{ARG_DATA_DIR} must be absolute"));
                }
                data_dir = Some(dir);
            }
            _ => return Err(format!("unexpected argument {}", arg.to_string_lossy())),
        }
    }
    Ok(ReplaceArgs {
        parent_pid: parent_pid.ok_or_else(|| format!("{ARG_PARENT_PID} is required"))?,
        data_dir,
    })
}

/// What the replacing copy left for the next start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplaceResult {
    /// The version that was being installed.
    pub version: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

fn result_path(paths: &AppPaths) -> PathBuf {
    paths.run_dir().join(RESULT_FILE)
}

fn write_result(paths: &AppPaths, result: &ReplaceResult) {
    let json = serde_json::to_vec_pretty(result).expect("the result serializes");
    if let Err(error) = fsutil::atomic_write(&result_path(paths), &json) {
        log::error(AREA, "Could not write the launcher update result", &error);
    }
}

/// Records a failure for `version` before the replacing copy starts, so a copy that never runs or dies early still shows as a failed update at the next start, which then does not retry automatically.
pub fn record_attempt(paths: &AppPaths, version: Version) {
    write_result(
        paths,
        &ReplaceResult {
            version: version.short(),
            ok: false,
            message: Some("The new launcher did not finish replacing the old one.".into()),
        },
    );
}

/// Reads and removes the replacing copy's result, returning `None` when there is none or it is unreadable, which is logged.
pub fn take_last_result(paths: &AppPaths) -> Option<ReplaceResult> {
    let path = result_path(paths);
    let bytes = match fsutil::read_limited(&path, 4096) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => {
            log::warning(AREA, &format!("Could not read {}: {error}", path.display()));
            return None;
        }
    };
    if let Err(error) = fs::remove_file(&path) {
        log::warning(
            AREA,
            &format!("Could not remove {}: {error}", path.display()),
        );
    }
    serde_json::from_slice(&bytes)
        .map_err(|error| log::warning(AREA, &format!("Invalid launcher update result: {error}")))
        .ok()
}

/// Removes the replaced exe and earlier staging folders at every start, but puts back a replaced exe that has no installed exe beside it.
pub fn clean_up(paths: &AppPaths) {
    // The start removes the old Updates folder, so a result an older copy left there moves next
    // to the settings first and is still read once.
    let old = crate::updater::prepare::old_updates_dir(paths.local_root()).join(RESULT_FILE);
    if old.is_file() && !result_path(paths).exists() {
        let _ = fs::create_dir_all(paths.run_dir());
        let _ = fs::rename(&old, result_path(paths));
    }
    let (installed, replaced) = (paths.installed_exe(), paths.replaced_exe());
    if !installed.exists() && replaced.is_file() {
        match fs::rename(&replaced, &installed) {
            Ok(()) => log::warning(
                AREA,
                &format!(
                    "An interrupted launcher replacement left {}: put it back",
                    replaced.display()
                ),
            ),
            Err(error) => log::error(AREA, "Could not put the replaced launcher back", &error),
        }
    }
    match fs::remove_file(paths.replaced_exe()) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => log::info(
            AREA,
            &format!(
                "{} stays until the next start: {error}",
                paths.replaced_exe().display()
            ),
        ),
        _ => {}
    }
    let Ok(entries) = fs::read_dir(paths.temp_root()) else {
        return;
    };
    for entry in entries.flatten() {
        let staging = entry
            .file_name()
            .to_string_lossy()
            .starts_with(STAGING_PREFIX);
        // A link is never followed: only real folders of this launcher are removed.
        let folder = entry
            .file_type()
            .is_ok_and(|t| t.is_dir() && !t.is_symlink());
        if staging
            && folder
            && let Err(error) = fs::remove_dir_all(entry.path())
        {
            log::info(
                AREA,
                &format!(
                    "{} stays until the next start: {error}",
                    entry.path().display()
                ),
            );
        }
    }
}

/// What the replacing copy needs from the machine, faked in tests so that no process is started and no registry is written.
pub trait ReplaceSystem {
    /// Waits until the process `pid` has exited, and a process that is already gone is not an error.
    fn wait_for_exit(&self, pid: u32, timeout: Duration) -> io::Result<()>;
    /// Starts the installed launcher, unelevated, in `working_dir`.
    fn start_launcher(&self, exe: &Path, args: &[OsString], working_dir: &Path) -> io::Result<()>;
    /// The uninstall entry of these paths (none for a `--data-dir` sandbox).
    fn entry(&self, paths: &AppPaths) -> Option<Box<dyn EntryStore>>;
}

pub struct SystemReplace;

impl ReplaceSystem for SystemReplace {
    fn wait_for_exit(&self, pid: u32, timeout: Duration) -> io::Result<()> {
        launch::wait_for_exit(pid, timeout)
    }

    fn start_launcher(&self, exe: &Path, args: &[OsString], working_dir: &Path) -> io::Result<()> {
        std::process::Command::new(exe)
            .args(args)
            .current_dir(working_dir)
            .spawn()
            .map(drop)
    }

    fn entry(&self, paths: &AppPaths) -> Option<Box<dyn EntryStore>> {
        uninstall_entry::entry_store(paths)
    }
}

/// The copy runs from `genonline-launcher-<its own version>\` of the temp root, and is newer than
/// the installed exe or another build of its version (an old staged copy started by hand must never
/// downgrade the launcher).
fn check_replacement(paths: &AppPaths, running: &Path, version: Version) -> Result<(), String> {
    let expected = staged_exe(paths, version);
    // Launchers up to 2026.11.7 stage the copy in `Updates\launcher-<version>\` of the data root.
    let older_staging = crate::updater::prepare::old_updates_dir(paths.local_root())
        .join(format!("launcher-{}", version.short()))
        .join(installed_exe_name());
    let same = |staged: &Path| match (fs::canonicalize(running), fs::canonicalize(staged)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if !same(&expected) && !same(&older_staging) {
        return Err(format!(
            "the new launcher must run from {}, not {}",
            expected.display(),
            running.display()
        ));
    }
    let installed = paths.installed_exe();
    if let Ok(bytes) = fs::read(&installed)
        && let Ok(current) = exe_version(&bytes)
        && refuses(
            current,
            version,
            current == version && fs::read(running).is_ok_and(|own| own == bytes),
        )
    {
        return Err(format!(
            "the installed launcher is already version {}",
            current.short()
        ));
    }
    Ok(())
}

/// A copy replaces an older launcher, or another build of its own version (a rebuilt copy the player
/// chose to install at start-up); never a newer launcher, nor the very same bytes.
fn refuses(installed: Version, own: Version, same_bytes: bool) -> bool {
    installed > own || (installed == own && same_bytes)
}

/// Sets `DisplayVersion` of an existing uninstall entry, and does nothing when there is no entry.
fn set_display_version(entry: &dyn EntryStore, version: Version) -> io::Result<()> {
    let Some(mut values) = entry.read()? else {
        return Ok(());
    };
    let value = crate::platform::registry::Value::String(version.short());
    match values.iter_mut().find(|(name, _)| name == "DisplayVersion") {
        Some((_, slot)) => *slot = value,
        None => values.push(("DisplayVersion".to_owned(), value)),
    }
    entry.write(&values)
}

/// Runs the replacing copy and returns 0 when the new launcher is in place or 1 otherwise, always starting the installed launcher except when the old launcher never exited.
pub fn replace(
    args: &ReplaceArgs,
    paths: &AppPaths,
    running: &Path,
    system: &dyn ReplaceSystem,
) -> i32 {
    let version = running_version();
    log::info(
        AREA,
        &format!("Replacing the installed launcher with {}", version.short()),
    );
    let report = |ok: bool, message: Option<String>| {
        write_result(
            paths,
            &ReplaceResult {
                version: version.short(),
                ok,
                message,
            },
        );
    };
    if let Err(error) = system.wait_for_exit(args.parent_pid, PARENT_TIMEOUT) {
        let message = format!("the old launcher did not close: {error}");
        log::warning(AREA, &message);
        report(false, Some(message));
        return 1;
    }
    let outcome = (|| -> Result<(), String> {
        check_replacement(paths, running, version)?;
        let installed = install::install_exe(running, paths)
            .map_err(|e| format!("could not replace the installed launcher: {e}"))?;
        if let Some(entry) = system.entry(paths)
            && let Err(error) = set_display_version(entry.as_ref(), version)
        {
            installed.undo();
            return Err(format!(
                "could not update the Apps & features entry: {error}"
            ));
        }
        installed.finish();
        Ok(())
    })();
    match &outcome {
        Ok(()) => log::info(AREA, &format!("Launcher {} is in place", version.short())),
        Err(message) => log::warning(AREA, &format!("Launcher update failed: {message}")),
    }
    report(outcome.is_ok(), outcome.as_ref().err().cloned());
    let installed = paths.installed_exe();
    let mut relaunch = Vec::new();
    if let Some(dir) = &args.data_dir {
        relaunch.push(ARG_DATA_DIR.into());
        relaunch.push(dir.as_os_str().to_owned());
    }
    if let Err(error) = system.start_launcher(&installed, &relaunch, paths.local_root()) {
        log::error(AREA, "Could not start the installed launcher", &error);
    }
    i32::from(outcome.is_err())
}

/// A launcher update step, as the home fixtures drive it through the reducer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    None,
    Available(Version),
    Downloading {
        version: Version,
        percent: u32,
    },
    Verifying(Version),
    /// The replacing copy is about to start, and the launcher is closing.
    Starting(Version),
    /// The last attempt failed, and a click retries.
    Failed(Version),
}

impl Notice {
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
    use base64::Engine;
    use std::{cell::RefCell, sync::Mutex};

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
            "1.0.14-beta.1",
            "1.0.14+7",
        ] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn running_version_is_the_package_version() {
        let v = running_version();
        assert_eq!(v.short(), env!("CARGO_PKG_VERSION"));
        assert!(
            v >= Version([1, 0, 13, 0]),
            "the Burn worker contract needs >= 1.0.13"
        );
    }

    #[test]
    fn the_compiled_in_public_key_is_a_minisign_key() {
        let text = String::from_utf8(
            base64::engine::general_purpose::STANDARD
                .decode(PUBLIC_KEY.trim())
                .unwrap(),
        )
        .unwrap();
        assert!(minisign_verify::PublicKey::decode(&text).is_ok());
    }

    #[test]
    fn the_launcher_is_never_replaced_while_the_game_runs() {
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
        };
        let config = SelfUpdateConfig::new(&settings, None, "test-entry").unwrap();
        assert!(!config.enabled && !config.allow_http);
        assert_eq!(config.platform, "test-entry");
        assert_eq!(config.public_key, PUBLIC_KEY.trim());
        assert_eq!(config.max_exe_bytes, MAX_EXE_BYTES);
        let sandbox =
            SelfUpdateConfig::new(&settings, Some("http://127.0.0.1:1/r.json"), "test-entry")
                .unwrap();
        assert!(sandbox.enabled && sandbox.allow_http);
        assert_eq!(sandbox.platform, "test-entry");
        assert_eq!(sandbox.source.as_str(), "http://127.0.0.1:1/r.json");
        assert!(SelfUpdateConfig::new(&settings, Some("not a url"), "test-entry").is_none());
    }

    #[test]
    fn urls_must_share_the_https_origin_without_extras() {
        let origin = Url::parse("https://cdn.example.com/launcher/r.json").unwrap();
        let ok = |u: &str, http: bool| url_allowed(&Url::parse(u).unwrap(), &origin, http);
        assert!(ok(
            "https://cdn.example.com/launcher/genonline_launcher.exe",
            false
        ));
        assert!(!ok(
            "https://evil.example.com/launcher/genonline_launcher.exe",
            false
        ));
        assert!(!ok(
            "http://cdn.example.com/launcher/genonline_launcher.exe",
            false
        ));
        assert!(!ok("https://cdn.example.com/x.exe?x=1", false));
        assert!(!ok("https://cdn.example.com/x.exe#x", false));
        assert!(!ok("https://user@cdn.example.com/x.exe", false));
        let plain = Url::parse("http://127.0.0.1:8080/r.json").unwrap();
        assert!(url_allowed(
            &Url::parse("http://127.0.0.1:8080/x.exe").unwrap(),
            &plain,
            true
        ));
        assert!(!url_allowed(&plain, &plain, false));
    }

    #[test]
    fn a_copy_replaces_an_older_launcher_or_another_build_of_its_version() {
        let own = Version([2026, 12, 5, 0]);
        assert!(!refuses(Version([2026, 12, 4, 0]), own, false), "older");
        assert!(
            !refuses(own, own, false),
            "another build of the same version"
        );
        assert!(refuses(own, own, true), "the very same bytes");
        assert!(refuses(Version([2026, 12, 6, 0]), own, false), "newer");
    }

    #[test]
    fn exe_version_rejects_non_pe_data() {
        assert!(matches!(
            exe_version(b"not an executable"),
            Err(SelfUpdateError::Verification(_))
        ));
    }

    /// Every error falls into the failure kind the banner names.
    #[test]
    fn each_error_names_its_failure_kind() {
        let io = || SelfUpdateError::Io(io::Error::other("disk full"));
        assert_eq!(
            SelfUpdateError::Download("x".into()).kind(),
            FailureKind::Download
        );
        assert_eq!(
            SelfUpdateError::Verification("x".into()).kind(),
            FailureKind::Signature
        );
        assert_eq!(io().kind(), FailureKind::Disk);
        assert_eq!(
            SelfUpdateError::GameRunning.kind(),
            FailureKind::GameRunning
        );
        assert_eq!(
            SelfUpdateError::Install("x".into()).kind(),
            FailureKind::Other
        );
        assert_eq!(
            SelfUpdateError::Check("x".into()).kind(),
            FailureKind::Other
        );
    }

    fn os(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn replace_arguments_round_trip_and_reject_anything_else() {
        let dir = std::env::temp_dir();
        let args = replace_args(42, Some(&dir));
        assert!(is_replace_invocation(&args));
        assert_eq!(
            parse_replace(&args),
            Ok(ReplaceArgs {
                parent_pid: 42,
                data_dir: Some(dir)
            })
        );
        assert_eq!(
            parse_replace(&replace_args(7, None)),
            Ok(ReplaceArgs {
                parent_pid: 7,
                data_dir: None
            })
        );
        for bad in [
            &["--replace-launcher"][..],
            &["--replace-launcher", "--parent-pid"],
            &["--replace-launcher", "--parent-pid", "0"],
            &["--replace-launcher", "--parent-pid", "x"],
            &[
                "--replace-launcher",
                "--parent-pid",
                "1",
                "--parent-pid",
                "2",
            ],
            &[
                "--replace-launcher",
                "--parent-pid",
                "1",
                "--data-dir",
                "relative",
            ],
            &["--replace-launcher", "--parent-pid", "1", "-win"],
            &["--parent-pid", "1", "--replace-launcher"],
        ] {
            assert!(parse_replace(&os(bad)).is_err(), "{bad:?}");
        }
        assert!(!is_replace_invocation(&os(&["-win", "--replace-launcher"])));
    }

    /// A sandbox with an installed "old" launcher and the running copy staged for `version`.
    struct Sandbox {
        _dir: tempfile::TempDir,
        paths: AppPaths,
        staged: PathBuf,
    }

    #[derive(Default)]
    struct RecordedPermission {
        allowed: RefCell<Vec<PathBuf>>,
    }

    impl ExecutePermission for RecordedPermission {
        fn is_executable(&self, path: &Path) -> io::Result<bool> {
            Ok(self.allowed.borrow().iter().any(|allowed| allowed == path))
        }

        fn allow_execute(&self, path: &Path) -> io::Result<()> {
            self.allowed.borrow_mut().push(path.to_path_buf());
            Ok(())
        }
    }

    #[test]
    fn the_staged_copy_is_allowed_to_run() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        let permission = RecordedPermission::default();

        let staged =
            stage_program(&permission, &paths, running_version(), b"new launcher").unwrap();

        assert_eq!(*permission.allowed.borrow(), [staged]);
    }

    fn staged_sandbox(version: Version) -> Sandbox {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        fs::create_dir_all(paths.local_root()).unwrap();
        fs::write(paths.installed_exe(), b"old launcher").unwrap();
        let staged = stage(&paths, version, b"new launcher").unwrap();
        Sandbox {
            _dir: dir,
            paths,
            staged,
        }
    }

    #[derive(Default)]
    struct FakeSystem {
        waited: RefCell<Vec<u32>>,
        started: RefCell<Vec<(PathBuf, Vec<OsString>)>>,
        parent_stuck: bool,
        entry: Option<std::sync::Arc<FakeEntry>>,
    }

    #[derive(Default)]
    struct FakeEntry {
        values: Mutex<Option<Vec<(String, crate::platform::registry::Value)>>>,
        fail_write: bool,
    }

    impl EntryStore for std::sync::Arc<FakeEntry> {
        fn read(&self) -> io::Result<Option<Vec<(String, crate::platform::registry::Value)>>> {
            Ok(self.values.lock().unwrap().clone())
        }
        fn write(&self, values: &[(String, crate::platform::registry::Value)]) -> io::Result<()> {
            if self.fail_write {
                return Err(io::Error::other("registry write refused"));
            }
            *self.values.lock().unwrap() = Some(values.to_vec());
            Ok(())
        }
        fn delete(&self) -> io::Result<()> {
            unreachable!()
        }
    }

    impl ReplaceSystem for FakeSystem {
        fn wait_for_exit(&self, pid: u32, _timeout: Duration) -> io::Result<()> {
            self.waited.borrow_mut().push(pid);
            if self.parent_stuck {
                Err(io::Error::new(io::ErrorKind::TimedOut, "still running"))
            } else {
                Ok(())
            }
        }
        fn start_launcher(&self, exe: &Path, args: &[OsString], _dir: &Path) -> io::Result<()> {
            self.started
                .borrow_mut()
                .push((exe.to_path_buf(), args.to_vec()));
            Ok(())
        }
        fn entry(&self, _paths: &AppPaths) -> Option<Box<dyn EntryStore>> {
            self.entry
                .clone()
                .map(|entry| Box::new(entry) as Box<dyn EntryStore>)
        }
    }

    fn args(sandbox: &Sandbox) -> ReplaceArgs {
        ReplaceArgs {
            parent_pid: 4242,
            data_dir: sandbox.paths.override_root().map(Path::to_path_buf),
        }
    }

    #[test]
    fn the_staged_copy_replaces_the_installed_launcher_and_starts_it() {
        let sandbox = staged_sandbox(running_version());
        let entry = std::sync::Arc::new(FakeEntry {
            values: Mutex::new(Some(vec![
                (
                    "DisplayName".into(),
                    crate::platform::registry::Value::String("Generals Online".into()),
                ),
                (
                    "DisplayVersion".into(),
                    crate::platform::registry::Value::String("1.0.0".into()),
                ),
            ])),
            fail_write: false,
        });
        let system = FakeSystem {
            entry: Some(entry.clone()),
            ..FakeSystem::default()
        };
        let code = replace(&args(&sandbox), &sandbox.paths, &sandbox.staged, &system);
        assert_eq!(code, 0);
        // It waited for the old launcher before touching anything.
        assert_eq!(*system.waited.borrow(), [4242]);
        assert_eq!(
            fs::read(sandbox.paths.installed_exe()).unwrap(),
            b"new launcher"
        );
        assert!(!sandbox.paths.replaced_exe().exists());
        let values = entry.values.lock().unwrap().clone().unwrap();
        assert!(values.contains(&(
            "DisplayVersion".into(),
            crate::platform::registry::Value::String(running_version().short())
        )));
        assert!(values.iter().any(|(name, _)| name == "DisplayName"));
        // The installed launcher starts again, in the same sandbox.
        assert_eq!(
            *system.started.borrow(),
            [(
                sandbox.paths.installed_exe(),
                os(&[
                    "--data-dir",
                    &sandbox.paths.override_root().unwrap().to_string_lossy()
                ])
            )]
        );
        // The next start learns it worked, once.
        assert_eq!(
            take_last_result(&sandbox.paths),
            Some(ReplaceResult {
                version: running_version().short(),
                ok: true,
                message: None
            })
        );
        assert_eq!(take_last_result(&sandbox.paths), None);
    }

    #[test]
    fn a_failed_entry_update_puts_the_old_launcher_back_and_reports_it() {
        let sandbox = staged_sandbox(running_version());
        let system = FakeSystem {
            entry: Some(std::sync::Arc::new(FakeEntry {
                values: Mutex::new(Some(Vec::new())),
                fail_write: true,
            })),
            ..FakeSystem::default()
        };
        assert_eq!(
            replace(&args(&sandbox), &sandbox.paths, &sandbox.staged, &system),
            1
        );
        assert_eq!(
            fs::read(sandbox.paths.installed_exe()).unwrap(),
            b"old launcher"
        );
        assert!(!sandbox.paths.replaced_exe().exists());
        // The old launcher starts and shows the failure.
        assert_eq!(system.started.borrow().len(), 1);
        let result = take_last_result(&sandbox.paths).unwrap();
        assert!(!result.ok);
        assert_eq!(result.version, running_version().short());
        assert!(result.message.unwrap().contains("registry write refused"));
    }

    #[test]
    fn a_copy_an_older_launcher_staged_in_the_updates_folder_replaces_the_launcher() {
        let sandbox = staged_sandbox(running_version());
        let legacy = sandbox
            .paths
            .local_root()
            .join("Updates")
            .join(format!("launcher-{}", running_version().short()))
            .join(installed_exe_name());
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        fs::copy(&sandbox.staged, &legacy).unwrap();
        let system = FakeSystem::default();
        assert_eq!(
            replace(&args(&sandbox), &sandbox.paths, &legacy, &system),
            0
        );
        assert_eq!(
            fs::read(sandbox.paths.installed_exe()).unwrap(),
            b"new launcher"
        );
        assert!(take_last_result(&sandbox.paths).unwrap().ok);
    }

    #[test]
    fn a_copy_outside_its_staging_folder_changes_nothing() {
        let sandbox = staged_sandbox(running_version());
        let elsewhere = sandbox.paths.local_root().join("elsewhere.exe");
        fs::write(&elsewhere, b"new launcher").unwrap();
        let system = FakeSystem::default();
        assert_eq!(
            replace(&args(&sandbox), &sandbox.paths, &elsewhere, &system),
            1
        );
        assert_eq!(
            fs::read(sandbox.paths.installed_exe()).unwrap(),
            b"old launcher"
        );
        assert!(!take_last_result(&sandbox.paths).unwrap().ok);
        // A copy staged for another version than its own is refused the same way.
        let other = staged_sandbox(Version([9, 9, 9, 0]));
        let system = FakeSystem::default();
        assert_eq!(
            replace(&args(&other), &other.paths, &other.staged, &system),
            1
        );
        assert_eq!(
            fs::read(other.paths.installed_exe()).unwrap(),
            b"old launcher"
        );
    }

    #[test]
    fn an_old_launcher_that_does_not_close_stops_the_replacement() {
        let sandbox = staged_sandbox(running_version());
        let system = FakeSystem {
            parent_stuck: true,
            ..FakeSystem::default()
        };
        assert_eq!(
            replace(&args(&sandbox), &sandbox.paths, &sandbox.staged, &system),
            1
        );
        assert_eq!(
            fs::read(sandbox.paths.installed_exe()).unwrap(),
            b"old launcher"
        );
        // Nothing is started next to a launcher that still runs.
        assert!(system.started.borrow().is_empty());
        assert!(!take_last_result(&sandbox.paths).unwrap().ok);
    }

    #[test]
    fn staging_replaces_a_leftover_and_the_next_start_cleans_up() {
        let sandbox = staged_sandbox(running_version());
        // Staging again starts from an empty folder.
        fs::write(sandbox.staged.with_file_name("junk"), b"x").unwrap();
        let again = stage(&sandbox.paths, running_version(), b"newer bytes").unwrap();
        assert_eq!(again, sandbox.staged);
        assert!(!sandbox.staged.with_file_name("junk").exists());
        assert_eq!(fs::read(&again).unwrap(), b"newer bytes");
        let folder = again.parent().unwrap();
        assert_eq!(folder.parent(), Some(sandbox.paths.temp_root().as_path()));
        assert!(
            folder
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("genonline-launcher-"),
            "{again:?}"
        );
        // clean_up leaves other temp content, such as game update staging, in place.
        let other = sandbox.paths.temp_root().join("genonline-240117");
        fs::create_dir_all(&other).unwrap();
        fs::write(sandbox.paths.replaced_exe(), b"replaced").unwrap();
        clean_up(&sandbox.paths);
        assert!(!sandbox.paths.replaced_exe().exists());
        assert!(!again.parent().unwrap().exists());
        assert!(other.exists());
        assert_eq!(
            fs::read(sandbox.paths.installed_exe()).unwrap(),
            b"old launcher"
        );
    }

    #[test]
    fn a_copy_that_never_reports_leaves_the_recorded_failure() {
        let sandbox = staged_sandbox(running_version());
        record_attempt(&sandbox.paths, Version([1, 0, 99, 0]));
        let result = take_last_result(&sandbox.paths).unwrap();
        assert_eq!(result.version, "1.0.99");
        assert!(!result.ok && result.message.is_some());
        // A copy that runs overwrites it with its own result.
        record_attempt(&sandbox.paths, running_version());
        let system = FakeSystem::default();
        assert_eq!(
            replace(&args(&sandbox), &sandbox.paths, &sandbox.staged, &system),
            0
        );
        assert!(take_last_result(&sandbox.paths).unwrap().ok);
    }

    #[test]
    fn the_result_sits_in_run_and_an_old_one_is_read_once() {
        let sandbox = staged_sandbox(running_version());
        record_attempt(&sandbox.paths, running_version());
        assert_eq!(
            result_path(&sandbox.paths),
            sandbox.paths.run_dir().join(RESULT_FILE)
        );
        assert!(take_last_result(&sandbox.paths).is_some());
        let old = crate::updater::prepare::old_updates_dir(sandbox.paths.local_root());
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join(RESULT_FILE), br#"{"version":"1.0.99","ok":true}"#).unwrap();
        clean_up(&sandbox.paths);
        assert_eq!(take_last_result(&sandbox.paths).unwrap().version, "1.0.99");
        assert_eq!(take_last_result(&sandbox.paths), None);
    }

    #[test]
    fn an_unreadable_result_is_dropped() {
        let sandbox = staged_sandbox(running_version());
        fs::create_dir_all(sandbox.paths.run_dir()).unwrap();
        fs::write(result_path(&sandbox.paths), b"not json").unwrap();
        assert_eq!(take_last_result(&sandbox.paths), None);
        assert!(!result_path(&sandbox.paths).exists());
    }
}
