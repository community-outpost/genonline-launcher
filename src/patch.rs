//! Community Patch version detection with GitHub release resolution (porting spec 6.1).
//!
//! `version::community_patch_status` stays the cheap offline check. For an unknown hash this
//! module lists the upstream releases, downloads each release's
//! `500_900_CommunityPatch_CoreINI.zip`, hashes the archived `.big` and, on a match, remembers the
//! release tag in `community-patch-versions.json`. It also answers "latest available".

use crate::{
    api::USER_AGENT,
    config::{CommunityPatch, UpdaterSettings},
    fsutil, log,
    version::{self, PatchStatus},
};
use serde::Deserialize;
use std::{
    collections::HashSet,
    io::Cursor,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime},
};
use url::Url;

/// Release assets larger than this are not inspected.
const MAXIMUM_ASSET_BYTES: u64 = 128 * 1024 * 1024;
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(120);
const STABILITY_ATTEMPTS: usize = 3;
const STABILITY_DELAY: Duration = Duration::from_millis(250);

/// The status plus the file hash that produced it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchResult {
    pub status: PatchStatus,
    pub sha256: Option<String>,
}

impl PatchResult {
    fn of(status: PatchStatus, sha256: Option<String>) -> Self {
        Self { status, sha256 }
    }

    /// English: the version, or "Missing", "Unrecognized", "Could not verify".
    pub fn display_text(&self) -> String {
        match &self.status {
            PatchStatus::Recognized(version) => version.clone(),
            PatchStatus::Missing => "Missing".to_owned(),
            PatchStatus::Unrecognized => "Unrecognized".to_owned(),
            PatchStatus::VerificationUnavailable => "Could not verify".to_owned(),
        }
    }
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Deserialize)]
struct GitHubAsset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
}

/// Outcome of resolving a hash against the upstream releases.
/// `completed` is false when any release asset could not be inspected, so "no match" is not
/// proof that the hash is unpublished.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseLookup {
    pub version: Option<String>,
    pub completed: bool,
}

impl ReleaseLookup {
    fn incomplete() -> Self {
        Self {
            version: None,
            completed: false,
        }
    }
}

/// Talks to the GitHub releases API. No token is sent (spec 6.1).
pub struct ReleaseClient {
    http: reqwest::Client,
    config: CommunityPatch,
    /// Tests talk to a local http server; production requires https everywhere.
    allow_insecure: bool,
}

