//! HTTP side of the updater: manifest with CDN fallback (spec 4.1), the server version gate
//! (spec 4.2), the patch-notes probe (spec 4.4) and the package download with progress,
//! cancellation and verification (spec 4.5 steps 2 and 3).

use super::{AREA, Cancel, Progress, UpdateError, UpdateManifest};
use crate::{config::UpdaterSettings, fsutil, log};
use reqwest::{Client, header};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;

/// `CreateHttpClient` (`LauncherUpdateService.cs:50-61`).
pub const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) GeneralsOnlineLauncher/1.0";
pub const ACCEPT: &str = "text/html,application/json;q=0.9,*/*;q=0.8";
pub const TIMEOUT: Duration = Duration::from_secs(600);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const CHUNK_HINT: usize = 128 * 1024;

/// Where the manifest, the gate and the package come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sources {
    /// Content bases with a trailing `/`, tried in order (`GetContentBaseUris`).
    pub bases: Vec<Url>,
    /// `server_version_gate.manifest_urls`.
    pub gate_urls: Vec<Url>,
    /// `server_version_gate.crc_property` (`execrc_60`).
    pub crc_property: String,
}

impl Sources {
    pub fn from_settings(settings: &UpdaterSettings) -> Self {
        Self {
            bases: settings.content_base_uris(),
            gate_urls: settings
                .server_version_gate
                .manifest_urls()
                .iter()
                .filter_map(|u| Url::parse(u).ok())
                .collect(),
            crc_property: settings.server_version_gate.crc_property.clone(),
        }
    }

    /// Test and sandbox override: everything is served below one base URL (`<base>manifest.json`,
    /// `<base>VersionManifest`, `<base><package>`). Plain http is accepted here only because the
    /// caller allows the override solely with `--data-dir` (see `main`).
    pub fn single_base(base: &Url, settings: &UpdaterSettings) -> Self {
        let mut base = base.clone();
        if !base.path().ends_with('/') {
            base.set_path(&format!("{}/", base.path()));
        }
        Self {
            gate_urls: base.join("VersionManifest").into_iter().collect(),
            bases: vec![base],
            crc_property: settings.server_version_gate.crc_property.clone(),
        }
    }

    /// `GetAssetUris`: `<each base><file name of download_url>`, the source that served the
    /// manifest first. The host in `download_url` is ignored.
    pub fn asset_urls(&self, manifest: &UpdateManifest, preferred: Option<&Url>) -> Vec<Url> {
        let mut bases = self.bases.clone();
        bases.sort_by_key(|base| Some(base) != preferred);
        bases
            .iter()
            .filter_map(|base| base.join(&manifest.file_name).ok())
            .collect()
    }
}

/// Delays between attempts; shortened in tests.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub manifest_retry: Duration,
    pub download_retry: Duration,
    pub probe_timeout: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            manifest_retry: Duration::from_millis(400),
            download_retry: Duration::from_millis(500),
            probe_timeout: Duration::from_secs(4),
        }
    }
}

/// A loaded manifest, the base that served it and the server gate's approved CRC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestCheck {
    pub manifest: UpdateManifest,
    pub source: Url,
    pub approved_crc: Option<u32>,
}

pub struct UpdateClient {
    http: Client,
    sources: Sources,
    timing: Timing,
}

