//! HTTP side of the updater: manifest with CDN fallback (spec 4.1), the server version gate
//! (spec 4.2), the patch-notes probe (spec 4.4) and the package download with progress,
//! cancellation and verification (spec 4.5 steps 2 and 3).

use super::{AREA, Cancel, Progress, UpdateError, UpdateManifest};
use crate::{config::UpdaterSettings, fsutil, log};
use reqwest::{Client, header};
use serde::{Deserialize, Serialize};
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
/// Time limits (audit M3, M4). There is no whole-request limit on a package download: it may take
/// as long as it keeps receiving data.
///
/// The update check (manifest plus gate) is bounded by [`UpdateClient::check_budget`]:
/// every manifest source gets at most `SOURCE_BUDGET` for both of its attempts (a source that
/// times out gets no second attempt; one attempt is at most `REQUEST_TIMEOUT`, which includes the
/// `CONNECT_TIMEOUT`), then the gate gets at most `GATE_BUDGET`. With the two configured CDNs the
/// worst failover path is 2 x 10 s (both CDNs blackholed) + 5 s (the gate) = 25 s, and the check
/// budget adds `CHECK_MARGIN`: 2 x 10 + 5 + 5 = 30 s.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(6);
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
pub const SOURCE_BUDGET: Duration = Duration::from_secs(10);
pub const GATE_BUDGET: Duration = Duration::from_secs(5);
pub const CHECK_MARGIN: Duration = Duration::from_secs(5);
/// No byte of a package download for this long interrupts the attempt; the next one resumes it.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(20);
const CHUNK_HINT: usize = 128 * 1024;
/// Interrupted attempts that made progress and are continued without using up an attempt.
const MAX_RESUMES: u32 = 8;
/// The record next to a partial download.
const PARTIAL_RECORD_LIMIT: u64 = 4 * 1024;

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

