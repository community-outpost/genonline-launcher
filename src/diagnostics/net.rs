//! The network checks of the diagnostics (spec 14.4): DNS, geolocation, the stats API, the
//! update source, TURN and the Cloudflare speed test. ICMP is in `icmp`, STUN in `stun`.
//!
//! Every client here ignores system proxies and has the C# timeouts (`UseProxy = false`).

use super::{CLOUDFLARE_IP, GAME_API_HOST, stun::StunConfig};
use crate::{
    api::{StatsClient, USER_AGENT},
    config::UpdaterSettings,
    fsutil, log,
};
use percent_encoding::percent_decode_str;
use reqwest::{Client, StatusCode, header};
use serde::Deserialize;
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use url::Url;

pub const GEO_URL: &str =
    "https://ipwho.is/?fields=success,ip,city,country,country_code,region,continent,connection";
pub const SPEED_DOWNLOAD_URL: &str = "https://speed.cloudflare.com/__down?bytes=50000000";
pub const SPEED_UPLOAD_URL: &str = "https://speed.cloudflare.com/__up";
pub const TURN_HOST: &str = "turn.playgenerals.online";
pub const TURN_PORTS: [u16; 2] = [3478, 5349];
const SPEED_STREAMS: usize = 4;
const SPEED_PHASE: Duration = Duration::from_secs(6);
const UPLOAD_CHUNK_BYTES: usize = 1_000_000;

#[derive(Clone, Debug)]
pub struct SpeedEndpoints {
    pub download_url: String,
    pub upload_url: String,
    pub streams: usize,
    pub phase: Duration,
}

impl Default for SpeedEndpoints {
    fn default() -> Self {
        Self {
            download_url: SPEED_DOWNLOAD_URL.to_owned(),
            upload_url: SPEED_UPLOAD_URL.to_owned(),
            streams: SPEED_STREAMS,
            phase: SPEED_PHASE,
        }
    }
}

/// Where each check goes. The defaults are the production services.
#[derive(Clone, Debug)]
pub struct Endpoints {
    pub game_api_host: String,
    pub cloudflare_host: String,
    pub geo_url: String,
    pub stun: StunConfig,
    pub turn_host: String,
    pub turn_ports: Vec<u16>,
    pub speed: SpeedEndpoints,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            game_api_host: GAME_API_HOST.to_owned(),
            cloudflare_host: CLOUDFLARE_IP.to_owned(),
            geo_url: GEO_URL.to_owned(),
            stun: StunConfig::default(),
            turn_host: TURN_HOST.to_owned(),
            turn_ports: TURN_PORTS.to_vec(),
            speed: SpeedEndpoints::default(),
        }
    }
}

/// `UseProxy = false` with a connect and a total timeout.
fn client(connect: Duration, total: Duration) -> Option<Client> {
    Client::builder()
        .no_proxy()
        .connect_timeout(connect)
        .timeout(total)
        .user_agent(USER_AGENT)
        .build()
        .ok()
}

// ---------------------------------------------------------------------------------------- DNS

/// `DnsResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DnsResult {
    pub success: bool,
    pub addresses: String,
}

impl DnsResult {
    pub fn failed(message: &str) -> Self {
        Self {
            success: false,
            addresses: message.to_owned(),
        }
    }
}

/// `CheckDnsAsync`: all addresses (IPv4 and IPv6), comma separated.
pub async fn check_dns(host: &str) -> DnsResult {
    match tokio::net::lookup_host((host, 0)).await {
        Ok(addresses) => {
            let mut list: Vec<String> = Vec::new();
            for address in addresses {
                let text = address.ip().to_string();
                if !list.contains(&text) {
                    list.push(text);
                }
            }
            if list.is_empty() {
                DnsResult::failed("No addresses returned")
            } else {
                DnsResult {
                    success: true,
                    addresses: list.join(", "),
                }
            }
        }
        Err(error) => DnsResult::failed(&error.to_string()),
    }
}

// ---------------------------------------------------------------------------------------- Geo

/// `GeoResult`: `state` carries the `region` field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GeoResult {
    pub success: bool,
    pub ip: String,
    pub state: String,
    pub country_code: String,
    pub country: String,
    pub continent: String,
    pub isp: String,
}

#[derive(Deserialize)]
struct IpWhoIs {
    #[serde(default)]
    success: bool,
    ip: Option<String>,
    country: Option<String>,
    country_code: Option<String>,
    region: Option<String>,
    continent: Option<String>,
    connection: Option<IpWhoIsConnection>,
}

