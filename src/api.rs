//! Stats and network selection (`GameApiConnectionService`, porting spec section 8).
//!
//! `StatsClient::get_stats` tries every configured endpoint in order and, per endpoint, every
//! supported HTTP version from newest to oldest with an exact version policy. The first success
//! is cached and tried first next time; a failure of the cached connection clears it and runs a
//! full probe. The winning protocol and endpoint are persisted to `settings.json`
//! (`network.http_version`, `network.use_alternative_endpoint`) because the game consumes them.
//!
//! Deviation: HTTP/3 (setting 4) and HTTP/1.0 (setting 1) are not attempted, see
//! `docs/PORT_STATUS.md`.

use crate::{config::UpdaterSettings, settings::json::GameSettingsFile};
use reqwest::{Client, StatusCode, Version};
use serde::Deserialize;
use std::{
    path::Path,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use url::Url;

pub const USER_AGENT: &str = "GeneralsOnlineLauncher/1.0";
/// Per-request timeout (headers and body).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(4);
/// TCP connect timeout (`SocketsHttpHandler.ConnectTimeout`).
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
/// Pause before every endpoint after the first.
pub const ENDPOINT_DELAY: Duration = Duration::from_millis(750);

const BUILT_IN_ENDPOINTS: [&str; 2] = [
    "https://api.playgenerals.online/env/prod/contract/1/Monitoring/BasicStats",
    "https://api-ru.playgenerals.online/env/prod/contract/1/Monitoring/BasicStats",
];

/// The `BasicStats` response. Unknown fields are ignored and missing counters are zero, like
/// `System.Text.Json` on the C# record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct BasicStats {
    pub players: i32,
    pub lobbies: i32,
}

impl BasicStats {
    /// A `null` or non-object body is an error ("The statistics response was empty").
    pub fn parse(body: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(body)
    }
}

/// The protocols this port can negotiate, newest first. The numbers are the persisted
/// `network.http_version` values (4 = HTTP/3 and 1 = HTTP/1.0 are not implemented).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpProtocol {
    Http2,
    Http11,
}

pub const PROTOCOLS: [HttpProtocol; 2] = [HttpProtocol::Http2, HttpProtocol::Http11];

impl HttpProtocol {
    pub fn setting(self) -> i32 {
        match self {
            Self::Http2 => 3,
            Self::Http11 => 2,
        }
    }

