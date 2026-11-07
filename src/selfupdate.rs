//! Launcher self-update (porting spec section 5), built on `cargo-packager-updater`'s manifest
//! format and installer start.
//!
//! The launcher is installed per user by the NSIS Setup that cargo-packager builds
//! (`installer/`). It updates itself with that same Setup:
//!
//! 1. `SelfUpdateClient::check` reads the release manifest at `launcher_updates.source_url`
//!    (`installer/package.ps1` writes it, see `installer/README.md`; the format is
//!    cargo-packager-updater's: `version`, `notes`, `pub_date` and
//!    `platforms.<target>.{url, signature, format: "nsis"}`, `windows-i686` for this 32-bit build;
//!    the scripts also publish `windows-x86_64` for older 64-bit installs). The request has no redirects,
//!    a 64 KiB cap and the source's origin rules.
//! 2. `decide` offers the release only when updates are enabled and its version is strictly
//!    greater than the running one (`running_version`, the Cargo package version).
//! 3. On the user's click `SelfUpdateClient::download` fetches Setup (same origin, no redirects,
//!    at most `MAX_SETUP_BYTES`, enforced from Content-Length and while streaming), verifies its
//!    minisign signature against `PUBLIC_KEY` (`installer/updater.key.pub`, compiled in), and
//!    then binds the version to the signed bytes: the PE version resource of Setup (written by
//!    NSIS from the Cargo version) must equal the offered version and be newer than the running
//!    one, so an older but validly signed Setup cannot be passed off as an update. There is no
//!    unsigned path.
//! 4. `SelfUpdateClient::install` hands the verified bytes to `cargo-packager-updater`, which
//!    writes them to a temporary file, starts the NSIS Setup passively with `/P /R` (progress
//!    window only, no questions) and exits this process. Setup replaces the files and starts
//!    `GenOnlineLauncher.exe` again. Setup is never started while the game runs (`install_gate`).

use crate::config::LauncherUpdates;
use cargo_packager_updater::{
    Config as UpdaterConfig, RemoteRelease, Update, UpdateFormat, WindowsConfig,
    WindowsUpdateInstallMode, http::HeaderMap, semver,
};
use reqwest::{blocking::Client, redirect};
use std::{fmt, io, io::Read, path::Path, time::Duration};
use url::Url;

/// Log area of every self-update message.
pub const AREA: &str = "Launcher update";
/// The updater public key (minisign, base64 as written by `cargo packager signer generate`).
/// The matching private key lives outside the repository (`installer/README.md`).
pub const PUBLIC_KEY: &str = include_str!("../installer/updater.key.pub");
/// Sandbox only: the data directory the relaunched launcher must use (`--data-dir` cannot be
/// passed through Setup, so it travels in the environment). Honoured like `--data-dir`.
pub const RELAUNCH_DATA_DIR_ENV: &str = "GO_LAUNCHER_RELAUNCH_DATA_DIR";
/// The release manifest is at most this large.
pub const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
/// A Setup larger than this is refused (the real one is about 12 MB). It is held in memory until
/// its signature is verified, so the cap bounds that too.
pub const MAX_SETUP_BYTES: u64 = 200 * 1024 * 1024;
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const USER_AGENT: &str = crate::updater::client::USER_AGENT;

/// A four-part `major.minor.build.revision` version (each part 0..=65535, as a Windows PE
/// FileVersion). Releases carry three parts; the revision is 0.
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

    /// `major.minor.patch` of a semantic version; pre-release versions are not offered. Build
    /// metadata is ignored.
    pub fn from_semver(version: &semver::Version) -> Option<Self> {
        if !version.pre.is_empty() {
            return None;
        }
        let part = |n: u64| u16::try_from(n).ok();
        Some(Self([
            part(version.major)?,
            part(version.minor)?,
            part(version.patch)?,
            0,
        ]))
    }

    fn to_semver(self) -> semver::Version {
        let [a, b, c, _] = self.0;
        semver::Version::new(a.into(), b.into(), c.into())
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

/// The running launcher's version: the Cargo package version (also stamped into the PE
/// FileVersion by `build.rs` and into Setup by cargo-packager).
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
    /// The signature is missing or wrong, or the signed Setup is not the offered, newer version.
    Verification(String),
    /// "Close Zero Hour before updating the launcher."
    GameRunning,
    /// Setup could not be started.
    Install(String),
    Io(io::Error),
}

