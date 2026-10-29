//! Launcher self-update (porting spec section 5), built on `cargo-packager-updater`.
//!
//! The launcher is installed per user by the NSIS Setup that cargo-packager builds
//! (`installer/`). It updates itself with that same Setup:
//!
//! 1. `SelfUpdateClient::check` asks `cargo-packager-updater` to read the release manifest at
//!    `launcher_updates.source_url` (`installer/package.ps1` writes it, see `installer/README.md`):
//!    `version`, `notes`, `pub_date` and `platforms.windows-x86_64.{url, signature, format: "nsis"}`.
//! 2. `decide` offers the release only when updates are enabled and its version is strictly
//!    greater than the running one (`running_version`, the Cargo package version).
//! 3. On the user's click `SelfUpdateClient::download` fetches Setup into memory and the crate
//!    verifies its minisign signature against `PUBLIC_KEY` (`installer/updater.key.pub`, compiled
//!    in). There is no unsigned path: a missing or wrong signature always fails.
//! 4. `SelfUpdateClient::install` hands the verified bytes to the crate, which writes them to a
//!    temporary file, starts the NSIS Setup passively with `/P /R` (progress window only, no
//!    questions) and exits this process. Setup replaces the files and starts `Launcher.exe` again.
//!    Setup is never started while the game runs (`install_gate`).
//!
//! The crate follows redirects and uses the system proxy for its requests; the Setup URL must
//! still use the manifest's origin (`url_allowed`), and the signature authenticates the bytes.

use crate::config::LauncherUpdates;
use cargo_packager_updater::{
    Config as UpdaterConfig, Update, UpdaterBuilder, WindowsConfig, WindowsUpdateInstallMode,
    semver,
};
use std::{
    fmt, io,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use url::Url;

/// Log area of every self-update message.
pub const AREA: &str = "Launcher update";
/// The updater public key (minisign, base64 as written by `cargo packager signer generate`).
/// The matching private key lives outside the repository (`installer/README.md`).
pub const PUBLIC_KEY: &str = include_str!("../installer/updater.key.pub");
/// Sandbox only: the data directory the relaunched launcher must use (`--data-dir` cannot be
/// passed through Setup, so it travels in the environment). Honoured like `--data-dir`.
pub const RELAUNCH_DATA_DIR_ENV: &str = "GO_LAUNCHER_RELAUNCH_DATA_DIR";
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
    /// The download failed, or the signature of Setup is missing or wrong.
    Download(String),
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
            });
        }
        Url::parse(&settings.source_url).ok().map(|source| Self {
            enabled: settings.enabled,
            source,
            public_key,
            allow_http: false,
        })
    }
}

/// An offered release: the validated version and the crate's `Update` (URL, signature, notes).
#[derive(Clone, Debug)]
pub struct Release {
    pub version: Version,
    pub update: Update,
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

    /// Reads the release manifest and returns the release when it is newer than `running`.
    /// The Setup URL must use the manifest's origin.
    pub fn check(&self, running: Version) -> Result<Option<Release>, SelfUpdateError> {
        let source = &self.config.source;
        if !url_allowed(source, source, self.config.allow_http) {
            return Err(SelfUpdateError::Check(
                "the source must be an https URL without credentials".into(),
            ));
        }
        let config = UpdaterConfig {
            endpoints: vec![source.clone()],
            pubkey: self.config.public_key.clone(),
            windows: Some(WindowsConfig {
                installer_args: None,
                install_mode: Some(WindowsUpdateInstallMode::Passive),
            }),
        };
        let updater = UpdaterBuilder::new(running.to_semver(), config)
            .timeout(CHECK_TIMEOUT)
            .header("User-Agent", USER_AGENT)
            .map_err(|e| SelfUpdateError::Check(e.to_string()))?
            .build()
            .map_err(|e| SelfUpdateError::Check(e.to_string()))?;
        let Some(mut update) = updater
            .check()
            .map_err(|e| SelfUpdateError::Check(e.to_string()))?
        else {
            return Ok(None);
        };
        let version = semver::Version::parse(&update.version)
            .ok()
            .and_then(|v| Version::from_semver(&v))
            .ok_or_else(|| SelfUpdateError::Check("unsupported release version".into()))?;
        if !url_allowed(&update.download_url, source, self.config.allow_http) {
            return Err(SelfUpdateError::Check(
                "the setup URL must use the source's origin without credentials, query or fragment"
                    .into(),
            ));
        }
        // The check used the short timeout; a download needs longer.
        update.timeout = Some(DOWNLOAD_TIMEOUT);
        Ok(Some(Release { version, update }))
    }