#[derive(Deserialize)]
struct IpWhoIsConnection {
    isp: Option<String>,
}

/// Parses the ipwho.is body; "US" is expanded to "United States of America".
pub fn parse_geo(body: &[u8]) -> GeoResult {
    let Ok(meta) = serde_json::from_slice::<IpWhoIs>(body) else {
        return GeoResult::default();
    };
    if !meta.success {
        return GeoResult::default();
    }
    let country_code = meta.country_code.unwrap_or_default();
    let country = if country_code == "US" {
        "United States of America".to_owned()
    } else {
        meta.country.unwrap_or_default()
    };
    GeoResult {
        success: true,
        ip: meta.ip.unwrap_or_default(),
        state: meta.region.unwrap_or_default(),
        country_code,
        country,
        continent: meta.continent.unwrap_or_default(),
        isp: meta.connection.and_then(|c| c.isp).unwrap_or_default(),
    }
}

/// `CheckGeoAsync`: 5 s connect, 8 s total.
pub async fn check_geo(url: &str) -> GeoResult {
    let Some(client) = client(Duration::from_secs(5), Duration::from_secs(8)) else {
        return GeoResult::default();
    };
    let Ok(response) = client.get(url).send().await else {
        return GeoResult::default();
    };
    if !response.status().is_success() {
        return GeoResult::default();
    }
    match response.bytes().await {
        Ok(body) => parse_geo(&body),
        Err(_) => GeoResult::default(),
    }
}

// ---------------------------------------------------------------------------------------- HTTP

/// `HttpResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpResult {
    pub success: bool,
    pub latency_ms: u32,
    pub protocol: String,
    pub server_online: bool,
    pub players: i32,
    pub lobbies: i32,
}

impl HttpResult {
    pub fn failed() -> Self {
        Self {
            success: false,
            latency_ms: 0,
            protocol: "Unknown".to_owned(),
            server_online: false,
            players: 0,
            lobbies: 0,
        }
    }
}

/// `CheckHttpAsync`: a forced probe of the stats API (the cached connection is ignored).
pub async fn check_http(stats: &StatsClient) -> HttpResult {
    match stats.get_stats(true).await {
        Ok(result) => HttpResult {
            success: true,
            latency_ms: result.latency_ms,
            protocol: result.protocol_label(),
            server_online: true,
            players: result.stats.players,
            lobbies: result.stats.lobbies,
        },
        Err(_) => HttpResult::failed(),
    }
}

// ---------------------------------------------------------------------------------------- CDN

/// `UpdateSourceAvailability`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateSourceAvailability {
    pub success: bool,
    pub source: String,
    pub detail: String,
}

impl UpdateSourceAvailability {
    pub fn failed(detail: &str) -> Self {
        Self {
            success: false,
            source: String::new(),
            detail: detail.to_owned(),
        }
    }
}

/// The fields of the update manifest this check needs (spec 4.1, case-sensitive names).
#[derive(Deserialize)]
struct ManifestProbe {
    version: Option<String>,
    download_url: Option<String>,
    size: Option<i64>,
    sha256: Option<String>,
}

/// `ValidateManifest`: non-empty version and URL, a positive size, a 64-character hash and an
/// https download URL with a file name. Returns the file name.
fn validate_manifest(manifest: &ManifestProbe) -> Option<(String, i64)> {
    let version = manifest.version.as_deref().unwrap_or_default();
    let download_url = manifest.download_url.as_deref().unwrap_or_default();
    let size = manifest.size.unwrap_or_default();
    if version.trim().is_empty()
        || download_url.trim().is_empty()
        || size <= 0
        || manifest.sha256.as_deref().map_or(0, str::len) != 64
    {
        return None;
    }
    let url = Url::parse(download_url)
        .ok()
        .filter(|u| u.scheme() == "https")?;
    let decoded = percent_decode_str(url.path())
        .decode_utf8_lossy()
        .into_owned();
    let file_name = fsutil::file_name_of(&decoded).to_owned();
    (!file_name.trim().is_empty()).then_some((file_name, size))
}