impl UpdateClient {
    pub fn new(sources: Sources) -> Result<Self, reqwest::Error> {
        let mut headers = header::HeaderMap::new();
        headers.insert(header::ACCEPT, header::HeaderValue::from_static(ACCEPT));
        // Same transport settings as the stats client: rustls with the Windows store, no proxy.
        let http = Client::builder()
            .no_proxy()
            .timeout(TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            .tcp_nodelay(true)
            .user_agent(USER_AGENT)
            .default_headers(headers)
            .build()?;
        Ok(Self {
            http,
            sources,
            timing: Timing::default(),
        })
    }

    pub fn with_timing(mut self, timing: Timing) -> Self {
        self.timing = timing;
        self
    }

    pub fn sources(&self) -> &Sources {
        &self.sources
    }

    async fn get_bytes(&self, url: &Url) -> Result<Vec<u8>, String> {
        let response = self
            .http
            .get(url.clone())
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|e| e.to_string())?;
        response
            .bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| e.to_string())
    }

    /// `GetManifestAsync`: each base in order, two attempts with 400 ms between them; the first
    /// valid manifest wins and its base is remembered. Then the server gate is loaded.
    pub async fn fetch_manifest(&self) -> Result<ManifestCheck, UpdateError> {
        let mut last_error = String::from("no content source is configured");
        for base in &self.sources.bases {
            let Ok(url) = base.join("manifest.json") else {
                continue;
            };
            for attempt in 0..2 {
                let result = match self.get_bytes(&url).await {
                    Ok(bytes) => UpdateManifest::parse(&bytes).map_err(|e| e.to_string()),
                    Err(error) => Err(error),
                };
                match result {
                    Ok(manifest) => {
                        log::info(
                            AREA,
                            &format!(
                                "Manifest selected: {}; release {}",
                                base.host_str().unwrap_or_default(),
                                manifest.version
                            ),
                        );
                        let approved_crc = self.server_gate().await;
                        return Ok(ManifestCheck {
                            manifest,
                            source: base.clone(),
                            approved_crc,
                        });
                    }
                    Err(error) => {
                        log::warning(
                            AREA,
                            &format!(
                                "Manifest attempt failed: {}: {error}",
                                base.host_str().unwrap_or_default()
                            ),
                        );
                        last_error = error;
                        if attempt == 0 {
                            tokio::time::sleep(self.timing.manifest_retry).await;
                        }
                    }
                }
            }
        }
        Err(UpdateError::ManifestUnavailable(last_error))
    }

    /// `TryLoadServerVersionGateAsync`: the first `VersionManifest` with a UInt32 `execrc_60`.
    /// Errors are swallowed and the next URL is tried; `None` falls back to identities.
    pub async fn server_gate(&self) -> Option<u32> {
        for url in &self.sources.gate_urls {
            let Ok(bytes) = self.get_bytes(url).await else {
                continue;
            };
            if let Some(crc) = parse_gate(&bytes, &self.sources.crc_property) {
                return Some(crc);
            }
        }
        None
    }

    /// `FindPatchNotesUriAsync`: the first candidate answering 2xx to a GET (headers only, 4 s),
    /// else the first candidate.
    pub async fn find_patch_notes(&self, candidates: &[Url]) -> Option<Url> {
        for candidate in candidates {
            let probe = self.http.get(candidate.clone()).send();
            if let Ok(Ok(response)) = tokio::time::timeout(self.timing.probe_timeout, probe).await
                && response.status().is_success()
            {
                return Some(candidate.clone());
            }
        }
        candidates.first().cloned()
    }

    /// `DownloadArchiveAsync` + `VerifyArchiveAsync`: each asset URL (the manifest's source first),
    /// two attempts with 500 ms between them. The body is streamed into `<destination>.partial`,
    /// which is renamed to `destination` only after the size and SHA-256 match the manifest. A
    /// stale partial file is always discarded first, so an interrupted download never survives.
    pub async fn download(
        &self,
        manifest: &UpdateManifest,
        preferred: Option<&Url>,
        destination: &Path,
        progress: &(dyn Fn(Progress) + Send + Sync),
        cancel: &Cancel,
    ) -> Result<(), UpdateError> {
        let partial = partial_path(destination);
        let mut last_error = String::from("no asset source is configured");
        for url in self.sources.asset_urls(manifest, preferred) {
            for attempt in 0..2 {
                cancel.check()?;
                let _ = fs::remove_file(&partial);
                let _ = fs::remove_file(destination);
                log::info(
                    AREA,
                    &format!(
                        "Downloading package from {}",
                        url.host_str().unwrap_or_default()
                    ),
                );
                let outcome = self
                    .download_once(&url, manifest, &partial, progress, cancel)
                    .await;
                let outcome = match outcome {
                    Ok(()) => {
                        progress(Progress::Verifying);
                        let (expected, file) = (manifest.clone(), partial.clone());
                        tokio::task::spawn_blocking(move || verify_package(&expected, &file))
                            .await
                            .map_err(|e| UpdateError::Io(std::io::Error::other(e)))
                            .and_then(|verified| verified)
                            .and_then(|()| {
                                fs::rename(&partial, destination).map_err(UpdateError::Io)
                            })
                    }
                    Err(error) => Err(error),
                };
                match outcome {
                    Ok(()) => {
                        log::info(AREA, "Package size and SHA-256 verified");
                        return Ok(());
                    }
                    Err(UpdateError::Cancelled) => {
                        let _ = fs::remove_file(&partial);
                        return Err(UpdateError::Cancelled);
                    }
                    Err(error) => {
                        log::warning(
                            AREA,
                            &format!(
                                "Package download failed: {}: {error}",
                                url.host_str().unwrap_or_default()
                            ),
                        );
                        last_error = error.to_string();
                        if attempt == 0 {
                            tokio::select! {
                                () = cancel.cancelled() => {}
                                () = tokio::time::sleep(self.timing.download_retry) => {}
                            }
                        }
                    }
                }
            }
        }
        let _ = fs::remove_file(&partial);
        cancel.check()?;
        Err(UpdateError::Download(last_error))
    }

    async fn download_once(
        &self,
        url: &Url,
        manifest: &UpdateManifest,
        partial: &Path,
        progress: &(dyn Fn(Progress) + Send + Sync),
        cancel: &Cancel,
    ) -> Result<(), UpdateError> {
        let size = manifest.size;
        progress(Progress::Downloading {
            received: 0,
            total: size,
        });
        let request = self.http.get(url.clone()).send();
        let mut response = tokio::select! {
            () = cancel.cancelled() => return Err(UpdateError::Cancelled),
            response = request => response.map_err(|e| UpdateError::Download(e.to_string()))?,
        };
        if !response.status().is_success() {
            return Err(UpdateError::Download(format!("HTTP {}", response.status())));
        }
        if let Some(length) = response.content_length()
            && length != size
        {
            return Err(UpdateError::Verification(
                "The update source reported a size that does not match the manifest".into(),
            ));
        }
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(partial)?;
        let mut received: u64 = 0;
        let mut buffer = Vec::with_capacity(CHUNK_HINT);
        loop {
            let chunk = tokio::select! {
                () = cancel.cancelled() => return Err(UpdateError::Cancelled),
                chunk = response.chunk() => chunk.map_err(|e| UpdateError::Download(e.to_string()))?,
            };
            let Some(chunk) = chunk else { break };
            received += chunk.len() as u64;
            if received > size {
                return Err(UpdateError::Verification(
                    "The downloaded update exceeded the manifest size".into(),
                ));
            }
            buffer.extend_from_slice(&chunk);
            if buffer.len() >= CHUNK_HINT {
                file.write_all(&buffer)?;
                buffer.clear();
            }
            progress(Progress::Downloading {
                received,
                total: size,
            });
        }
        file.write_all(&buffer)?;
        file.sync_all()?;
        Ok(())
    }
}