/// Delays between attempts and the time limits; shortened in tests.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub manifest_retry: Duration,
    pub download_retry: Duration,
    pub probe_timeout: Duration,
    /// One manifest or gate request, connect to the last byte.
    pub request_timeout: Duration,
    /// Both attempts on one manifest source together.
    pub source_budget: Duration,
    /// Every gate URL together.
    pub gate_budget: Duration,
    /// A package download that receives nothing for this long is interrupted (and resumed).
    pub idle_timeout: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            manifest_retry: Duration::from_millis(400),
            download_retry: Duration::from_millis(500),
            probe_timeout: Duration::from_secs(4),
            request_timeout: REQUEST_TIMEOUT,
            source_budget: SOURCE_BUDGET,
            gate_budget: GATE_BUDGET,
            idle_timeout: IDLE_TIMEOUT,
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
        crate::tls::ensure_provider();
        let http = Client::builder()
            .no_proxy()
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(IDLE_TIMEOUT)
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

    /// The longest the update check ([`Self::fetch_manifest`]) may take: every manifest source's
    /// budget, the gate's and a margin (30 s with the two configured CDNs, see [`SOURCE_BUDGET`]).
    pub fn check_budget(&self) -> Duration {
        let sources = u32::try_from(self.sources.bases.len().max(1)).unwrap_or(u32::MAX);
        self.timing.source_budget.saturating_mul(sources) + self.timing.gate_budget + CHECK_MARGIN
    }

    /// A small GET (manifest, gate) limited to `request_timeout` as a whole. The error says
    /// whether the limit ran out.
    async fn get_small(&self, url: &Url) -> Result<Vec<u8>, (String, bool)> {
        let failed = |e: reqwest::Error| (e.to_string(), e.is_timeout());
        let response = self
            .http
            .get(url.clone())
            .timeout(self.timing.request_timeout)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(failed)?;
        response.bytes().await.map(|b| b.to_vec()).map_err(failed)
    }

    async fn get_bytes(&self, url: &Url) -> Result<Vec<u8>, String> {
        self.get_small(url).await.map_err(|(error, _)| error)
    }

    /// One manifest source: two attempts with 400 ms between them, all within `source_budget`.
    /// A source that does not answer in time gets no second attempt.
    async fn manifest_from(&self, base: &Url, url: &Url) -> Result<UpdateManifest, String> {
        let attempts = async {
            let mut last_error = String::new();
            for attempt in 0..2 {
                let result = match self.get_small(url).await {
                    Ok(bytes) => UpdateManifest::parse(&bytes).map_err(|e| (e.to_string(), false)),
                    Err(error) => Err(error),
                };
                match result {
                    Ok(manifest) => return Ok(manifest),
                    Err((error, timed_out)) => {
                        log::warning(
                            AREA,
                            &format!(
                                "Manifest attempt failed: {}: {error}",
                                base.host_str().unwrap_or_default()
                            ),
                        );
                        last_error = error;
                        if timed_out {
                            break;
                        }
                        if attempt == 0 {
                            tokio::time::sleep(self.timing.manifest_retry).await;
                        }
                    }
                }
            }
            Err(last_error)
        };
        tokio::time::timeout(self.timing.source_budget, attempts)
            .await
            .unwrap_or_else(|_| {
                let error = format!(
                    "no answer within {} ms",
                    self.timing.source_budget.as_millis()
                );
                log::warning(
                    AREA,
                    &format!(
                        "Manifest source gave up: {}: {error}",
                        base.host_str().unwrap_or_default()
                    ),
                );
                Err(error)
            })
    }

    /// `GetManifestAsync`: each base in order ([`Self::manifest_from`]); the first valid manifest
    /// wins and its base is remembered. Then the server gate is loaded within its own budget: a
    /// gate that fails or times out keeps the manifest (no approved CRC, as when the API is
    /// unreachable).
    pub async fn fetch_manifest(&self) -> Result<ManifestCheck, UpdateError> {
        let mut last_error = String::from("no content source is configured");
        for base in &self.sources.bases {
            let Ok(url) = base.join("manifest.json") else {
                continue;
            };
            match self.manifest_from(base, &url).await {
                Ok(manifest) => {
                    log::info(
                        AREA,
                        &format!(
                            "Manifest selected: {}; release {}",
                            base.host_str().unwrap_or_default(),
                            manifest.version
                        ),
                    );
                    let approved_crc = match tokio::time::timeout(
                        self.timing.gate_budget,
                        self.server_gate(),
                    )
                    .await
                    {
                        Ok(crc) => crc,
                        Err(_) => {
                            log::warning(
                                AREA,
                                "The server version gate did not answer in time; using the manifest alone",
                            );
                            None
                        }
                    };
                    return Ok(ManifestCheck {
                        manifest,
                        source: base.clone(),
                        approved_crc,
                    });
                }
                Err(error) => last_error = error,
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

    /// [`Self::download_via`] with the partial file `<destination>.partial`.
    pub async fn download(
        &self,
        manifest: &UpdateManifest,
        preferred: Option<&Url>,
        destination: &Path,
        progress: &(dyn Fn(Progress) + Send + Sync),
        cancel: &Cancel,
    ) -> Result<(), UpdateError> {
        let partial = partial_path(destination);
        self.download_via(manifest, preferred, destination, &partial, progress, cancel)
            .await
    }

    /// `DownloadArchiveAsync` + `VerifyArchiveAsync`: each asset URL (the manifest's source first),
    /// two attempts with 500 ms between them. The body is streamed into `partial`, which is
    /// renamed to `destination` only after the size and SHA-256 match the manifest.
    ///
    /// Resume (audit M4): `partial` has a record (`<partial>.json`) naming the release's SHA-256,
    /// size and asset hosts. A partial file whose record matches is continued with an HTTP
    /// `Range` request; anything else is discarded and the download starts from zero. An attempt
    /// that was interrupted after receiving data is continued without using up an attempt (at
    /// most `MAX_RESUMES` times). A resumed file is verified exactly like a fresh one; when it
    /// fails, it is deleted and downloaded once more from zero. A partial file stays after a
    /// network failure, so the next try resumes it; a verification failure, a full disk or a
    /// cancel removes it.
    pub async fn download_via(
        &self,
        manifest: &UpdateManifest,
        preferred: Option<&Url>,
        destination: &Path,
        partial: &Path,
        progress: &(dyn Fn(Progress) + Send + Sync),
        cancel: &Cancel,
    ) -> Result<(), UpdateError> {
        let urls = self.sources.asset_urls(manifest, preferred);
        let record = PartialRecord::new(manifest, &urls);
        let mut last_error = String::from("no asset source is configured");
        let mut resumes_left = MAX_RESUMES;
        let mut fresh_retry_left = true;
        for url in &urls {
            let mut attempt = 0;
            while attempt < 2 {
                // A cancel during a retry wait removes the partial too, like one mid-body.
                if cancel.is_cancelled() {
                    discard_partial(partial);
                    return Err(UpdateError::Cancelled);
                }
                let _ = fs::remove_file(destination);
                let offset = record.resume_offset(partial)?;
                log::info(
                    AREA,
                    &if offset > 0 {
                        format!(
                            "Resuming the package download from {} at byte {offset}",
                            url.host_str().unwrap_or_default()
                        )
                    } else {
                        format!(
                            "Downloading package from {}",
                            url.host_str().unwrap_or_default()
                        )
                    },
                );
                let outcome = self
                    .download_once(url, manifest, partial, offset, progress, cancel)
                    .await;
                let outcome = match outcome {
                    Ok(()) => {
                        progress(Progress::Verifying);
                        let (expected, file) = (manifest.clone(), partial.to_path_buf());
                        tokio::task::spawn_blocking(move || verify_package(&expected, &file))
                            .await
                            .map_err(|e| UpdateError::Io(std::io::Error::other(e)))
                            .and_then(|verified| verified)
                            .and_then(|()| fs::rename(partial, destination).map_err(Into::into))
                    }
                    Err(error) => Err(error),
                };
                match outcome {
                    Ok(()) => {
                        let _ = fs::remove_file(record_path(partial));
                        log::info(AREA, "Package size and SHA-256 verified");
                        return Ok(());
                    }
                    Err(UpdateError::Cancelled) => {
                        discard_partial(partial);
                        return Err(UpdateError::Cancelled);
                    }
                    Err(error @ UpdateError::DiskFull(_)) => {
                        discard_partial(partial);
                        return Err(error);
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
                        let network = matches!(error, UpdateError::Download(_));
                        let now = partial_len(partial);
                        if !network {
                            discard_partial(partial);
                            if offset > 0 && fresh_retry_left {
                                // A resumed file that does not verify: once more from zero.
                                fresh_retry_left = false;
                                continue;
                            }
                        } else if now > offset && resumes_left > 0 {
                            // Interrupted after making progress: continue it.
                            resumes_left -= 1;
                            wait(self.timing.download_retry, cancel).await;
                            continue;
                        }
                        if attempt == 0 {
                            wait(self.timing.download_retry, cancel).await;
                        }
                        attempt += 1;
                    }
                }
            }
        }
        if cancel.is_cancelled() {
            discard_partial(partial);
            return Err(UpdateError::Cancelled);
        }
        Err(UpdateError::Download(last_error))
    }

    /// One request: from zero (`offset` 0) or from `offset` with `Range`. A `200` reply to a
    /// `Range` request is the whole file again, written from zero. A `206` must say exactly
    /// `bytes <offset>-<size-1>/<size>`; anything else is a verification error (the caller then
    /// starts from zero). Every chunk must arrive within `idle_timeout`.
    async fn download_once(
        &self,
        url: &Url,
        manifest: &UpdateManifest,
        partial: &Path,
        offset: u64,
        progress: &(dyn Fn(Progress) + Send + Sync),
        cancel: &Cancel,
    ) -> Result<(), UpdateError> {
        let size = manifest.size;
        progress(Progress::Downloading {
            received: offset,
            total: size,
        });
        if offset == size {
            // A complete partial file from an earlier try: only the verification is left.
            return Ok(());
        }
        let idle = self.timing.idle_timeout;
        let stalled =
            || UpdateError::Download(format!("no data received for {} ms", idle.as_millis()));
        let mut request = self.http.get(url.clone());
        if offset > 0 {
            request = request.header(header::RANGE, format!("bytes={offset}-"));
        }
        let send = tokio::time::timeout(idle, request.send());
        let mut response = tokio::select! {
            () = cancel.cancelled() => return Err(UpdateError::Cancelled),
            response = send => response
                .map_err(|_| stalled())?
                .map_err(|e| UpdateError::Download(e.to_string()))?,
        };
        let status = response.status();
        let start = if offset > 0 && status == reqwest::StatusCode::PARTIAL_CONTENT {
            let range = response
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range);
            if range != Some((offset, size - 1, size)) {
                return Err(UpdateError::Verification(
                    "The update source answered the resume request with another range".into(),
                ));
            }
            offset
        } else if status.is_success() && status != reqwest::StatusCode::PARTIAL_CONTENT {
            if offset > 0 {
                log::info(
                    AREA,
                    "The update source does not resume downloads; starting from zero",
                );
            }
            0
        } else if offset > 0
            && (status.is_client_error() || status == reqwest::StatusCode::NOT_IMPLEMENTED)
        {
            // The source refuses the resume request itself (416, 403 from a firewall, 501):
            // the caller discards the partial file and starts from zero, as for a mismatching
            // range. Retrying the same Range would fail the same way on every try.
            return Err(UpdateError::Verification(format!(
                "The update source refused to resume the download (HTTP {status})"
            )));
        } else {
            return Err(UpdateError::Download(format!("HTTP {status}")));
        };
        if let Some(length) = response.content_length()
            && length != size - start
        {
            return Err(UpdateError::Verification(
                "The update source reported a size that does not match the manifest".into(),
            ));
        }
        let mut file = if start == 0 {
            let _ = fs::remove_file(partial);
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(partial)?
        } else {
            fs::OpenOptions::new().append(true).open(partial)?
        };
        let mut received = start;
        let mut buffer = Vec::with_capacity(CHUNK_HINT);
        loop {
            let chunk = tokio::select! {
                () = cancel.cancelled() => return Err(UpdateError::Cancelled),
                chunk = tokio::time::timeout(idle, response.chunk()) => chunk,
            };
            let chunk = match chunk {
                Ok(Ok(Some(chunk))) => chunk,
                Ok(Ok(None)) => break,
                failed => {
                    // Keep what arrived, so the next attempt resumes after it.
                    file.write_all(&buffer)?;
                    file.sync_all()?;
                    return Err(match failed {
                        Ok(Err(e)) => UpdateError::Download(e.to_string()),
                        _ => stalled(),
                    });
                }
            };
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

/// Waits `delay` unless cancelled first.
async fn wait(delay: Duration, cancel: &Cancel) {
    tokio::select! {
        () = cancel.cancelled() => {}
        () = tokio::time::sleep(delay) => {}
    }
}

/// `bytes <first>-<last>/<total>`.
pub(crate) fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let rest = value.trim().strip_prefix("bytes ")?;
    let (span, total) = rest.split_once('/')?;
    let (first, last) = span.split_once('-')?;
    Some((
        first.trim().parse().ok()?,
        last.trim().parse().ok()?,
        total.trim().parse().ok()?,
    ))
}

/// What a partial download belongs to: the release's SHA-256 (upper case) and size and the
/// hosts it may come from (sorted `host:port`).
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PartialRecord {
    sha256: String,
    size: u64,
    hosts: Vec<String>,
}

impl PartialRecord {
    fn new(manifest: &UpdateManifest, urls: &[Url]) -> Self {
        let mut hosts: Vec<String> = urls
            .iter()
            .map(|u| {
                format!(
                    "{}:{}",
                    u.host_str().unwrap_or_default().to_ascii_lowercase(),
                    u.port_or_known_default().unwrap_or_default()
                )
            })
            .collect();
        hosts.sort();
        hosts.dedup();
        Self {
            sha256: manifest.sha256.to_ascii_uppercase(),
            size: manifest.size,
            hosts,
        }
    }

    /// Where to continue `partial`: its length when its record is this one, the file is a plain
    /// file and not longer than the release. Otherwise it is discarded, this record is written
    /// and the download starts from zero.
    fn resume_offset(&self, partial: &Path) -> Result<u64, UpdateError> {
        let usable = (|| {
            let metadata = fs::symlink_metadata(partial).ok()?;
            if !metadata.is_file() || fsutil::is_reparse_point(partial).ok()? {
                return None;
            }
            let bytes = fsutil::read_limited(&record_path(partial), PARTIAL_RECORD_LIMIT).ok()?;
            let stored: Self = serde_json::from_slice(&bytes).ok()?;
            (stored == *self && metadata.len() <= self.size).then_some(metadata.len())
        })();
        if let Some(length) = usable {
            return Ok(length);
        }
        discard_partial(partial);
        let record = serde_json::to_vec(self).map_err(std::io::Error::other)?;
        fsutil::atomic_write(&record_path(partial), &record)?;
        Ok(0)
    }
}

fn partial_path(destination: &Path) -> PathBuf {
    let mut name = destination.as_os_str().to_owned();
    name.push(".partial");
    PathBuf::from(name)
}

/// `<partial>.json`: the [`PartialRecord`] of `partial`.
fn record_path(partial: &Path) -> PathBuf {
    let mut name = partial.as_os_str().to_owned();
    name.push(".json");
    PathBuf::from(name)
}

fn partial_len(partial: &Path) -> u64 {
    fs::metadata(partial).map_or(0, |m| m.len())
}

/// Removes a partial download and its record.
pub fn discard_partial(partial: &Path) {
    let _ = fs::remove_file(partial);
    let _ = fs::remove_file(record_path(partial));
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
    u32::try_from(value.as_object()?.get(property)?.as_u64()?).ok()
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
            ..Timing::default()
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