async fn probe_source(client: &Client, source: &Url) -> Result<(), String> {
    let manifest_url = source.join("manifest.json").map_err(|e| e.to_string())?;
    let body = client
        .get(manifest_url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| e.to_string())?
        .bytes()
        .await
        .map_err(|e| e.to_string())?;
    let manifest: ManifestProbe = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    let (file_name, size) =
        validate_manifest(&manifest).ok_or("The update manifest contains invalid values")?;
    let package = source.join(&file_name).map_err(|e| e.to_string())?;
    let head = client
        .head(package.clone())
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if matches!(
        head.status(),
        StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED
    ) {
        // Some CDNs refuse HEAD: ask for the first byte instead.
        client
            .get(package)
            .header(header::RANGE, "bytes=0-0")
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|e| e.to_string())?;
    } else {
        let head = head.error_for_status().map_err(|e| e.to_string())?;
        let length = head
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<i64>().ok());
        if length.is_some_and(|length| length != size) {
            return Err("Package size differs from the manifest".to_owned());
        }
    }
    Ok(())
}

/// `UpdateSourceAvailabilityService.CheckAsync` over the given content bases: the first source
/// with a valid manifest and an available package wins.
pub async fn check_sources(client: &Client, sources: &[Url]) -> UpdateSourceAvailability {
    for source in sources {
        match probe_source(client, source).await {
            Ok(()) => {
                log::info(
                    "Diagnostics",
                    &format!(
                        "Update source available: {}",
                        source.host_str().unwrap_or("?")
                    ),
                );
                return UpdateSourceAvailability {
                    success: true,
                    source: source.to_string(),
                    detail: "Manifest and package available".to_owned(),
                };
            }
            Err(error) => log::warning(
                "Diagnostics",
                &format!(
                    "Update source unavailable: {}: {error}",
                    source.host_str().unwrap_or("?")
                ),
            ),
        }
    }
    UpdateSourceAvailability::failed("No update source has an available manifest and package")
}

/// `CheckCdnAsync`: validates the settings, then probes each configured content base with a 5 s
/// connect and 10 s total timeout.
pub async fn check_cdn(settings: &UpdaterSettings) -> UpdateSourceAvailability {
    if let Err(error) = settings.validate() {
        log::warning(
            "Diagnostics",
            &format!("Update source check failed: {error}"),
        );
        return UpdateSourceAvailability::failed("Update source could not be checked");
    }
    let Some(client) = client(Duration::from_secs(5), Duration::from_secs(10)) else {
        return UpdateSourceAvailability::failed("Update source could not be checked");
    };
    check_sources(&client, &settings.content_base_uris()).await
}

// ---------------------------------------------------------------------------------------- TURN

/// `TurnResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnResult {
    pub success: bool,
    pub latency_ms: u32,
    pub endpoint: String,
}

impl TurnResult {
    pub fn failed() -> Self {
        Self {
            success: false,
            latency_ms: 0,
            endpoint: String::new(),
        }
    }
}

/// `CheckTurnAsync`: a TCP connect (3 s each) to each port in turn; the first success wins.
pub async fn check_turn(host: &str, ports: &[u16]) -> TurnResult {
    for &port in ports {
        let started = Instant::now();
        let connect = tokio::net::TcpStream::connect((host, port));
        if let Ok(Ok(stream)) = tokio::time::timeout(Duration::from_secs(3), connect).await {
            let _ = stream.set_nodelay(true);
            return TurnResult {
                success: true,
                latency_ms: u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX),
                endpoint: format!("{host}:{port}"),
            };
        }
    }
    TurnResult::failed()
}

// ---------------------------------------------------------------------------------------- Speed

/// `SpeedResult`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpeedResult {
    pub success: bool,
    pub download_mbps: f64,
    pub upload_mbps: f64,
}

/// `bytes * 8 / (seconds * 1e6)`.
pub fn mbps(bytes: u64, elapsed: Duration) -> f64 {
    if bytes == 0 || elapsed.is_zero() {
        return 0.0;
    }
    bytes as f64 * 8.0 / (elapsed.as_secs_f64() * 1_000_000.0)
}

async fn download_stream(client: Client, url: String, deadline: Instant, total: Arc<AtomicU64>) {
    let until = tokio::time::Instant::from_std(deadline);
    while Instant::now() < deadline {
        let round = tokio::time::timeout_at(until, async {
            let mut response = client.get(&url).send().await.ok()?;
            if !response.status().is_success() {
                return None;
            }
            while let Ok(Some(chunk)) = response.chunk().await {
                total.fetch_add(chunk.len() as u64, Ordering::Relaxed);
            }
            Some(())
        })
        .await;
        // Keep requesting until the window closes; stop on any failure.
        if !matches!(round, Ok(Some(()))) {
            break;
        }
    }
}