    /// `Version.ToString(2)`.
    pub fn version_label(self) -> &'static str {
        match self {
            Self::Http2 => "2.0",
            Self::Http11 => "1.1",
        }
    }

    fn http_version(self) -> Version {
        match self {
            Self::Http2 => Version::HTTP_2,
            Self::Http11 => Version::HTTP_11,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Candidate {
    endpoint: Url,
    protocol: HttpProtocol,
    alternative: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatsResult {
    pub stats: BasicStats,
    pub endpoint: Url,
    pub protocol: HttpProtocol,
    pub uses_alternative_endpoint: bool,
    pub latency_ms: u32,
}

impl StatsResult {
    /// The persisted `network.http_version`.
    pub fn http_version_setting(&self) -> i32 {
        self.protocol.setting()
    }

    /// `HTTP/<ver> · primary|alternate`.
    pub fn protocol_label(&self) -> String {
        format!(
            "HTTP/{} · {}",
            self.protocol.version_label(),
            if self.uses_alternative_endpoint {
                "alternate"
            } else {
                "primary"
            }
        )
    }
}

#[derive(Debug)]
pub enum ApiError {
    /// Transport failure (DNS, connect, TLS, protocol, timeout).
    Transport(String),
    Status(StatusCode),
    /// The body is not the expected JSON object.
    Body(String),
    /// The server answered with another HTTP version than the one requested.
    WrongVersion {
        requested: HttpProtocol,
        got: String,
    },
    /// Every endpoint and protocol was tried.
    NoEndpoint(Option<Box<ApiError>>),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(message) => write!(f, "{message}"),
            Self::Status(status) => write!(f, "The service answered {status}"),
            Self::Body(message) => write!(f, "The statistics response is invalid: {message}"),
            Self::WrongVersion { requested, got } => write!(
                f,
                "Requested HTTP/{} but the server used {got}",
                requested.version_label()
            ),
            Self::NoEndpoint(last) => {
                write!(
                    f,
                    "No Generals Online service endpoint accepted a supported HTTP version"
                )?;
                if let Some(last) = last {
                    write!(f, " (last error: {last})")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for ApiError {}

/// The stats URLs from the embedded configuration: https only, case-insensitively deduplicated,
/// in order. The built-in pair is used when none qualifies.
pub fn configured_endpoints(settings: &UpdaterSettings) -> Vec<Url> {
    let mut endpoints: Vec<Url> = Vec::new();
    for raw in &settings.service_endpoints.stats_urls {
        let Ok(url) = Url::parse(raw) else { continue };
        if url.scheme() != "https" {
            continue;
        }
        if endpoints
            .iter()
            .all(|e| !e.as_str().eq_ignore_ascii_case(url.as_str()))
        {
            endpoints.push(url);
        }
    }
    if endpoints.is_empty() {
        endpoints = BUILT_IN_ENDPOINTS
            .iter()
            .filter_map(|u| Url::parse(u).ok())
            .collect();
    }
    endpoints
}

fn build_client(protocol: HttpProtocol) -> Result<Client, reqwest::Error> {
    // `UseProxy=false`, 4 s connect timeout, NoDelay. hyper-util's connector resolves all
    // addresses and races IPv6/IPv4 (RFC 8305).
    let builder = Client::builder()
        .no_proxy()
        .connect_timeout(CONNECT_TIMEOUT)
        .tcp_nodelay(true)
        .user_agent(USER_AGENT);
    match protocol {
        HttpProtocol::Http2 => builder.http2_prior_knowledge(),
        HttpProtocol::Http11 => builder.http1_only(),
    }
    .build()
}

/// Shared by the whole launcher, like the static C# service.
pub struct StatsClient {
    endpoints: Vec<Url>,
    endpoint_delay: Duration,
    request_timeout: Duration,
    h2: Client,
    h1: Client,
    /// Serialises probes (`SelectionLock`) and holds the cached connection.
    cached: Mutex<Option<Candidate>>,
}

impl StatsClient {
    pub fn new(endpoints: Vec<Url>) -> Result<Self, reqwest::Error> {
        Ok(Self {
            endpoints,
            endpoint_delay: ENDPOINT_DELAY,
            request_timeout: REQUEST_TIMEOUT,
            h2: build_client(HttpProtocol::Http2)?,
            h1: build_client(HttpProtocol::Http11)?,
            cached: Mutex::new(None),
        })
    }

    pub fn from_settings(settings: &UpdaterSettings) -> Result<Self, reqwest::Error> {
        Self::new(configured_endpoints(settings))
    }

    /// Shorter timings for tests against a local server.
    pub fn with_timings(mut self, endpoint_delay: Duration, request_timeout: Duration) -> Self {
        self.endpoint_delay = endpoint_delay;
        self.request_timeout = request_timeout;
        self
    }

    /// `forceProbe` skips the cached connection (used by diagnostics).
    pub async fn get_stats(&self, force_probe: bool) -> Result<StatsResult, ApiError> {
        let mut cached = self.cached.lock().await;
        if !force_probe && let Some(candidate) = cached.clone() {
            match self.request(&candidate).await {
                Ok(result) => return Ok(result),
                Err(_) => *cached = None,
            }
        }
        let mut last_error = None;
        for (index, endpoint) in self.endpoints.iter().enumerate() {
            if index > 0 {
                tokio::time::sleep(self.endpoint_delay).await;
            }
            for protocol in PROTOCOLS {
                let candidate = Candidate {
                    endpoint: endpoint.clone(),
                    protocol,
                    alternative: index > 0,
                };
                match self.request(&candidate).await {
                    Ok(result) => {
                        *cached = Some(candidate);
                        return Ok(result);
                    }
                    Err(error) => last_error = Some(Box::new(error)),
                }
            }
        }
        Err(ApiError::NoEndpoint(last_error))
    }

    /// The cached selection, for "Apply all" saves (`ApplyCachedSelection`).
    pub async fn cached_selection(&self) -> Option<(i32, bool)> {
        self.cached
            .lock()
            .await
            .as_ref()
            .map(|c| (c.protocol.setting(), c.alternative))
    }

    async fn request(&self, candidate: &Candidate) -> Result<StatsResult, ApiError> {
        let client = match candidate.protocol {
            HttpProtocol::Http2 => &self.h2,
            HttpProtocol::Http11 => &self.h1,
        };
        let started = Instant::now();
        let transport = |e: reqwest::Error| {
            if e.is_timeout() {
                ApiError::Transport(format!(
                    "{} did not respond over HTTP/{}",
                    candidate.endpoint.host_str().unwrap_or("the service"),
                    candidate.protocol.version_label()
                ))
            } else {
                ApiError::Transport(e.to_string())
            }
        };
        let response = client
            .get(candidate.endpoint.clone())
            .version(candidate.protocol.http_version())
            .timeout(self.request_timeout)
            .send()
            .await
            .map_err(transport)?;
        if response.version() != candidate.protocol.http_version() {
            return Err(ApiError::WrongVersion {
                requested: candidate.protocol,
                got: format!("{:?}", response.version()),
            });
        }
        if !response.status().is_success() {
            return Err(ApiError::Status(response.status()));
        }
        let body = response.bytes().await.map_err(transport)?;
        let stats = BasicStats::parse(&body).map_err(|e| ApiError::Body(e.to_string()))?;
        Ok(StatsResult {
            stats,
            endpoint: candidate.endpoint.clone(),
            protocol: candidate.protocol,
            uses_alternative_endpoint: candidate.alternative,
            latency_ms: u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX),
        })
    }
}

/// `PersistNetworkSelection`: writes the two `network` values when they differ. Unknown fields
/// in `settings.json` survive. Callers log and ignore the error.
pub fn persist_selection(
    settings_path: &Path,
    result: &StatsResult,
) -> Result<(), crate::settings::json::SettingsError> {
    let current = GameSettingsFile::load_or_default(settings_path)?;
    if current.network.http_version == result.http_version_setting()
        && current.network.use_alternative_endpoint == result.uses_alternative_endpoint
    {
        return Ok(());
    }
    GameSettingsFile::update(settings_path, |settings| {
        settings.network.http_version = result.http_version_setting();
        settings.network.use_alternative_endpoint = result.uses_alternative_endpoint;
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        net::SocketAddr,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    /// A throwaway HTTP/1.1 server. `status` and `body` are fixed; `hang` never answers.
    struct Mock {
        addr: SocketAddr,
        hits: Arc<AtomicUsize>,
        status: Arc<AtomicUsize>,
    }

    impl Mock {
        async fn start(status: u16, body: &'static str, hang: bool) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let hits = Arc::new(AtomicUsize::new(0));
            let status = Arc::new(AtomicUsize::new(usize::from(status)));
            let (h, s) = (hits.clone(), status.clone());
            tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        return;
                    };
                    let (h, s) = (h.clone(), s.clone());
                    tokio::spawn(async move {
                        let mut buffer = Vec::new();
                        let mut chunk = [0u8; 1024];
                        while !buffer.windows(4).any(|w| w == b"\r\n\r\n") {
                            match socket.read(&mut chunk).await {
                                Ok(0) | Err(_) => return,
                                Ok(n) => buffer.extend_from_slice(&chunk[..n]),
                            }
                        }
                        if hang {
                            tokio::time::sleep(Duration::from_secs(30)).await;
                            return;
                        }
                        // The HTTP/2 connection preface is not an HTTP/1.1 request.
                        if !buffer.starts_with(b"GET ") {
                            let _ = socket
                                .write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n")
                                .await;
                            return;
                        }
                        h.fetch_add(1, Ordering::SeqCst);
                        let code = s.load(Ordering::SeqCst);
                        let reply = format!(
                            "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = socket.write_all(reply.as_bytes()).await;
                        let _ = socket.shutdown().await;
                    });
                }
            });
            Self { addr, hits, status }
        }

        fn url(&self) -> Url {
            Url::parse(&format!("http://{}/BasicStats", self.addr)).unwrap()
        }

        fn hits(&self) -> usize {
            self.hits.load(Ordering::SeqCst)
        }
    }

    fn client(endpoints: Vec<Url>) -> StatsClient {
        StatsClient::new(endpoints)
            .unwrap()
            .with_timings(Duration::from_millis(10), Duration::from_millis(600))
    }

    const OK_BODY: &str = r#"{"players":412,"lobbies":34,"extra":{"a":1}}"#;

    #[test]
    fn parses_counters_and_ignores_extra_fields() {
        let stats = BasicStats::parse(br#"{"players":1234,"lobbies":7,"version":"x"}"#).unwrap();
        assert_eq!(
            stats,
            BasicStats {
                players: 1234,
                lobbies: 7
            }
        );
        assert_eq!(BasicStats::parse(b"{}").unwrap(), BasicStats::default());
        assert!(BasicStats::parse(b"null").is_err());
        assert!(BasicStats::parse(b"<html>").is_err());
        assert!(BasicStats::parse(br#"{"players":"many"}"#).is_err());
    }

    #[test]
    fn endpoints_are_https_deduplicated_and_fall_back() {
        let mut settings = UpdaterSettings::load().unwrap();
        settings.service_endpoints.stats_urls = vec![
            "http://insecure.example/stats".into(),
            "https://a.example/Stats".into(),
            "https://A.EXAMPLE/stats".into(),
            "not a url".into(),
            "https://b.example/stats".into(),
        ];
        let urls: Vec<_> = configured_endpoints(&settings)
            .iter()
            .map(|u| u.host_str().unwrap().to_owned())
            .collect();
        assert_eq!(urls, ["a.example", "b.example"]);
        settings.service_endpoints.stats_urls = vec!["ftp://x/".into()];
        let fallback = configured_endpoints(&settings);
        assert_eq!(fallback.len(), 2);
        assert_eq!(fallback[0].host_str(), Some("api.playgenerals.online"));
        assert_eq!(
            UpdaterSettings::load()
                .unwrap()
                .service_endpoints
                .stats_urls
                .len(),
            2
        );
    }

    #[test]
    fn labels_and_settings_follow_the_csharp_contract() {
        let result = StatsResult {
            stats: BasicStats::default(),
            endpoint: Url::parse("https://x/").unwrap(),
            protocol: HttpProtocol::Http2,
            uses_alternative_endpoint: true,
            latency_ms: 5,
        };
        assert_eq!(result.http_version_setting(), 3);
        assert_eq!(result.protocol_label(), "HTTP/2.0 · alternate");
        assert_eq!(HttpProtocol::Http11.setting(), 2);
    }

    #[tokio::test]
    async fn falls_back_from_http2_to_http11_on_one_endpoint() {
        let server = Mock::start(200, OK_BODY, false).await;
        let result = client(vec![server.url()]).get_stats(false).await.unwrap();
        assert_eq!(result.stats.players, 412);
        assert_eq!(result.stats.lobbies, 34);
        assert_eq!(result.http_version_setting(), 2);
        assert!(!result.uses_alternative_endpoint);
        assert_eq!(result.protocol_label(), "HTTP/1.1 · primary");
    }

    #[tokio::test]
    async fn failing_primary_falls_back_to_the_alternate_endpoint() {
        let primary = Mock::start(500, "{}", false).await;
        let alternate = Mock::start(200, OK_BODY, false).await;
        let api = client(vec![primary.url(), alternate.url()]);
        let result = api.get_stats(false).await.unwrap();
        assert!(result.uses_alternative_endpoint);
        assert_eq!(result.protocol_label(), "HTTP/1.1 · alternate");
        // Both protocols were tried on the primary only as far as it answered HTTP/1.1.
        assert_eq!(primary.hits(), 1);
        assert_eq!(api.cached_selection().await, Some((2, true)));
    }

    #[tokio::test]
    async fn cached_connection_is_tried_first_then_cleared_on_failure() {
        let primary = Mock::start(500, "{}", false).await;
        let alternate = Mock::start(200, OK_BODY, false).await;
        let api = client(vec![primary.url(), alternate.url()]);
        api.get_stats(false).await.unwrap();
        let primary_hits = primary.hits();
        // Cached: the primary is not touched again.
        api.get_stats(false).await.unwrap();
        assert_eq!(primary.hits(), primary_hits);
        assert_eq!(alternate.hits(), 2);
        // A forced probe starts from the primary again.
        api.get_stats(true).await.unwrap();
        assert_eq!(primary.hits(), primary_hits + 1);
        // The alternate breaks and the primary recovers: the cache is dropped and re-probed.
        alternate.status.store(500, Ordering::SeqCst);
        primary.status.store(200, Ordering::SeqCst);
        let result = api.get_stats(false).await.unwrap();
        assert!(!result.uses_alternative_endpoint);
        assert_eq!(api.cached_selection().await, Some((2, false)));
    }

    #[tokio::test]
    async fn total_failure_reports_the_last_error() {
        let a = Mock::start(503, "{}", false).await;
        let b = Mock::start(200, "null", false).await;
        let error = client(vec![a.url(), b.url()])
            .get_stats(false)
            .await
            .unwrap_err();
        assert!(matches!(error, ApiError::NoEndpoint(Some(_))));
        assert!(
            error
                .to_string()
                .contains("No Generals Online service endpoint")
        );
    }

    #[tokio::test]
    async fn a_silent_server_times_out() {
        let server = Mock::start(200, OK_BODY, true).await;
        let api = client(vec![server.url()])
            .with_timings(Duration::from_millis(10), Duration::from_millis(150));
        let started = Instant::now();
        assert!(api.get_stats(false).await.is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn persisting_updates_only_the_network_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            r#"{"future_option":{"keep":true},"network":{"http_version":0}}"#,
        )
        .unwrap();
        let result = StatsResult {
            stats: BasicStats::default(),
            endpoint: Url::parse("https://x/").unwrap(),
            protocol: HttpProtocol::Http2,
            uses_alternative_endpoint: true,
            latency_ms: 1,
        };
        persist_selection(&path, &result).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("future_option"));
        let saved = GameSettingsFile::parse(&text).unwrap();
        assert_eq!(saved.network.http_version, 3);
        assert!(saved.network.use_alternative_endpoint);
        // Unchanged values are not rewritten.
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        persist_selection(&path, &result).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            modified
        );
    }

    /// Reads the real endpoint, read-only: `cargo test -- --ignored live_stats --nocapture`.
    #[tokio::test]
    #[ignore = "uses the real network"]
    async fn live_stats() {
        let settings = UpdaterSettings::load_validated().unwrap();
        let api = StatsClient::from_settings(&settings).unwrap();
        let result = api.get_stats(true).await.unwrap();
        println!(
            "{} players, {} lobbies via {} in {} ms",
            result.stats.players,
            result.stats.lobbies,
            result.protocol_label(),
            result.latency_ms
        );
    }
}