    /// Downloads Setup and verifies its signature. `progress(received, total)` runs per chunk
    /// (total 0 when the server sends no length); `downloaded` runs once before the signature
    /// check. The returned bytes are authentic.
    pub fn download(
        &self,
        release: &Release,
        progress: &dyn Fn(u64, u64),
        downloaded: impl FnOnce(),
    ) -> Result<Vec<u8>, SelfUpdateError> {
        let received = AtomicU64::new(0);
        release
            .update
            .download_extended(
                |chunk, total| {
                    let now = received.fetch_add(chunk as u64, Ordering::Relaxed) + chunk as u64;
                    progress(now, total.unwrap_or(0));
                },
                downloaded,
            )
            .map_err(|e| SelfUpdateError::Download(e.to_string()))
    }

    /// Starts the NSIS Setup passively with a relaunch and exits this process; it returns only
    /// when Setup could not be started. `relaunch_data_dir` (a `--data-dir` sandbox) is handed
    /// to the relaunched launcher through `RELAUNCH_DATA_DIR_ENV`.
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
        release
            .update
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
    use crate::testutil::{Reply, Server};
    use base64::Engine;

    /// A throwaway minisign key pair; the signature is made like `cargo packager signer sign`
    /// (both are base64 of the minisign text).
    struct TestKey {
        public: String,
        secret: minisign::SecretKey,
        pk: minisign::PublicKey,
    }

    fn b64(text: &str) -> String {
        base64::engine::general_purpose::STANDARD.encode(text)
    }

    impl TestKey {
        fn generate() -> Self {
            let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
            Self {
                public: b64(&pair.pk.to_box().unwrap().to_string()),
                secret: pair.sk,
                pk: pair.pk,
            }
        }

        fn sign(&self, data: &[u8]) -> String {
            let signature = minisign::sign(
                Some(&self.pk),
                &self.secret,
                io::Cursor::new(data),
                Some("test"),
                Some("signature from a throwaway test key"),
            )
            .unwrap();
            b64(&signature.to_string())
        }
    }

    fn target() -> String {
        cargo_packager_updater::target().expect("a supported test platform")
    }

    fn manifest(version: &str, url: &str, signature: &str) -> String {
        serde_json::json!({
            "version": version,
            "notes": "test",
            "pub_date": "2026-10-29T12:00:00Z",
            "platforms": { target(): { "url": url, "signature": signature, "format": "nsis" } }
        })
        .to_string()
    }

    fn client(server: &Server, key: &TestKey) -> SelfUpdateClient {
        SelfUpdateClient::new(SelfUpdateConfig {
            enabled: true,
            source: Url::parse(&server.url("/launcher/installer-release.json")).unwrap(),
            public_key: key.public.clone(),
            allow_http: true,
        })
    }