fn partial_path(destination: &Path) -> PathBuf {
    let mut name = destination.as_os_str().to_owned();
    name.push(".partial");
    PathBuf::from(name)
}

/// `VerifyArchiveAsync`: the file length equals `size` and its SHA-256 equals the manifest's.
pub fn verify_package(manifest: &UpdateManifest, path: &Path) -> Result<(), UpdateError> {
    if fs::metadata(path)?.len() != manifest.size {
        return Err(UpdateError::Verification(
            "The downloaded update size does not match the manifest".into(),
        ));
    }
    let actual = fsutil::sha256_file_hex_upper(path)?;
    if !actual.eq_ignore_ascii_case(&manifest.sha256) {
        return Err(UpdateError::Verification(
            "The downloaded update failed SHA-256 verification".into(),
        ));
    }
    Ok(())
}

/// Reads `property` as an unsigned 32-bit integer (`JsonElement.TryGetUInt32`: a JSON number
/// written as an integer that fits; strings, fractions and exponents do not count).
pub fn parse_gate(body: &[u8], property: &str) -> Option<u32> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let number = value.as_object()?.get(property)?;
    if !number.is_u64() {
        return None;
    }
    u32::try_from(number.as_u64()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        testutil::{Reply, Server},
        updater::testkit::{manifest_json, sha_upper},
    };
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    };

    fn fast(sources: Sources) -> UpdateClient {
        UpdateClient::new(sources).unwrap().with_timing(Timing {
            manifest_retry: Duration::from_millis(5),
            download_retry: Duration::from_millis(5),
            probe_timeout: Duration::from_secs(2),
        })
    }

    fn sources(server: &Server, bases: &[&str]) -> Sources {
        Sources {
            bases: bases
                .iter()
                .map(|b| Url::parse(&server.url(b)).unwrap())
                .collect(),
            gate_urls: vec![
                Url::parse(&server.url("/gate1")).unwrap(),
                Url::parse(&server.url("/gate2")).unwrap(),
            ],
            crc_property: "execrc_60".into(),
        }
    }

    #[test]
    fn gate_values_follow_try_get_uint32() {
        assert_eq!(
            parse_gate(br#"{"execrc_60": 4294967295}"#, "execrc_60"),
            Some(u32::MAX)
        );
        assert_eq!(parse_gate(br#"{"execrc_60": 12}"#, "execrc_60"), Some(12));
        for bad in [
            r#"{"execrc_60": 4294967296}"#,
            r#"{"execrc_60": -1}"#,
            r#"{"execrc_60": "12"}"#,
            r#"{"execrc_60": 1.5}"#,
            r#"{"other": 1}"#,
            "[1]",
            "nope",
        ] {
            assert_eq!(parse_gate(bad.as_bytes(), "execrc_60"), None, "{bad}");
        }
    }

    #[tokio::test]
    async fn manifest_falls_back_to_the_second_source_and_reads_the_gate() {
        let server = Server::start().await;
        server.route("GET /one/manifest.json", Reply::status(500));
        server.route(
            "GET /two/manifest.json",
            Reply::ok(manifest_json(
                "https://elsewhere/GeneralsOnline_portable_240117.zip",
                3,
                &"A".repeat(64),
            )),
        );
        server.route("GET /gate1", Reply::ok("not json"));
        server.route("GET /gate2", Reply::ok(r#"{"execrc_60": 77}"#));
        let client = fast(sources(&server, &["/one/", "/two/"]));
        let check = client.fetch_manifest().await.unwrap();
        assert_eq!(check.source.path(), "/two/");
        assert_eq!(check.approved_crc, Some(77));
        let requests = server.requests();
        // Two attempts on the failing source, then the second source.
        assert_eq!(
            requests
                .iter()
                .filter(|r| *r == "GET /one/manifest.json")
                .count(),
            2
        );
        // The package is preferred from the serving source.
        let urls = client
            .sources()
            .asset_urls(&check.manifest, Some(&check.source));
        assert_eq!(urls[0].path(), "/two/GeneralsOnline_portable_240117.zip");
        assert_eq!(urls[1].path(), "/one/GeneralsOnline_portable_240117.zip");
    }

    #[tokio::test]
    async fn no_valid_manifest_is_an_error() {
        let server = Server::start().await;
        server.route("GET /one/manifest.json", Reply::ok(r#"{"version":"1"}"#));
        let client = fast(sources(&server, &["/one/", "/missing/"]));
        assert!(matches!(
            client.fetch_manifest().await,
            Err(UpdateError::ManifestUnavailable(_))
        ));
        assert_eq!(client.server_gate().await, None);
    }

    #[tokio::test]
    async fn download_verifies_and_falls_back() {
        let server = Server::start().await;
        let body = b"package bytes".to_vec();
        let good = manifest_json("https://x/pkg.zip", body.len() as u64, &sha_upper(&body));
        let manifest = UpdateManifest::parse(good.as_bytes()).unwrap();
        // First source serves corrupted bytes of the right length; second is correct.
        server.route("GET /one/pkg.zip", Reply::ok(b"PACKAGE BYTES".to_vec()));
        server.route("GET /two/pkg.zip", Reply::ok(body.clone()));
        let client = fast(sources(&server, &["/one/", "/two/"]));
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("package.zip");
        let last = Arc::new(AtomicU64::new(0));
        let seen = last.clone();
        client
            .download(
                &manifest,
                None,
                &dest,
                &move |progress| {
                    if let Progress::Downloading { received, total } = progress {
                        assert_eq!(total, 13);
                        seen.store(received, Ordering::SeqCst);
                    }
                },
                &Cancel::new(),
            )
            .await
            .unwrap();
        assert_eq!(fs::read(&dest).unwrap(), body);
        assert_eq!(last.load(Ordering::SeqCst), 13);
        assert!(!partial_path(&dest).exists());
        assert_eq!(
            server
                .requests()
                .iter()
                .filter(|r| *r == "GET /one/pkg.zip")
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn bad_hash_everywhere_leaves_nothing_behind() {
        let server = Server::start().await;
        let manifest = UpdateManifest::parse(
            manifest_json("https://x/pkg.zip", 3, &"B".repeat(64)).as_bytes(),
        )
        .unwrap();
        server.route("GET /one/pkg.zip", Reply::ok(b"abc".to_vec()));
        // Wrong declared length is rejected before the body is stored.
        server.route("GET /two/pkg.zip", Reply::ok(b"abcd".to_vec()));
        let client = fast(sources(&server, &["/one/", "/two/"]));
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("package.zip");
        let error = client
            .download(&manifest, None, &dest, &|_| {}, &Cancel::new())
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Download(_)), "{error}");
        assert!(!dest.exists());
        assert!(!partial_path(&dest).exists());
    }

    #[tokio::test]
    async fn cancelling_stops_the_download() {
        let server = Server::start().await;
        let manifest = UpdateManifest::parse(
            manifest_json("https://x/pkg.zip", 3, &"B".repeat(64)).as_bytes(),
        )
        .unwrap();
        server.route("GET /one/pkg.zip", Reply::ok(b"abc".to_vec()));
        let client = fast(sources(&server, &["/one/"]));
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("package.zip");
        let cancel = Cancel::new();
        let calls = Arc::new(Mutex::new(0));
        let (counter, trigger) = (calls.clone(), cancel.clone());
        let error = client
            .download(
                &manifest,
                None,
                &dest,
                &move |_| {
                    *counter.lock().unwrap() += 1;
                    trigger.cancel();
                },
                &cancel,
            )
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Cancelled));
        assert!(!dest.exists() && !partial_path(&dest).exists());
    }

    #[tokio::test]
    async fn patch_notes_probe_returns_the_first_reachable_page() {
        let server = Server::start().await;
        server.route("GET /b", Reply::ok("notes"));
        let client = fast(sources(&server, &["/one/"]));
        let a = Url::parse(&server.url("/a")).unwrap();
        let b = Url::parse(&server.url("/b")).unwrap();
        assert_eq!(
            client.find_patch_notes(&[a.clone(), b.clone()]).await,
            Some(b)
        );
        // Nothing answers: the first candidate.
        let c = Url::parse(&server.url("/c")).unwrap();
        assert_eq!(client.find_patch_notes(&[a.clone(), c]).await, Some(a));
        assert_eq!(client.find_patch_notes(&[]).await, None);
    }

    /// Read-only: fetches and validates both real manifests and the server gate. Nothing is
    /// downloaded or installed. `cargo test -- --ignored live_update --nocapture`.
    #[tokio::test]
    #[ignore = "reads the real update manifests over the network"]
    async fn live_update_manifests() {
        let settings = UpdaterSettings::load_validated().unwrap();
        let client = UpdateClient::new(Sources::from_settings(&settings)).unwrap();
        for base in &client.sources().bases {
            let url = base.join("manifest.json").unwrap();
            let bytes = client.get_bytes(&url).await.unwrap();
            let raw: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let manifest = UpdateManifest::parse(&bytes).unwrap();
            println!(
                "{url}: version {} · {} bytes · {} · identity {} · raw sha256 {:?}",
                manifest.version,
                manifest.size,
                manifest.file_name,
                manifest.release_identity(&settings),
                raw["sha256"].as_str().map(str::len)
            );
        }
        let check = client.fetch_manifest().await.unwrap();
        println!(
            "selected {} · gate execrc_60 = {:?} · packages {:?}",
            check.source,
            check.approved_crc,
            client
                .sources()
                .asset_urls(&check.manifest, Some(&check.source))
                .iter()
                .map(Url::as_str)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn single_base_override_serves_everything_from_one_place() {
        let settings = UpdaterSettings::load_validated().unwrap();
        let sources =
            Sources::single_base(&Url::parse("http://127.0.0.1:9/cdn").unwrap(), &settings);
        assert_eq!(sources.bases[0].as_str(), "http://127.0.0.1:9/cdn/");
        assert_eq!(
            sources.gate_urls[0].as_str(),
            "http://127.0.0.1:9/cdn/VersionManifest"
        );
    }
}