async fn upload_stream(client: Client, url: String, deadline: Instant, total: Arc<AtomicU64>) {
    let until = tokio::time::Instant::from_std(deadline);
    let chunk = vec![0u8; UPLOAD_CHUNK_BYTES];
    while Instant::now() < deadline {
        let request = client
            .post(&url)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .body(chunk.clone())
            .send();
        match tokio::time::timeout_at(until, request).await {
            Ok(Ok(response)) if response.status().is_success() => {
                total.fetch_add(UPLOAD_CHUNK_BYTES as u64, Ordering::Relaxed);
            }
            _ => break,
        }
    }
}

/// One phase: `streams` parallel loops for `phase`; returns the throughput in Mbps.
async fn run_phase<F, Fut>(streams: usize, phase: Duration, stream: F) -> f64
where
    F: Fn(Instant, Arc<AtomicU64>) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let total = Arc::new(AtomicU64::new(0));
    let started = Instant::now();
    let deadline = started + phase;
    let tasks: Vec<_> = (0..streams)
        .map(|_| tokio::spawn(stream(deadline, total.clone())))
        .collect();
    for task in tasks {
        let _ = task.await;
    }
    mbps(total.load(Ordering::Relaxed), started.elapsed())
}

/// `RunSpeedTestAsync`: a download phase and an upload phase of `phase` each, with `streams`
/// parallel streams. The test succeeds when either direction measured anything.
pub async fn check_speed(endpoints: &SpeedEndpoints) -> SpeedResult {
    let Some(client) = client(Duration::from_secs(5), Duration::from_secs(120)) else {
        return SpeedResult::default();
    };
    let download = {
        let (client, url) = (client.clone(), endpoints.download_url.clone());
        run_phase(
            endpoints.streams,
            endpoints.phase,
            move |deadline, total| download_stream(client.clone(), url.clone(), deadline, total),
        )
        .await
    };
    let upload = {
        let (client, url) = (client.clone(), endpoints.upload_url.clone());
        run_phase(
            endpoints.streams,
            endpoints.phase,
            move |deadline, total| upload_stream(client.clone(), url.clone(), deadline, total),
        )
        .await
    };
    SpeedResult {
        success: download > 0.0 || upload > 0.0,
        download_mbps: download,
        upload_mbps: upload,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Reply, Server};

    #[test]
    fn geo_parsing_expands_the_united_states_and_keeps_the_region() {
        let us = parse_geo(
            br#"{"success":true,"ip":"203.0.113.77","city":"Austin","country":"United States","country_code":"US","region":"Texas","continent":"North America","connection":{"isp":"Example ISP"}}"#,
        );
        assert_eq!(
            us,
            GeoResult {
                success: true,
                ip: "203.0.113.77".into(),
                state: "Texas".into(),
                country_code: "US".into(),
                country: "United States of America".into(),
                continent: "North America".into(),
                isp: "Example ISP".into(),
            }
        );
        let de = parse_geo(br#"{"success":true,"ip":"2001:db8::1","country":"Germany","country_code":"DE","region":"","continent":"Europe"}"#);
        assert_eq!(de.country, "Germany");
        assert_eq!(de.isp, "");
        assert_eq!(
            parse_geo(br#"{"success":false,"message":"limit"}"#),
            GeoResult::default()
        );
        assert_eq!(parse_geo(b"not json"), GeoResult::default());
        assert_eq!(parse_geo(b"{}"), GeoResult::default());
    }

    #[tokio::test]
    async fn geo_check_reads_the_response() {
        let server = Server::start().await;
        server.route(
            "GET /geo",
            Reply::ok(r#"{"success":true,"ip":"198.51.100.4","country":"France","country_code":"FR","region":"IDF","continent":"Europe","connection":{"isp":"X"}}"#),
        );
        let result = check_geo(&server.url("/geo")).await;
        assert!(result.success);
        assert_eq!(result.country, "France");
        server.route("GET /geo", Reply::status(429));
        assert_eq!(check_geo(&server.url("/geo")).await, GeoResult::default());
        assert_eq!(check_geo("http://127.0.0.1:1/").await, GeoResult::default());
    }

    #[tokio::test]
    async fn dns_lists_addresses_or_the_error() {
        let ok = check_dns("localhost").await;
        assert!(ok.success, "{ok:?}");
        assert!(ok.addresses.contains("127.0.0.1") || ok.addresses.contains("::1"));
        let bad = check_dns("no-such-host.invalid").await;
        assert!(!bad.success);
        assert!(!bad.addresses.is_empty());
    }

    fn manifest(size: i64, url: &str) -> String {
        format!(
            r#"{{"version":"1","download_url":"{url}","size":{size},"release_notes":null,"sha256":"{}"}}"#,
            "A".repeat(64)
        )
    }

    fn http_client() -> Client {
        client(Duration::from_secs(2), Duration::from_secs(5)).unwrap()
    }

    fn base(server: &Server, path: &str) -> Url {
        Url::parse(&server.url(path)).unwrap()
    }

    #[test]
    fn manifest_validation_follows_the_updater_rules() {
        let parse = |json: &str| serde_json::from_str::<ManifestProbe>(json).unwrap();
        let good = parse(&manifest(10, "https://cdn.example/dir/pkg%20one.zip"));
        assert_eq!(
            validate_manifest(&good),
            Some(("pkg one.zip".to_owned(), 10))
        );
        assert_eq!(
            validate_manifest(&parse(&manifest(0, "https://cdn.example/a.zip"))),
            None
        );
        assert_eq!(
            validate_manifest(&parse(&manifest(5, "http://cdn.example/a.zip"))),
            None
        );
        assert_eq!(
            validate_manifest(&parse(&manifest(5, "https://cdn.example/dir/"))),
            None
        );
        assert_eq!(validate_manifest(&parse(&manifest(5, ""))), None);
        let short_hash =
            parse(r#"{"version":"1","download_url":"https://x/a.zip","size":1,"sha256":"AB"}"#);
        assert_eq!(validate_manifest(&short_hash), None);
        assert_eq!(validate_manifest(&parse("{}")), None);
    }

    #[tokio::test]
    async fn the_first_complete_source_wins() {
        let server = Server::start().await;
        // Source one: manifest ok, package missing. Source two: complete.
        server.route(
            "GET /one/manifest.json",
            Reply::ok(manifest(100, "https://elsewhere.example/p.zip")),
        );
        server.route(
            "GET /two/manifest.json",
            Reply::ok(manifest(100, "https://elsewhere.example/p.zip")),
        );
        server.route("HEAD /two/p.zip", Reply::ok(vec![0u8; 100]));
        let result = check_sources(
            &http_client(),
            &[base(&server, "/one/"), base(&server, "/two/")],
        )
        .await;
        assert!(result.success, "{result:?}");
        assert_eq!(result.source, server.url("/two/"));
        assert_eq!(result.detail, "Manifest and package available");
        // The host of download_url is ignored: only its file name is used.
        assert!(server.requests().contains(&"HEAD /two/p.zip".to_owned()));
    }

    #[tokio::test]
    async fn size_mismatch_and_bad_sources_fail() {
        let server = Server::start().await;
        server.route(
            "GET /a/manifest.json",
            Reply::ok(manifest(100, "https://x.example/p.zip")),
        );
        server.route("HEAD /a/p.zip", Reply::ok(vec![0u8; 99]));
        server.route("GET /b/manifest.json", Reply::ok("{\"version\":\"\"}"));
        let result = check_sources(
            &http_client(),
            &[
                base(&server, "/a/"),
                base(&server, "/b/"),
                base(&server, "/c/"),
            ],
        )
        .await;
        assert_eq!(
            result,
            UpdateSourceAvailability::failed(
                "No update source has an available manifest and package"
            )
        );
    }

    #[tokio::test]
    async fn head_refusal_falls_back_to_a_one_byte_range() {
        let server = Server::start().await;
        server.route(
            "GET /a/manifest.json",
            Reply::ok(manifest(100, "https://x.example/p.zip")),
        );
        server.route("HEAD /a/p.zip", Reply::status(405));
        server.route("GET /a/p.zip", Reply::ok(vec![0u8; 100]));
        let ok = check_sources(&http_client(), &[base(&server, "/a/")]).await;
        assert!(ok.success, "{ok:?}");
        assert!(
            server
                .requests()
                .contains(&"GET /a/p.zip [range]".to_owned())
        );
        // 501 too; a failing range request fails the source.
        server.route("HEAD /a/p.zip", Reply::status(501));
        server.route("GET /a/p.zip", Reply::status(404));
        assert!(
            !check_sources(&http_client(), &[base(&server, "/a/")])
                .await
                .success
        );
    }

    #[tokio::test]
    async fn http_check_reports_the_stats_result() {
        let server = Server::start().await;
        server.route("GET /stats", Reply::ok(r#"{"players":12,"lobbies":3}"#));
        let stats = StatsClient::new(vec![Url::parse(&server.url("/stats")).unwrap()])
            .unwrap()
            .with_timings(Duration::from_millis(10), Duration::from_secs(2));
        let result = check_http(&stats).await;
        assert!(result.success && result.server_online);
        assert_eq!((result.players, result.lobbies), (12, 3));
        assert!(
            result.protocol.starts_with("HTTP/1.1"),
            "{}",
            result.protocol
        );

        let dead = StatsClient::new(vec![Url::parse("http://127.0.0.1:1/stats").unwrap()])
            .unwrap()
            .with_timings(Duration::from_millis(10), Duration::from_millis(300));
        assert_eq!(check_http(&dead).await, HttpResult::failed());
    }

    #[tokio::test]
    async fn turn_uses_the_first_port_that_connects() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let _ = listener.accept().await;
            }
        });
        let result = check_turn("127.0.0.1", &[1, port]).await;
        assert!(result.success);
        assert_eq!(result.endpoint, format!("127.0.0.1:{port}"));
        assert_eq!(check_turn("127.0.0.1", &[1]).await, TurnResult::failed());
        assert_eq!(check_turn("127.0.0.1", &[]).await, TurnResult::failed());
    }

    #[test]
    fn throughput_formula() {
        assert!((mbps(12_500_000, Duration::from_secs(1)) - 100.0).abs() < 1e-9);
        assert!((mbps(1_000_000, Duration::from_secs(2)) - 4.0).abs() < 1e-9);
        assert_eq!(mbps(0, Duration::from_secs(1)), 0.0);
        assert_eq!(mbps(10, Duration::ZERO), 0.0);
    }

    #[tokio::test]
    async fn speed_test_measures_both_directions() {
        let server = Server::start().await;
        server.route("GET /down", Reply::ok(vec![7u8; 200_000]));
        server.route("POST /up", Reply::ok(""));
        let endpoints = SpeedEndpoints {
            download_url: server.url("/down"),
            upload_url: server.url("/up"),
            streams: 2,
            phase: Duration::from_millis(500),
        };
        let started = Instant::now();
        let result = check_speed(&endpoints).await;
        assert!(result.success);
        assert!(
            result.download_mbps > 0.0 && result.upload_mbps > 0.0,
            "{result:?}"
        );
        assert!(started.elapsed() >= Duration::from_millis(1000));
        assert!(started.elapsed() < Duration::from_secs(5));
        // Nothing reachable: not a success.
        let dead = SpeedEndpoints {
            download_url: "http://127.0.0.1:1/".into(),
            upload_url: "http://127.0.0.1:1/".into(),
            streams: 2,
            phase: Duration::from_millis(200),
        };
        assert_eq!(check_speed(&dead).await, SpeedResult::default());
    }

    #[tokio::test]
    #[ignore = "contacts the real diagnostics endpoints (read-only)"]
    async fn live_network_checks() {
        let endpoints = Endpoints::default();
        let settings = UpdaterSettings::load_validated().unwrap();
        let stats = StatsClient::from_settings(&settings).unwrap();
        let quick_speed = SpeedEndpoints {
            phase: Duration::from_secs(2),
            ..SpeedEndpoints::default()
        };
        let (dns, ping, geo, http, cdn, stun, turn, speed) = tokio::join!(
            check_dns(&endpoints.game_api_host),
            super::super::icmp::check_ping(&endpoints.game_api_host, 2),
            check_geo(&endpoints.geo_url),
            check_http(&stats),
            check_cdn(&settings),
            super::super::stun::check_stun_and_nat_system(&endpoints.stun),
            check_turn(&endpoints.turn_host, &endpoints.turn_ports),
            check_speed(&quick_speed),
        );
        println!("dns   {dns:?}");
        println!("ping  {ping:?}");
        println!(
            "geo   success={} country={} isp={}",
            geo.success, geo.country, geo.isp
        );
        println!("http  {http:?}");
        println!("cdn   {cdn:?}");
        println!("stun  {stun:?}");
        println!("turn  {turn:?}");
        println!("speed {speed:?}");
        assert!(dns.success);
    }
}