    fn serve(server: &Server, version: &str, payload: &[u8], signature: &str) {
        let setup_url = server.url("/launcher/GeneralsOnlineSetup.exe");
        server.route(
            "GET /launcher/installer-release.json",
            Reply::ok(manifest(version, &setup_url, signature)),
        );
        server.route("GET /launcher/GeneralsOnlineSetup.exe", Reply::ok(payload));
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

    #[tokio::test(flavor = "multi_thread")]
    async fn a_signed_release_is_offered_downloaded_and_verified() {
        let key = TestKey::generate();
        let payload = vec![7u8; 100_000];
        let server = Server::start().await;
        serve(&server, "1.0.14", &payload, &key.sign(&payload));
        let client = client(&server, &key);
        let (bytes, progress) = tokio::task::spawn_blocking(move || {
            let release = client
                .check(Version([1, 0, 13, 0]))
                .unwrap()
                .expect("a newer release");
            assert_eq!(release.version, Version([1, 0, 14, 0]));
            assert_eq!(release.update.body.as_deref(), Some("test"));
            let last = std::sync::Mutex::new((0, 0));
            let finished = std::sync::atomic::AtomicBool::new(false);
            let bytes = client
                .download(
                    &release,
                    &|received, total| *last.lock().unwrap() = (received, total),
                    || finished.store(true, Ordering::Relaxed),
                )
                .unwrap();
            assert!(finished.load(Ordering::Relaxed));
            (bytes, *last.lock().unwrap())
        })
        .await
        .unwrap();
        assert_eq!(bytes, payload);
        assert_eq!(progress, (100_000, 100_000));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_equal_or_older_release_is_not_offered() {
        let key = TestKey::generate();
        let payload = b"setup".to_vec();
        let server = Server::start().await;
        serve(&server, "1.0.13", &payload, &key.sign(&payload));
        let client = client(&server, &key);
        let offered = tokio::task::spawn_blocking(move || client.check(Version([1, 0, 13, 0])))
            .await
            .unwrap()
            .unwrap();
        assert!(offered.is_none());
    }

    /// Downloads the release served by `serve` and returns the error text.
    async fn rejected_download(
        key_for_client: &TestKey,
        signature: &str,
        payload: &[u8],
    ) -> String {
        let server = Server::start().await;
        serve(&server, "1.0.14", payload, signature);
        let client = client(&server, key_for_client);
        tokio::task::spawn_blocking(move || {
            let release = client.check(Version([1, 0, 13, 0])).unwrap().unwrap();
            client.download(&release, &|_, _| {}, || {}).unwrap_err()
        })
        .await
        .unwrap()
        .to_string()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_bad_signature_is_rejected() {
        let key = TestKey::generate();
        let payload = b"the real setup".to_vec();
        // Signed with the right key, but the served bytes were tampered with.
        let signature = key.sign(&payload);
        let error = rejected_download(&key, &signature, b"a tampered setup").await;
        assert!(error.contains("download failed"), "{error}");
        // Signed by a different key than the one the client trusts.
        let other = TestKey::generate();
        let error = rejected_download(&key, &other.sign(&payload), &payload).await;
        assert!(error.contains("download failed"), "{error}");
        // Not a signature at all.
        let error = rejected_download(&key, "AAAA", &payload).await;
        assert!(error.contains("download failed"), "{error}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_setup_url_on_another_origin_is_refused() {
        let key = TestKey::generate();
        let server = Server::start().await;
        server.route(
            "GET /launcher/installer-release.json",
            Reply::ok(manifest(
                "1.0.14",
                "http://127.0.0.2:9/GeneralsOnlineSetup.exe",
                &key.sign(b"x"),
            )),
        );
        let client = client(&server, &key);
        let error = tokio::task::spawn_blocking(move || client.check(Version([1, 0, 13, 0])))
            .await
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("origin"), "{error}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn http_errors_and_garbage_manifests_fail_the_check() {
        let key = TestKey::generate();
        let server = Server::start().await;
        let client = client(&server, &key);
        let c = client.config().clone();
        let first = tokio::task::spawn_blocking({
            let c = SelfUpdateClient::new(c.clone());
            move || c.check(Version([1, 0, 13, 0]))
        })
        .await
        .unwrap();
        assert!(first.is_err(), "404 must fail");
        server.route(
            "GET /launcher/installer-release.json",
            Reply::ok("not json"),
        );
        let second = tokio::task::spawn_blocking(move || client.check(Version([1, 0, 13, 0])))
            .await
            .unwrap();
        assert!(second.is_err());
    }
}