impl fmt::Display for SelfUpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Check(detail) => {
                write!(f, "The launcher release could not be checked ({detail})")
            }
            Self::Download(detail) => write!(f, "The launcher setup download failed ({detail})"),
            Self::Verification(detail) => {
                write!(f, "The launcher setup was rejected ({detail})")
            }
            Self::GameRunning => write!(f, "Close Zero Hour before updating the launcher."),
            Self::Install(detail) => {
                write!(f, "The launcher setup could not be started ({detail})")
            }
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
    /// Minisign public key (base64) the Setup signature must verify against.
    pub public_key: String,
    /// Sandbox override only: plain http is accepted.
    pub allow_http: bool,
    /// Largest Setup accepted (`MAX_SETUP_BYTES`; tests use a small value).
    pub max_setup_bytes: u64,
}

impl SelfUpdateConfig {
    /// From `launcher_updates`, or from the sandbox override (`sandbox_source`, honoured by the
    /// caller only together with `--data-dir`), which enables updates and allows plain http.
    /// `None` when the configured source URL does not parse.
    pub fn new(settings: &LauncherUpdates, sandbox_source: Option<&str>) -> Option<Self> {
        let public_key = PUBLIC_KEY.trim().to_owned();
        if let Some(source) = sandbox_source {
            return Url::parse(source).ok().map(|source| Self {
                enabled: true,
                source,
                public_key,
                allow_http: true,
                max_setup_bytes: MAX_SETUP_BYTES,
            });
        }
        Url::parse(&settings.source_url).ok().map(|source| Self {
            enabled: settings.enabled,
            source,
            public_key,
            allow_http: false,
            max_setup_bytes: MAX_SETUP_BYTES,
        })
    }
}

/// An offered release: the validated version and where to get the signed Setup.
#[derive(Clone, Debug)]
pub struct Release {
    pub version: Version,
    pub notes: Option<String>,
    setup_url: Url,
    signature: String,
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

/// The version of a Setup, from the PE version resource NSIS writes (`VIProductVersion`, taken
/// from the Cargo package version): the fixed product version `major.minor.patch.build`.
pub fn setup_version(setup: &[u8]) -> Result<Version, SelfUpdateError> {
    use pelite::PeFile;
    let reject = |detail: &str| SelfUpdateError::Verification(detail.to_owned());
    let file = PeFile::from_bytes(setup).map_err(|_| reject("Setup is not a PE file"))?;
    let resources = file
        .resources()
        .map_err(|_| reject("Setup has no resources"))?;
    let info = resources
        .version_info()
        .map_err(|_| reject("Setup has no version resource"))?;
    let fixed = info
        .fixed()
        .ok_or_else(|| reject("Setup has no fixed version information"))?;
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
        .map_err(|_| reject("the signature does not match the setup"))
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
        Client::builder()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .connect_timeout(Duration::from_secs(30))
            .timeout(timeout)
            .user_agent(USER_AGENT)
            .build()
            .map_err(|e| e.to_string())
    }

    /// Reads at most `limit` bytes of a successful response (a redirect is not successful):
    /// refuses an announced length above the limit and aborts as soon as the stream exceeds it.
    /// `progress` gets `(received, announced length or 0)`.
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