impl ReleaseClient {
    pub fn new(config: &CommunityPatch) -> Result<Self, reqwest::Error> {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::ACCEPT,
            reqwest::header::HeaderValue::from_static(
                "application/vnd.github+json, application/json",
            ),
        );
        crate::tls::ensure_provider();
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .default_headers(headers)
            .timeout(LOOKUP_TIMEOUT)
            .build()?;
        Ok(Self {
            http,
            config: config.clone(),
            allow_insecure: false,
        })
    }

    #[cfg(test)]
    fn insecure_for_tests(mut self) -> Self {
        self.allow_insecure = true;
        self
    }

    fn scheme_allowed(&self, url: &Url) -> bool {
        url.scheme() == "https" || (self.allow_insecure && url.scheme() == "http")
    }

    fn api_url(&self) -> Option<Url> {
        Url::parse(&self.config.release_api_url)
            .ok()
            .filter(|url| self.scheme_allowed(url))
    }

    /// One page of releases and the next page's URL (https, same host, from the `Link` header).
    async fn page(&self, url: &Url) -> Result<(Vec<GitHubRelease>, Option<Url>), String> {
        let response = self
            .http
            .get(url.clone())
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|e| e.to_string())?;
        let final_url = response.url().clone();
        let links: Vec<String> = response
            .headers()
            .get_all(reqwest::header::LINK)
            .iter()
            .filter_map(|v| v.to_str().ok().map(str::to_owned))
            .collect();
        let body = response.bytes().await.map_err(|e| e.to_string())?;
        let releases: Vec<GitHubRelease> =
            serde_json::from_slice(&body).map_err(|e| e.to_string())?;
        let next = next_page_uri(&links, &final_url, self.allow_insecure);
        Ok((releases, next))
    }

    fn release_asset<'a>(&self, release: &'a GitHubRelease) -> Option<&'a GitHubAsset> {
        release
            .assets
            .iter()
            .find(|asset| asset.name.eq_ignore_ascii_case(&self.config.asset_name))
    }

    /// The tag of the release whose archived patch file has `local_hash`.
    pub async fn resolve_version(&self, local_hash: &str) -> ReleaseLookup {
        let Some(mut page) = self.api_url() else {
            return ReleaseLookup::incomplete();
        };
        let mut all_inspected = true;
        let mut visited = HashSet::new();
        loop {
            if !visited.insert(page.as_str().to_ascii_lowercase()) {
                break;
            }
            let (releases, next) = match self.page(&page).await {
                Ok(parsed) => parsed,
                Err(error) => {
                    log::warning(
                        "Community patch",
                        &format!("Release lookup failed: {error}"),
                    );
                    return ReleaseLookup::incomplete();
                }
            };
            for release in releases.iter().filter(|r| !r.draft) {
                let Some(asset) = self.release_asset(release) else {
                    continue;
                };
                match self.archived_patch_hash(&asset.browser_download_url).await {
                    Ok(Some(hash)) if hash.eq_ignore_ascii_case(local_hash) => {
                        return ReleaseLookup {
                            version: release.tag_name.clone(),
                            completed: true,
                        };
                    }
                    Ok(Some(_)) => {}
                    Ok(None) | Err(_) => all_inspected = false,
                }
            }
            match next {
                Some(next) => page = next,
                None => break,
            }
        }
        ReleaseLookup {
            version: None,
            completed: all_inspected,
        }
    }

    /// "Latest available": the newest published release that carries the patch asset. GitHub
    /// lists releases newest first, so this is the first match on the first page that has one.
    /// No asset is downloaded.
    pub async fn latest_version(&self) -> Option<String> {
        let mut page = self.api_url()?;
        let mut visited = HashSet::new();
        while visited.insert(page.as_str().to_ascii_lowercase()) {
            let (releases, next) = self.page(&page).await.ok()?;
            let found = releases
                .iter()
                .filter(|r| !r.draft)
                .find(|r| self.release_asset(r).is_some())
                .and_then(|r| r.tag_name.clone())
                .filter(|tag| !tag.trim().is_empty());
            if found.is_some() {
                return found;
            }
            page = next?;
        }
        None
    }

    /// Downloads the whole asset into memory (at most 128 MiB), finds the archive entry by file
    /// name and returns its bytes. `Ok(None)` means "not inspectable" (https only, too large,
    /// entry missing).
    async fn archived_patch_bytes(&self, download_url: &str) -> Result<Option<Vec<u8>>, String> {
        let Some(url) = Url::parse(download_url)
            .ok()
            .filter(|u| self.scheme_allowed(u))
        else {
            return Ok(None);
        };
        let mut response = self
            .http
            .get(url)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|e| e.to_string())?;
        if response
            .content_length()
            .is_some_and(|n| n > MAXIMUM_ASSET_BYTES)
        {
            return Ok(None);
        }
        let mut buffer: Vec<u8> = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
            buffer.extend_from_slice(&chunk);
            if buffer.len() as u64 > MAXIMUM_ASSET_BYTES {
                return Ok(None);
            }
        }
        let entry = self.config.archive_entry.clone();
        tokio::task::spawn_blocking(move || archive_entry_bytes(buffer, &entry))
            .await
            .map_err(|e| e.to_string())?
    }

    async fn archived_patch_hash(&self, download_url: &str) -> Result<Option<String>, String> {
        Ok(self
            .archived_patch_bytes(download_url)
            .await?
            .map(|bytes| fsutil::sha256_hex_upper(&bytes)))
    }

    /// The patch file of the release tagged `version`, or `None` when the lookup or the download
    /// fails. The caller verifies the hash.
    pub async fn download_patch(&self, version: &str) -> Option<Vec<u8>> {
        let mut page = self.api_url()?;
        let mut visited = HashSet::new();
        while visited.insert(page.as_str().to_ascii_lowercase()) {
            let (releases, next) = self.page(&page).await.ok()?;
            let asset = releases
                .iter()
                .filter(|r| !r.draft && r.tag_name.as_deref() == Some(version))
                .find_map(|r| self.release_asset(r));
            if let Some(asset) = asset {
                return self
                    .archived_patch_bytes(&asset.browser_download_url)
                    .await
                    .ok()?;
            }
            page = next?;
        }
        None
    }
}

/// The bytes of the first archive entry whose file name is `entry_name` (case-insensitive).
fn archive_entry_bytes(archive: Vec<u8>, entry_name: &str) -> Result<Option<Vec<u8>>, String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(archive)).map_err(|e| e.to_string())?;
    for index in 0..zip.len() {
        let mut file = zip.by_index(index).map_err(|e| e.to_string())?;
        let name = file.name().map_or_else(
            |_| String::from_utf8_lossy(file.name_raw()).into_owned(),
            |n| n.into_owned(),
        );
        if !fsutil::file_name_of(&name).eq_ignore_ascii_case(entry_name) {
            continue;
        }
        let mut bytes = Vec::new();
        std::io::copy(&mut file, &mut bytes).map_err(|e| e.to_string())?;
        return Ok(Some(bytes));
    }
    Ok(None)
}

/// The `rel="next"` target of the `Link` header, accepted only for https and
/// the same host as the page that was requested.
pub fn next_page_uri(link_values: &[String], requested: &Url, allow_http: bool) -> Option<Url> {
    for part in link_values.join(",").split(',') {
        let sections: Vec<&str> = part.split(';').map(str::trim).collect();
        if sections.len() < 2
            || !sections[1..]
                .iter()
                .any(|s| s.eq_ignore_ascii_case("rel=\"next\""))
        {
            continue;
        }
        let target = sections[0];
        if target.len() > 2 && target.starts_with('<') && target.ends_with('>') {
            let candidate = Url::parse(&target[1..target.len() - 1]).ok();
            if let Some(next) = candidate
                && (next.scheme() == "https" || (allow_http && next.scheme() == "http"))
                && next
                    .host_str()
                    .zip(requested.host_str())
                    .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
            {
                return Some(next);
            }
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    length: u64,
    modified: Option<SystemTime>,
}

fn stamp(path: &Path) -> std::io::Result<Stamp> {
    let metadata = std::fs::metadata(path)?;
    Ok(Stamp {
        length: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

/// Hashes the file and re-checks its stamp; up to three attempts 250 ms
/// apart, then an error because the file is still being written.
fn stable_sha256(path: &Path) -> std::io::Result<String> {
    for attempt in 0..STABILITY_ATTEMPTS {
        let before = stamp(path)?;
        let hash = fsutil::sha256_file_hex_upper(path)?;
        if before == stamp(path)? {
            return Ok(hash);
        }
        if attempt + 1 < STABILITY_ATTEMPTS {
            std::thread::sleep(STABILITY_DELAY);
        }
    }
    Err(std::io::Error::other(
        "The Community Patch file is still being changed",
    ))
}

#[derive(Default)]
struct Cache {
    generation: u64,
    stamp: Option<Stamp>,
    result: Option<PatchResult>,
}

/// The patch service: local hashing, the version cache file and GitHub resolution.
pub struct PatchDetector {
    settings: UpdaterSettings,
    patch_file: PathBuf,
    cache_path: PathBuf,
    client: Option<ReleaseClient>,
    gate: tokio::sync::Mutex<()>,
    cache: Mutex<Cache>,
}

impl PatchDetector {
    /// `documents_data` is the Documents data directory the patch file lives below.
    pub fn new(
        settings: &UpdaterSettings,
        documents_data: &Path,
        cache_path: PathBuf,
        client: Option<ReleaseClient>,
    ) -> Self {
        let patch_file = fsutil::resolve_below(documents_data, &settings.community_patch.file)
            .unwrap_or_else(|_| documents_data.join(&settings.community_patch.file));
        Self {
            settings: settings.clone(),
            patch_file,
            cache_path,
            client,
            gate: tokio::sync::Mutex::new(()),
            cache: Mutex::new(Cache::default()),
        }
    }

    pub fn patch_file(&self) -> &Path {
        &self.patch_file
    }

    /// Forgets the last result (the file changed on disk).
    pub fn invalidate(&self) {
        let mut cache = self.lock_cache();
        cache.generation += 1;
        cache.stamp = None;
        cache.result = None;
    }

    fn lock_cache(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The release page for a recognised version.
    pub fn release_page(&self, status: &PatchStatus) -> Option<String> {
        match status {
            PatchStatus::Recognized(version) if !version.trim().is_empty() => {
                self.settings.community_patch_release_page(version)
            }
            _ => None,
        }
    }

    /// The newest published release that carries the patch, if the lookup works.
    pub async fn latest_available(&self) -> Option<String> {
        self.client.as_ref()?.latest_version().await
    }

    /// A missing file is `Missing`; an unreadable or still-changing file and
    /// a failed lookup are `VerificationUnavailable` (not cached, so the next call retries).
    pub async fn detect(&self) -> PatchResult {
        if !self.patch_file.is_file() {
            return PatchResult::of(PatchStatus::Missing, None);
        }
        let _guard = self.gate.lock().await;
        let Ok(current) = stamp(&self.patch_file) else {
            return PatchResult::of(PatchStatus::VerificationUnavailable, None);
        };
        let generation = {
            let cache = self.lock_cache();
            if cache.stamp == Some(current)
                && let Some(result) = &cache.result
            {
                return result.clone();
            }
            cache.generation
        };
        let path = self.patch_file.clone();
        let hash = match tokio::task::spawn_blocking(move || stable_sha256(&path)).await {
            Ok(Ok(hash)) => hash,
            Ok(Err(error)) => {
                log::warning(
                    "Community patch",
                    &format!("Could not hash the patch: {error}"),
                );
                return PatchResult::of(PatchStatus::VerificationUnavailable, None);
            }
            Err(_) => return PatchResult::of(PatchStatus::VerificationUnavailable, None),
        };
        let mut known = version::known_patch_hashes(&self.settings, &self.cache_path);
        if let Some(found) = known.get(&hash) {
            let result = PatchResult::of(PatchStatus::Recognized(found.clone()), Some(hash));
            self.remember(current, generation, &result);
            return result;
        }
        let lookup = match &self.client {
            Some(client) => client.resolve_version(&hash).await,
            None => ReleaseLookup::incomplete(),
        };
        if let Some(found) = lookup.version.filter(|v| !v.trim().is_empty()) {
            known.insert(hash.clone(), found.clone());
            self.save_known(&known);
            let result = PatchResult::of(PatchStatus::Recognized(found), Some(hash));
            self.remember(current, generation, &result);
            return result;
        }
        if lookup.completed {
            let result = PatchResult::of(PatchStatus::Unrecognized, Some(hash));
            self.remember(current, generation, &result);
            result
        } else {
            // A transient failure must be retried on the next refresh.
            PatchResult::of(PatchStatus::VerificationUnavailable, Some(hash))
        }
    }

    fn remember(&self, original: Stamp, generation: u64, result: &PatchResult) {
        let mut cache = self.lock_cache();
        if cache.generation == generation && stamp(&self.patch_file).ok() == Some(original) {
            cache.stamp = Some(original);
            cache.result = Some(result.clone());
        }
    }

    /// Saves the merged map atomically. Failure only costs the cache.
    fn save_known(&self, known: &std::collections::BTreeMap<String, String>) {
        let Ok(json) = serde_json::to_string_pretty(known) else {
            return;
        };
        if let Err(error) = fsutil::atomic_write(&self.cache_path, json.as_bytes()) {
            log::warning(
                "Community patch",
                &format!("Could not save the version cache: {error}"),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Reply, Server, zip_bytes};
    use std::fs;

    const ENTRY: &str = "500_900_CommunityPatch_CoreINI.big";
    const ASSET: &str = "500_900_CommunityPatch_CoreINI.zip";

    fn settings() -> UpdaterSettings {
        UpdaterSettings::load_validated().unwrap()
    }

    fn write_patch(docs: &Path, contents: &[u8]) {
        let path = docs.join("GeneralsOnlineGameData").join(ENTRY);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn release_json(entries: &[(&str, bool, Option<String>)]) -> String {
        let releases: Vec<String> = entries
            .iter()
            .map(|(tag, draft, url)| {
                let assets = match url {
                    Some(url) => {
                        format!(r#"[{{"name":"{ASSET}","browser_download_url":"{url}"}}]"#)
                    }
                    None => "[]".to_owned(),
                };
                format!(r#"{{"tag_name":"{tag}","draft":{draft},"assets":{assets}}}"#)
            })
            .collect();
        format!("[{}]", releases.join(","))
    }

    fn client_for(server: &Server, path: &str) -> ReleaseClient {
        let mut config = settings().community_patch;
        config.release_api_url = server.url(path);
        ReleaseClient::new(&config).unwrap().insecure_for_tests()
    }

    fn detector(docs: &Path, client: Option<ReleaseClient>) -> (PatchDetector, PathBuf) {
        let cache = docs.join("versions.json");
        (
            PatchDetector::new(&settings(), docs, cache.clone(), client),
            cache,
        )
    }

    #[tokio::test]
    async fn known_hash_needs_no_network_and_missing_file_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let (detector, _) = detector(dir.path(), None);
        assert_eq!(detector.detect().await.status, PatchStatus::Missing);
        write_patch(dir.path(), b"build A");
        let hash = fsutil::sha256_hex_upper(b"build A");
        fs::write(
            dir.path().join("versions.json"),
            format!("{{\"{hash}\":\"7.7.7\"}}"),
        )
        .unwrap();
        let result = detector.detect().await;
        assert_eq!(result.status, PatchStatus::Recognized("7.7.7".into()));
        assert_eq!(result.sha256.as_deref(), Some(hash.as_str()));
        assert_eq!(result.display_text(), "7.7.7");
    }

    #[tokio::test]
    async fn unknown_hash_is_resolved_from_releases_and_cached() {
        let server = Server::start().await;
        let good = zip_bytes(&[
            ("docs/readme.txt", b"x"),
            ("bundle/500_900_COMMUNITYPATCH_COREINI.big", b"build B"),
        ]);
        let other = zip_bytes(&[(ENTRY, b"build Z")]);
        server.route(
            "GET /releases",
            Reply::ok(release_json(&[
                ("draft-tag", true, Some(server.url("/a/draft.zip"))),
                ("no-asset", false, None),
                ("v2", false, Some(server.url("/a/v2.zip"))),
                ("v1", false, Some(server.url("/a/v1.zip"))),
            ])),
        );
        server.route("GET /a/v2.zip", Reply::ok(other));
        server.route("GET /a/v1.zip", Reply::ok(good));
        let dir = tempfile::tempdir().unwrap();
        write_patch(dir.path(), b"build B");
        let (detector, cache) = detector(dir.path(), Some(client_for(&server, "/releases")));
        let result = detector.detect().await;
        assert_eq!(result.status, PatchStatus::Recognized("v1".into()));
        // The draft release is never downloaded.
        assert!(!server.requests().iter().any(|r| r.contains("draft")));
        let saved: std::collections::BTreeMap<String, String> =
            serde_json::from_slice(&fs::read(&cache).unwrap()).unwrap();
        assert_eq!(saved[&fsutil::sha256_hex_upper(b"build B")], "v1");
        assert!(saved.len() > 1, "the embedded hashes are saved with it");
        // The second call is served from the stamp cache without any request.
        let hits = server.requests().len();
        assert_eq!(detector.detect().await.status, result.status);
        assert_eq!(server.requests().len(), hits);
        // Invalidation recomputes (now from the persisted cache, still no network).
        detector.invalidate();
        assert_eq!(detector.detect().await.status, result.status);
        assert_eq!(server.requests().len(), hits);
    }

    #[tokio::test]
    async fn download_patch_returns_the_entry_of_the_tagged_release() {
        let server = Server::start().await;
        server.route(
            "GET /releases",
            Reply::ok(release_json(&[
                ("v2", false, Some(server.url("/a/v2.zip"))),
                ("v1", false, Some(server.url("/a/v1.zip"))),
            ])),
        );
        server.route(
            "GET /a/v2.zip",
            Reply::ok(zip_bytes(&[(ENTRY, b"build 2")])),
        );
        server.route(
            "GET /a/v1.zip",
            Reply::ok(zip_bytes(&[(ENTRY, b"build 1")])),
        );
        let client = client_for(&server, "/releases");
        assert_eq!(client.download_patch("v1").await.unwrap(), b"build 1");
        assert_eq!(client.download_patch("v9").await, None);
    }

    #[tokio::test]
    async fn complete_lookup_without_match_is_unrecognized_and_cached() {
        let server = Server::start().await;
        server.route(
            "GET /releases",
            Reply::ok(release_json(&[(
                "v1",
                false,
                Some(server.url("/a/v1.zip")),
            )])),
        );
        server.route("GET /a/v1.zip", Reply::ok(zip_bytes(&[(ENTRY, b"other")])));
        let dir = tempfile::tempdir().unwrap();
        write_patch(dir.path(), b"modified by the user");
        let (detector, _) = detector(dir.path(), Some(client_for(&server, "/releases")));
        let result = detector.detect().await;
        assert_eq!(result.status, PatchStatus::Unrecognized);
        assert!(result.status.requires_repair());
        let hits = server.requests().len();
        detector.detect().await;
        assert_eq!(server.requests().len(), hits, "Unrecognized is cached");
    }

    #[tokio::test]
    async fn failed_assets_or_pages_are_not_cached_so_they_retry() {
        let server = Server::start().await;
        server.route(
            "GET /releases",
            Reply::ok(release_json(&[(
                "v1",
                false,
                Some(server.url("/a/missing.zip")),
            )])),
        );
        let dir = tempfile::tempdir().unwrap();
        write_patch(dir.path(), b"mystery");
        let (detector, cache) = detector(dir.path(), Some(client_for(&server, "/releases")));
        let result = detector.detect().await;
        assert_eq!(result.status, PatchStatus::VerificationUnavailable);
        assert!(result.sha256.is_some());
        assert!(!cache.exists());
        let hits = server.requests().len();
        detector.detect().await;
        assert!(server.requests().len() > hits, "the lookup is retried");

        // A server error on the release list is also "could not verify".
        let broken = Server::start().await;
        broken.route("GET /releases", Reply::status(500));
        let (detector, _) = detector_with(dir.path(), client_for(&broken, "/releases"));
        assert_eq!(
            detector.detect().await.status,
            PatchStatus::VerificationUnavailable
        );
        // Without a client (https required, none configured) nothing is looked up.
        let (offline, _) = self::detector(dir.path(), None);
        assert_eq!(
            offline.detect().await.status,
            PatchStatus::VerificationUnavailable
        );
    }

    fn detector_with(docs: &Path, client: ReleaseClient) -> (PatchDetector, PathBuf) {
        detector(docs, Some(client))
    }

    #[tokio::test]
    async fn production_client_refuses_plain_http() {
        let server = Server::start().await;
        server.route("GET /releases", Reply::ok("[]"));
        let mut config = settings().community_patch;
        config.release_api_url = server.url("/releases");
        let client = ReleaseClient::new(&config).unwrap();
        let lookup = client.resolve_version("AA").await;
        assert_eq!(lookup, ReleaseLookup::incomplete());
        assert_eq!(client.latest_version().await, None);
        assert!(server.requests().is_empty());
    }

    #[tokio::test]
    async fn pagination_follows_the_next_link() {
        let server = Server::start().await;
        server.route(
            "GET /p1",
            Reply::ok(release_json(&[("new", false, None)])).header(
                "Link",
                &format!(
                    "<{}>; rel=\"next\", <{}>; rel=\"last\"",
                    server.url("/p2"),
                    server.url("/p2")
                ),
            ),
        );
        server.route(
            "GET /p2",
            Reply::ok(release_json(&[(
                "old",
                false,
                Some(server.url("/a/old.zip")),
            )])),
        );
        server.route(
            "GET /a/old.zip",
            Reply::ok(zip_bytes(&[(ENTRY, b"old build")])),
        );
        let client = client_for(&server, "/p1");
        let wanted = fsutil::sha256_hex_upper(b"old build");
        let lookup = client.resolve_version(&wanted).await;
        assert_eq!(lookup.version.as_deref(), Some("old"));
        // "Latest" follows the pages until a release has the asset.
        assert_eq!(client.latest_version().await.as_deref(), Some("old"));
    }

    #[tokio::test]
    async fn pagination_loops_are_broken() {
        let server = Server::start().await;
        server.route(
            "GET /p1",
            Reply::ok("[]").header("Link", &format!("<{}>; rel=\"next\"", server.url("/p1"))),
        );
        let lookup = client_for(&server, "/p1").resolve_version("AA").await;
        assert_eq!(
            lookup,
            ReleaseLookup {
                version: None,
                completed: true
            }
        );
        assert_eq!(server.requests().len(), 1);
    }

    #[test]
    fn next_link_must_be_https_and_same_host() {
        let page = Url::parse("https://api.github.com/repos/x/y/releases?per_page=20").unwrap();
        let ok =
            vec!["<https://api.github.com/repos/x/y/releases?page=2>; rel=\"next\"".to_owned()];
        assert_eq!(
            next_page_uri(&ok, &page, false).unwrap().as_str(),
            "https://api.github.com/repos/x/y/releases?page=2"
        );
        let other_host = vec!["<https://evil.example/r?page=2>; rel=\"next\"".to_owned()];
        assert_eq!(next_page_uri(&other_host, &page, false), None);
        let plain = vec!["<http://api.github.com/r?page=2>; rel=\"next\"".to_owned()];
        assert_eq!(next_page_uri(&plain, &page, false), None);
        let last_only = vec!["<https://api.github.com/r?page=9>; rel=\"last\"".to_owned()];
        assert_eq!(next_page_uri(&last_only, &page, false), None);
    }

    #[tokio::test]
    async fn latest_skips_drafts_and_releases_without_the_asset() {
        let server = Server::start().await;
        server.route(
            "GET /releases",
            Reply::ok(release_json(&[
                ("draft", true, Some(server.url("/a.zip"))),
                ("no-asset", false, None),
                ("current", false, Some(server.url("/a.zip"))),
                ("older", false, Some(server.url("/b.zip"))),
            ])),
        );
        assert_eq!(
            client_for(&server, "/releases")
                .latest_version()
                .await
                .as_deref(),
            Some("current")
        );
        // No download happened for "latest".
        assert_eq!(server.requests(), vec!["GET /releases".to_owned()]);
    }

    #[test]
    fn release_page_only_for_recognised_versions() {
        let dir = tempfile::tempdir().unwrap();
        let (detector, _) = detector(dir.path(), None);
        let page = detector
            .release_page(&PatchStatus::Recognized("v1.2 beta".into()))
            .unwrap();
        assert!(page.starts_with("https://"));
        assert!(page.contains("v1.2%20beta"), "{page}");
        assert_eq!(detector.release_page(&PatchStatus::Missing), None);
        assert_eq!(
            detector.release_page(&PatchStatus::VerificationUnavailable),
            None
        );
    }

    #[test]
    fn oversized_or_entryless_archives_are_not_inspectable() {
        let none = zip_bytes(&[("other.txt", b"x")]);
        assert_eq!(archive_entry_bytes(none, ENTRY).unwrap(), None);
        assert!(archive_entry_bytes(b"not a zip".to_vec(), ENTRY).is_err());
    }

    #[tokio::test]
    #[ignore = "contacts the real GitHub API"]
    async fn live_latest_release() {
        let client = ReleaseClient::new(&settings().community_patch).unwrap();
        let latest = client.latest_version().await;
        println!("latest Community Patch release: {latest:?}");
        assert!(latest.is_some());
    }
}