    /// Reads and validates the release manifest and returns the release when it is newer than
    /// `running`. The Setup URL must use the manifest's origin.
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
        let manifest: RemoteRelease =
            serde_json::from_slice(&body).map_err(|e| fail(format!("invalid manifest: {e}")))?;
        let target =
            cargo_packager_updater::target().ok_or_else(|| fail("unsupported platform".into()))?;
        let format = manifest.format(&target).map_err(|e| fail(e.to_string()))?;
        if !matches!(format, UpdateFormat::Nsis) {
            return Err(fail("the release is not an NSIS Setup".into()));
        }
        let version = Version::from_semver(&manifest.version)
            .ok_or_else(|| fail("unsupported release version".into()))?;
        if version <= running {
            return Ok(None);
        }
        let setup_url = manifest
            .download_url(&target)
            .map_err(|e| fail(e.to_string()))?
            .clone();
        if !url_allowed(&setup_url, source, self.config.allow_http) {
            return Err(fail(
                "the setup URL must use the source's origin without credentials, query or fragment"
                    .into(),
            ));
        }
        let signature = manifest
            .signature(&target)
            .map_err(|e| fail(e.to_string()))?
            .clone();
        Ok(Some(Release {
            version,
            notes: manifest.notes,
            setup_url,
            signature,
        }))
    }

    /// Downloads Setup (capped), verifies its minisign signature and binds the offered version to
    /// the signed bytes (see the module docs). `progress(received, total)` runs per chunk (total 0
    /// when the server sends no length); `downloaded` runs once before the signature check.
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
            .get(release.setup_url.clone())
            .header("Accept", "application/octet-stream")
            .send()
            .map_err(|e| fail(e.to_string()))?;
        let bytes =
            Self::read_capped(response, self.config.max_setup_bytes, progress).map_err(fail)?;
        downloaded();
        verify_signature(&bytes, &release.signature, &self.config.public_key)?;
        let embedded = setup_version(&bytes)?;
        if embedded != release.version || embedded <= running {
            return Err(SelfUpdateError::Verification(format!(
                "the signed Setup is version {embedded}, but {} was offered and {running} is running",
                release.version
            )));
        }
        Ok(bytes)
    }

    /// Starts the NSIS Setup passively with a relaunch and exits this process; it returns only
    /// when Setup could not be started. `bytes` must come from `download`. `relaunch_data_dir`
    /// (a `--data-dir` sandbox) is handed to the relaunched launcher through
    /// `RELAUNCH_DATA_DIR_ENV`.
    pub fn install(
        &self,
        release: &Release,
        bytes: Vec<u8>,
        relaunch_data_dir: Option<&Path>,
    ) -> Result<(), SelfUpdateError> {
        if let Some(dir) = relaunch_data_dir {
            // SAFETY: called on a worker thread just before the process exits; on Windows the
            // environment block is accessed through thread-safe system calls.
            unsafe { std::env::set_var(RELAUNCH_DATA_DIR_ENV, dir) };
        }
        let update = Update {
            config: UpdaterConfig {
                endpoints: vec![self.config.source.clone()],
                pubkey: self.config.public_key.clone(),
                windows: Some(WindowsConfig {
                    installer_args: None,
                    install_mode: Some(WindowsUpdateInstallMode::Passive),
                }),
            },
            body: release.notes.clone(),
            current_version: running_version().to_semver().to_string(),
            version: release.version.to_semver().to_string(),
            date: None,
            target: cargo_packager_updater::target().unwrap_or_default(),
            extract_path: std::env::current_exe()?
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default(),
            download_url: release.setup_url.clone(),
            signature: release.signature.clone(),
            timeout: Some(DOWNLOAD_TIMEOUT),
            headers: HeaderMap::new(),
            format: UpdateFormat::Nsis,
        };
        update
            .install(bytes)
            .map_err(|e| SelfUpdateError::Install(e.to_string()))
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
    /// Setup is about to start; the launcher is closing.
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
    use base64::Engine;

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
    fn semver_conversion_rejects_prereleases_and_large_parts() {
        let v = |s: &str| Version::from_semver(&semver::Version::parse(s).unwrap());
        assert_eq!(v("1.0.14"), Some(Version([1, 0, 14, 0])));
        assert_eq!(v("1.0.14+7"), Some(Version([1, 0, 14, 0])));
        assert_eq!(v("1.0.14-beta.1"), None);
        assert_eq!(v("1.0.70000"), None);
        assert_eq!(Version([1, 0, 14, 0]).to_semver().to_string(), "1.0.14");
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
        };
        let config = SelfUpdateConfig::new(&settings, None).unwrap();
        assert!(!config.enabled && !config.allow_http);
        assert_eq!(config.public_key, PUBLIC_KEY.trim());
        assert_eq!(config.max_setup_bytes, MAX_SETUP_BYTES);
        let sandbox = SelfUpdateConfig::new(&settings, Some("http://127.0.0.1:1/r.json")).unwrap();
        assert!(sandbox.enabled && sandbox.allow_http);
        assert_eq!(sandbox.source.as_str(), "http://127.0.0.1:1/r.json");
        assert!(SelfUpdateConfig::new(&settings, Some("not a url")).is_none());
    }

    #[test]
    fn urls_must_share_the_https_origin_without_extras() {
        let origin = Url::parse("https://cdn.example.com/launcher/r.json").unwrap();
        let ok = |u: &str, http: bool| url_allowed(&Url::parse(u).unwrap(), &origin, http);
        assert!(ok("https://cdn.example.com/launcher/Setup.exe", false));
        assert!(!ok("https://evil.example.com/launcher/Setup.exe", false));
        assert!(!ok("http://cdn.example.com/launcher/Setup.exe", false));
        assert!(!ok("https://cdn.example.com/Setup.exe?x=1", false));
        assert!(!ok("https://cdn.example.com/Setup.exe#x", false));
        assert!(!ok("https://user@cdn.example.com/Setup.exe", false));
        let plain = Url::parse("http://127.0.0.1:8080/r.json").unwrap();
        assert!(url_allowed(
            &Url::parse("http://127.0.0.1:8080/Setup.exe").unwrap(),
            &plain,
            true
        ));
        assert!(!url_allowed(&plain, &plain, false));
    }

    #[test]
    fn setup_version_rejects_non_pe_data() {
        assert!(matches!(
            setup_version(b"not an executable"),
            Err(SelfUpdateError::Verification(_))
        ));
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
}
