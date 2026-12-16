//! Times each stage of an HTTPS request to our hosts: the DNS lookup, the TCP connect, the TLS
//! handshake and the first byte of the reply, so a report shows where a connection stalls.
//!
//! A second handshake on the same Cloudflare address with a neutral host name as SNI tells whether
//! a network filters by host name. The probes run twice, a few seconds apart, because such
//! filtering is often intermittent.

use crate::{online::api::USER_AGENT, platform::log};
use chrono::{DateTime, Local};
use rustls::{ClientConfig, client::Resumption, pki_types::ServerName};
use std::{
    fmt, io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::TlsConnector;

/// The sign-in host, whose Cloudflare address the host name comparison uses.
pub const SIGN_IN_HOST: &str = "login.generals.online";
/// A host name every Cloudflare address serves, and that no network has a reason to block.
pub const NEUTRAL_SNI: &str = "www.cloudflare.com";
pub const STAGE_LIMIT: Duration = Duration::from_secs(10);
pub const ROUND_GAP: Duration = Duration::from_secs(3);
pub const ROUNDS: usize = 2;
/// The live channel pointer, which the launcher reads from every delivery host.
const CDN_PATH: &str = "/v1/channels/live/zerohour.json";
const LOGIN_PATH: &str = "/.well-known/openid-configuration";
/// Answers 400 without the client's parameters, which still shows that the request got through.
const API_PATH: &str = "/api/v1/compatibility";
/// Enough of the reply for the status line.
const STATUS_LINE_LIMIT: usize = 1024;

/// Cloudflare's published IPv4 ranges (<https://www.cloudflare.com/ips-v4>), so a report shows
/// when a primary host resolves somewhere else, as a tampered DNS answer would.
const CLOUDFLARE_V4: [(Ipv4Addr, u8); 15] = [
    (Ipv4Addr::new(173, 245, 48, 0), 20),
    (Ipv4Addr::new(103, 21, 244, 0), 22),
    (Ipv4Addr::new(103, 22, 200, 0), 22),
    (Ipv4Addr::new(103, 31, 4, 0), 22),
    (Ipv4Addr::new(141, 101, 64, 0), 18),
    (Ipv4Addr::new(108, 162, 192, 0), 18),
    (Ipv4Addr::new(190, 93, 240, 0), 20),
    (Ipv4Addr::new(188, 114, 96, 0), 20),
    (Ipv4Addr::new(197, 234, 240, 0), 22),
    (Ipv4Addr::new(198, 41, 128, 0), 17),
    (Ipv4Addr::new(162, 158, 0, 0), 15),
    (Ipv4Addr::new(104, 16, 0, 0), 13),
    (Ipv4Addr::new(104, 24, 0, 0), 14),
    (Ipv4Addr::new(172, 64, 0, 0), 13),
    (Ipv4Addr::new(131, 0, 72, 0), 22),
];

pub fn is_cloudflare(address: Ipv4Addr) -> bool {
    let address = u32::from(address);
    CLOUDFLARE_V4.iter().any(|&(network, bits)| {
        let mask = u32::MAX << (32 - u32::from(bits));
        address & mask == u32::from(network) & mask
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub host: String,
    pub path: String,
}

impl Target {
    fn new(host: &str, path: &str) -> Self {
        Self {
            host: host.to_owned(),
            path: path.to_owned(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct StageConfig {
    pub targets: Vec<Target>,
    pub port: u16,
    pub limit: Duration,
    pub rounds: usize,
    pub gap: Duration,
    /// The host whose address the neutral handshake reuses.
    pub sign_in_host: String,
    pub neutral_sni: String,
    /// Only a Cloudflare address shows host name filtering. Tests turn this off for 127.0.0.1.
    pub require_cloudflare: bool,
}

impl Default for StageConfig {
    fn default() -> Self {
        Self {
            targets: vec![
                Target::new(SIGN_IN_HOST, LOGIN_PATH),
                Target::new("api.generals.online", API_PATH),
                Target::new("cdn.generals.online", CDN_PATH),
                Target::new("api.go.oldanal.com", API_PATH),
                Target::new("api.go.killtoll.dad", API_PATH),
                Target::new("api.go.youbantoo.club", API_PATH),
                Target::new("cdn.go.oldanal.com", CDN_PATH),
            ],
            port: 443,
            limit: STAGE_LIMIT,
            rounds: ROUNDS,
            gap: ROUND_GAP,
            sign_in_host: SIGN_IN_HOST.to_owned(),
            neutral_sni: NEUTRAL_SNI.to_owned(),
            require_cloudflare: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Dns,
    Tcp,
    Tls,
    Http,
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Dns => "DNS",
            Self::Tcp => "TCP",
            Self::Tls => "TLS",
            Self::Http => "HTTP",
        })
    }
}

/// How a stage failed. `Display` reads after the stage name, as in "TLS timed out after 10s".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    TimedOut {
        after_ms: u32,
    },
    Reset,
    Refused,
    Unreachable,
    /// The other side closed the connection without a reply.
    Closed,
    NoAddress,
    /// The address has no Cloudflare address to compare with.
    NotCloudflare,
    Tls(String),
    NotHttp,
    Other(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TimedOut { after_ms } if after_ms % 1000 == 0 => {
                write!(f, "timed out after {}s", after_ms / 1000)
            }
            Self::TimedOut { after_ms } => write!(f, "timed out after {after_ms}ms"),
            Self::Reset => f.write_str("reset"),
            Self::Refused => f.write_str("refused"),
            Self::Unreachable => f.write_str("unreachable"),
            Self::Closed => f.write_str("closed without a reply"),
            Self::NoAddress => f.write_str("found no IPv4 address"),
            Self::NotCloudflare => f.write_str("found no Cloudflare address"),
            Self::Tls(error) => write!(f, "error: {error}"),
            Self::NotHttp => f.write_str("reply is not HTTP"),
            Self::Other(error) => write!(f, "failed: {error}"),
        }
    }
}

impl Failure {
    fn timed_out(limit: Duration) -> Self {
        Self::TimedOut {
            after_ms: millis(limit),
        }
    }

    /// The handshake never finished: no reply, a reset or a silent close.
    pub fn is_stall(&self) -> bool {
        matches!(self, Self::TimedOut { .. } | Self::Reset | Self::Closed)
    }
}

/// Maps an error to how it failed, without the operating system's (localized) message where a
/// kind says it.
pub fn classify(error: &io::Error) -> Failure {
    if let Some(tls) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
    {
        return Failure::Tls(tls.to_string());
    }
    match error.kind() {
        io::ErrorKind::TimedOut => Failure::TimedOut { after_ms: 0 },
        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted => Failure::Reset,
        io::ErrorKind::ConnectionRefused => Failure::Refused,
        io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable => Failure::Unreachable,
        io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe => Failure::Closed,
        _ => Failure::Other(error.to_string()),
    }
}

/// The status code of an HTTP/1.x status line such as `HTTP/1.1 200 OK`.
pub fn parse_status_line(reply: &[u8]) -> Option<u16> {
    let end = reply
        .windows(2)
        .position(|pair| pair == b"\r\n")
        .unwrap_or(reply.len());
    let line = std::str::from_utf8(&reply[..end]).ok()?;
    let mut parts = line.split(' ');
    if !parts.next()?.starts_with("HTTP/1.") {
        return None;
    }
    let code = parts.next()?;
    if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    code.parse().ok()
}

/// One connection, filled in stage by stage up to the first failure.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostProbe {
    pub host: String,
    pub address: Option<Ipv4Addr>,
    pub tcp_ms: Option<u32>,
    pub tls_ms: Option<u32>,
    pub first_byte_ms: Option<u32>,
    pub status: Option<u16>,
    pub failure: Option<(Stage, Failure)>,
}

impl HostProbe {
    fn new(host: &str) -> Self {
        Self {
            host: host.to_owned(),
            ..Self::default()
        }
    }

    pub fn succeeded(&self) -> bool {
        self.failure.is_none()
    }

    fn stalled_at_tls(&self) -> bool {
        matches!(&self.failure, Some((Stage::Tls, failure)) if failure.is_stall())
    }

    /// The address column, marked when it is Cloudflare's.
    pub fn address_text(&self) -> String {
        match self.address {
            Some(address) if is_cloudflare(address) => format!("{address} (Cloudflare)"),
            Some(address) => address.to_string(),
            None => String::new(),
        }
    }

    /// The stages that completed, then the one that failed, if any.
    pub fn stages_text(&self) -> String {
        let mut parts = Vec::new();
        if let Some(ms) = self.tcp_ms {
            parts.push(format!("TCP {ms}ms"));
        }
        if let Some(ms) = self.tls_ms {
            parts.push(format!("TLS {ms}ms"));
        }
        if let (Some(ms), Some(status)) = (self.first_byte_ms, self.status) {
            parts.push(format!("HTTP {status} in {ms}ms"));
        }
        if let Some((stage, failure)) = &self.failure {
            parts.push(format!("{stage} {failure}"));
        }
        parts.join(", ")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Round {
    pub started: DateTime<Local>,
    pub hosts: Vec<HostProbe>,
    /// The handshake with the neutral host name on the sign-in host's Cloudflare address.
    pub neutral: HostProbe,
}

impl Round {
    fn sign_in(&self) -> Option<&HostProbe> {
        self.hosts.iter().find(|probe| probe.host == SIGN_IN_HOST)
    }

    /// The sign-in host stalls at TLS while the same address completes a handshake for the
    /// neutral host name.
    pub fn shows_host_name_filtering(&self) -> bool {
        self.sign_in().is_some_and(HostProbe::stalled_at_tls) && self.neutral.succeeded()
    }
}

fn outcome(probe: &HostProbe) -> Option<Stage> {
    probe.failure.as_ref().map(|(stage, _)| *stage)
}

/// One line that sums up every round.
pub fn verdict(rounds: &[Round]) -> String {
    if rounds.is_empty() {
        return "Not checked".to_owned();
    }
    if let Some(index) = rounds.iter().position(Round::shows_host_name_filtering) {
        return format!(
            "Filtered by host name: {SIGN_IN_HOST} stalls at TLS while {NEUTRAL_SNI} completes on the same address (round {})",
            index + 1
        );
    }
    let sign_in_stalls = rounds
        .iter()
        .any(|round| round.sign_in().is_some_and(HostProbe::stalled_at_tls));
    if sign_in_stalls {
        return format!(
            "Not filtered by host name: TLS to the same address also fails for {NEUTRAL_SNI}"
        );
    }
    let total: usize = rounds.iter().map(|round| round.hosts.len()).sum();
    let failed: usize = rounds
        .iter()
        .flat_map(|round| &round.hosts)
        .filter(|probe| !probe.succeeded())
        .count();
    let changed = rounds.windows(2).any(|pair| {
        pair[0]
            .hosts
            .iter()
            .zip(&pair[1].hosts)
            .any(|(a, b)| outcome(a) != outcome(b))
    });
    let mut text = if failed == 0 {
        "Every connection completed".to_owned()
    } else {
        format!("No sign of host name filtering; {failed} of {total} connections failed")
    };
    if changed {
        text.push_str("; the rounds differ");
    }
    text
}

fn millis(elapsed: Duration) -> u32 {
    u32::try_from(elapsed.as_millis()).unwrap_or(u32::MAX)
}

/// The platform's certificate check, no session resumption so every round does a full
/// handshake, and only HTTP/1.1, which the probe speaks.
pub fn tls_config() -> Result<Arc<ClientConfig>, rustls::Error> {
    use rustls_platform_verifier::BuilderVerifierExt;
    crate::platform::tls::ensure_provider();
    let provider = rustls::crypto::CryptoProvider::get_default()
        .cloned()
        .ok_or_else(|| rustls::Error::General("no crypto provider".into()))?;
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_platform_verifier()?
        .with_no_client_auth();
    config.resumption = Resumption::disabled();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

async fn first_ipv4(host: &str, port: u16, limit: Duration) -> Result<Vec<Ipv4Addr>, Failure> {
    match timeout(limit, tokio::net::lookup_host((host, port))).await {
        Err(_) => Err(Failure::timed_out(limit)),
        Ok(Err(error)) => Err(Failure::Other(error.to_string())),
        Ok(Ok(addresses)) => {
            let mut list: Vec<Ipv4Addr> = Vec::new();
            for address in addresses {
                if let IpAddr::V4(v4) = address.ip()
                    && !list.contains(&v4)
                {
                    list.push(v4);
                }
            }
            if list.is_empty() {
                Err(Failure::NoAddress)
            } else {
                Ok(list)
            }
        }
    }
}

/// Sends a GET and waits for the first byte, then for the status line.
pub async fn first_byte<S>(
    stream: &mut S,
    host: &str,
    path: &str,
    limit: Duration,
) -> Result<(u32, u16), Failure>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: {USER_AGENT}\r\nAccept: */*\r\nConnection: close\r\n\r\n"
    );
    let started = Instant::now();
    let deadline = tokio::time::Instant::from_std(started + limit);
    let exchange = async {
        stream.write_all(request.as_bytes()).await?;
        stream.flush().await?;
        let mut reply = Vec::new();
        let mut buffer = [0u8; 512];
        let mut first = None;
        while reply.len() < STATUS_LINE_LIMIT && !reply.windows(2).any(|pair| pair == b"\r\n") {
            let read = stream.read(&mut buffer).await?;
            if read == 0 {
                break;
            }
            first.get_or_insert_with(|| started.elapsed());
            reply.extend_from_slice(&buffer[..read]);
        }
        Ok::<_, io::Error>((first, reply))
    };
    match tokio::time::timeout_at(deadline, exchange).await {
        Err(_) => Err(Failure::timed_out(limit)),
        Ok(Err(error)) => Err(classify(&error)),
        Ok(Ok((None, _))) => Err(Failure::Closed),
        Ok(Ok((Some(first), reply))) => match parse_status_line(&reply) {
            Some(status) => Ok((millis(first), status)),
            None => Err(Failure::NotHttp),
        },
    }
}

/// Connects to `address`, shakes hands with `sni` and, given a path, requests it.
async fn connect(
    probe: &mut HostProbe,
    address: Ipv4Addr,
    sni: &str,
    path: Option<&str>,
    config: &StageConfig,
    tls: &Arc<ClientConfig>,
) {
    let limit = config.limit;
    let started = Instant::now();
    let tcp = match timeout(
        limit,
        TcpStream::connect(SocketAddr::from((address, config.port))),
    )
    .await
    {
        Err(_) => return probe.failure = Some((Stage::Tcp, Failure::timed_out(limit))),
        Ok(Err(error)) => return probe.failure = Some((Stage::Tcp, classify(&error))),
        Ok(Ok(stream)) => stream,
    };
    probe.tcp_ms = Some(millis(started.elapsed()));
    let _ = tcp.set_nodelay(true);

    let Ok(name) = ServerName::try_from(sni.to_owned()) else {
        probe.failure = Some((
            Stage::Tls,
            Failure::Other(format!("invalid host name {sni}")),
        ));
        return;
    };
    let started = Instant::now();
    let connector = TlsConnector::from(tls.clone());
    let mut stream = match timeout(limit, connector.connect(name, tcp)).await {
        Err(_) => return probe.failure = Some((Stage::Tls, Failure::timed_out(limit))),
        Ok(Err(error)) => return probe.failure = Some((Stage::Tls, classify(&error))),
        Ok(Ok(stream)) => stream,
    };
    probe.tls_ms = Some(millis(started.elapsed()));

    if let Some(path) = path {
        match first_byte(&mut stream, sni, path, limit).await {
            Ok((ms, status)) => {
                probe.first_byte_ms = Some(ms);
                probe.status = Some(status);
            }
            Err(failure) => probe.failure = Some((Stage::Http, failure)),
        }
    }
}

pub async fn probe_host(
    target: &Target,
    config: &StageConfig,
    tls: &Arc<ClientConfig>,
) -> HostProbe {
    let mut probe = HostProbe::new(&target.host);
    match first_ipv4(&target.host, config.port, config.limit).await {
        Err(failure) => probe.failure = Some((Stage::Dns, failure)),
        Ok(addresses) => {
            probe.address = Some(addresses[0]);
            connect(
                &mut probe,
                addresses[0],
                &target.host,
                Some(&target.path),
                config,
                tls,
            )
            .await;
        }
    }
    probe
}

/// The neutral host name on the sign-in host's first Cloudflare address, up to the handshake.
pub async fn probe_neutral(config: &StageConfig, tls: &Arc<ClientConfig>) -> HostProbe {
    let mut probe = HostProbe::new(&config.neutral_sni);
    let address = match first_ipv4(&config.sign_in_host, config.port, config.limit).await {
        Err(failure) => {
            probe.failure = Some((Stage::Dns, failure));
            return probe;
        }
        Ok(addresses) => addresses
            .into_iter()
            .find(|&address| !config.require_cloudflare || is_cloudflare(address)),
    };
    let Some(address) = address else {
        probe.failure = Some((Stage::Dns, Failure::NotCloudflare));
        return probe;
    };
    probe.address = Some(address);
    connect(&mut probe, address, &config.neutral_sni, None, config, tls).await;
    probe
}

pub async fn run_round(config: &Arc<StageConfig>, tls: &Arc<ClientConfig>) -> Round {
    let started = Local::now();
    let tasks: Vec<_> = (0..config.targets.len())
        .map(|index| {
            let (config, tls) = (config.clone(), tls.clone());
            tokio::spawn(async move { probe_host(&config.targets[index], &config, &tls).await })
        })
        .collect();
    let neutral = {
        let (config, tls) = (config.clone(), tls.clone());
        tokio::spawn(async move { probe_neutral(&config, &tls).await })
    };
    let mut hosts = Vec::with_capacity(tasks.len());
    for (task, target) in tasks.into_iter().zip(&config.targets) {
        hosts.push(task.await.unwrap_or_else(|error| HostProbe {
            failure: Some((Stage::Dns, Failure::Other(error.to_string()))),
            ..HostProbe::new(&target.host)
        }));
    }
    let neutral = neutral.await.unwrap_or_else(|error| HostProbe {
        failure: Some((Stage::Dns, Failure::Other(error.to_string()))),
        ..HostProbe::new(&config.neutral_sni)
    });
    Round {
        started,
        hosts,
        neutral,
    }
}

/// Every round, `gap` apart. Empty when no TLS client could be set up.
pub async fn run(config: StageConfig) -> Vec<Round> {
    let tls = match tls_config() {
        Ok(tls) => tls,
        Err(error) => {
            log::warning(
                "Diagnostics",
                &format!("Connection stages not checked: {error}"),
            );
            return Vec::new();
        }
    };
    let config = Arc::new(config);
    let mut rounds = Vec::with_capacity(config.rounds);
    for index in 0..config.rounds {
        if index > 0 {
            tokio::time::sleep(config.gap).await;
        }
        let round = run_round(&config, &tls).await;
        for probe in round.hosts.iter().chain([&round.neutral]) {
            if let Some((stage, failure)) = &probe.failure {
                log::warning(
                    "Diagnostics",
                    &format!("Round {}: {} {stage} {failure}", index + 1, probe.host),
                );
            }
        }
        rounds.push(round);
    }
    rounds
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use tokio::net::TcpListener;

    fn ok(host: &str, address: [u8; 4]) -> HostProbe {
        HostProbe {
            host: host.into(),
            address: Some(Ipv4Addr::from(address)),
            tcp_ms: Some(73),
            tls_ms: Some(150),
            first_byte_ms: Some(80),
            status: Some(200),
            failure: None,
        }
    }

    fn stalled(host: &str, address: [u8; 4]) -> HostProbe {
        HostProbe {
            tls_ms: None,
            first_byte_ms: None,
            status: None,
            failure: Some((Stage::Tls, Failure::TimedOut { after_ms: 10_000 })),
            ..ok(host, address)
        }
    }

    fn neutral_ok() -> HostProbe {
        HostProbe {
            first_byte_ms: None,
            status: None,
            ..ok(NEUTRAL_SNI, [104, 21, 34, 221])
        }
    }

    fn round(hosts: Vec<HostProbe>, neutral: HostProbe) -> Round {
        Round {
            started: Local.with_ymd_and_hms(2026, 12, 16, 17, 30, 0).unwrap(),
            hosts,
            neutral,
        }
    }

    const CF: [u8; 4] = [104, 21, 34, 221];
    const OURS: [u8; 4] = [93, 177, 67, 242];

    #[test]
    fn cloudflare_ranges() {
        assert!(is_cloudflare(Ipv4Addr::new(104, 21, 34, 221)));
        assert!(is_cloudflare(Ipv4Addr::new(172, 67, 209, 191)));
        assert!(is_cloudflare(Ipv4Addr::new(188, 114, 97, 1)));
        assert!(is_cloudflare(Ipv4Addr::new(104, 16, 0, 0)));
        assert!(is_cloudflare(Ipv4Addr::new(104, 23, 255, 255)));
        assert!(!is_cloudflare(Ipv4Addr::new(104, 28, 0, 1)));
        assert!(!is_cloudflare(Ipv4Addr::new(93, 177, 67, 242)));
        assert!(!is_cloudflare(Ipv4Addr::new(10, 10, 34, 36)));
        assert!(!is_cloudflare(Ipv4Addr::new(1, 1, 1, 1)));
    }

    #[test]
    fn status_lines() {
        assert_eq!(
            parse_status_line(b"HTTP/1.1 200 OK\r\nServer: x\r\n"),
            Some(200)
        );
        assert_eq!(parse_status_line(b"HTTP/1.0 404 Not Found\r\n"), Some(404));
        assert_eq!(parse_status_line(b"HTTP/1.1 400"), Some(400));
        assert_eq!(parse_status_line(b"HTTP/1.1 400 Bad"), Some(400));
        assert_eq!(parse_status_line(b"HTTP/2 200\r\n"), None);
        assert_eq!(parse_status_line(b"SSH-2.0-OpenSSH\r\n"), None);
        assert_eq!(parse_status_line(b"HTTP/1.1 20x OK\r\n"), None);
        assert_eq!(parse_status_line(b"HTTP/1.1 2000 OK\r\n"), None);
        assert_eq!(parse_status_line(b""), None);
        assert_eq!(parse_status_line(&[0xff, 0xfe, 0x0d, 0x0a]), None);
    }

    #[test]
    fn errors_are_classified_by_kind() {
        use io::{Error, ErrorKind};
        assert_eq!(
            classify(&Error::from(ErrorKind::ConnectionReset)),
            Failure::Reset
        );
        assert_eq!(
            classify(&Error::from(ErrorKind::ConnectionAborted)),
            Failure::Reset
        );
        assert_eq!(
            classify(&Error::from(ErrorKind::ConnectionRefused)),
            Failure::Refused
        );
        assert_eq!(
            classify(&Error::from(ErrorKind::NetworkUnreachable)),
            Failure::Unreachable
        );
        assert_eq!(
            classify(&Error::from(ErrorKind::HostUnreachable)),
            Failure::Unreachable
        );
        assert_eq!(
            classify(&Error::from(ErrorKind::UnexpectedEof)),
            Failure::Closed
        );
        let tls = Error::new(
            ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer),
        );
        assert!(matches!(classify(&tls), Failure::Tls(text) if text.contains("UnknownIssuer")));
        assert!(matches!(classify(&Error::other("odd")), Failure::Other(text) if text == "odd"));
    }

    #[test]
    fn failures_read_after_their_stage() {
        let line = |stage: Stage, failure: Failure| format!("{stage} {failure}");
        assert_eq!(
            line(Stage::Tls, Failure::TimedOut { after_ms: 10_000 }),
            "TLS timed out after 10s"
        );
        assert_eq!(
            line(Stage::Http, Failure::TimedOut { after_ms: 300 }),
            "HTTP timed out after 300ms"
        );
        assert_eq!(line(Stage::Tcp, Failure::Refused), "TCP refused");
        assert_eq!(line(Stage::Tls, Failure::Reset), "TLS reset");
        assert_eq!(
            line(Stage::Dns, Failure::NoAddress),
            "DNS found no IPv4 address"
        );
        assert_eq!(
            line(Stage::Tls, Failure::Tls("bad".into())),
            "TLS error: bad"
        );
        assert!(Failure::Reset.is_stall() && Failure::Closed.is_stall());
        assert!(!Failure::Refused.is_stall() && !Failure::Tls(String::new()).is_stall());
    }

    #[test]
    fn a_probe_lists_the_completed_stages_then_the_failure() {
        let probe = ok(SIGN_IN_HOST, CF);
        assert_eq!(probe.address_text(), "104.21.34.221 (Cloudflare)");
        assert_eq!(probe.stages_text(), "TCP 73ms, TLS 150ms, HTTP 200 in 80ms");
        let probe = stalled(SIGN_IN_HOST, CF);
        assert_eq!(probe.stages_text(), "TCP 73ms, TLS timed out after 10s");
        let probe = HostProbe {
            failure: Some((Stage::Dns, Failure::NoAddress)),
            ..HostProbe::new("cdn.go.oldanal.com")
        };
        assert_eq!(probe.address_text(), "");
        assert_eq!(probe.stages_text(), "DNS found no IPv4 address");
        assert_eq!(
            ok("api.go.oldanal.com", OURS).address_text(),
            "93.177.67.242"
        );
    }

    #[test]
    fn a_stall_at_tls_with_a_working_neutral_name_is_host_name_filtering() {
        let rounds = [
            round(
                vec![ok(SIGN_IN_HOST, CF), ok("api.go.oldanal.com", OURS)],
                neutral_ok(),
            ),
            round(
                vec![stalled(SIGN_IN_HOST, CF), ok("api.go.oldanal.com", OURS)],
                neutral_ok(),
            ),
        ];
        assert!(!rounds[0].shows_host_name_filtering());
        assert!(rounds[1].shows_host_name_filtering());
        assert_eq!(
            verdict(&rounds),
            "Filtered by host name: login.generals.online stalls at TLS while www.cloudflare.com completes on the same address (round 2)"
        );
        let mut reset = stalled(SIGN_IN_HOST, CF);
        reset.failure = Some((Stage::Tls, Failure::Reset));
        assert!(round(vec![reset], neutral_ok()).shows_host_name_filtering());
    }

    #[test]
    fn a_stall_for_both_names_is_not_host_name_filtering() {
        let neutral = HostProbe {
            first_byte_ms: None,
            status: None,
            ..stalled(NEUTRAL_SNI, CF)
        };
        let rounds = [round(vec![stalled(SIGN_IN_HOST, CF)], neutral)];
        assert_eq!(
            verdict(&rounds),
            "Not filtered by host name: TLS to the same address also fails for www.cloudflare.com"
        );
        // A certificate error is an answer, not a stall.
        let mut rejected = stalled(SIGN_IN_HOST, CF);
        rejected.failure = Some((Stage::Tls, Failure::Tls("invalid peer certificate".into())));
        assert!(!round(vec![rejected], neutral_ok()).shows_host_name_filtering());
    }

    #[test]
    fn other_verdicts_count_failures_and_note_changes() {
        assert_eq!(verdict(&[]), "Not checked");
        let healthy = || {
            round(
                vec![ok(SIGN_IN_HOST, CF), ok("api.go.oldanal.com", OURS)],
                neutral_ok(),
            )
        };
        assert_eq!(
            verdict(&[healthy(), healthy()]),
            "Every connection completed"
        );
        let mut refused = ok("api.go.oldanal.com", OURS);
        refused.failure = Some((Stage::Tcp, Failure::Refused));
        let broken = round(vec![ok(SIGN_IN_HOST, CF), refused], neutral_ok());
        assert_eq!(
            verdict(&[broken.clone(), broken.clone()]),
            "No sign of host name filtering; 2 of 4 connections failed"
        );
        assert_eq!(
            verdict(&[healthy(), broken]),
            "No sign of host name filtering; 1 of 4 connections failed; the rounds differ"
        );
    }

    fn local(port: u16) -> StageConfig {
        StageConfig {
            targets: vec![Target::new("127.0.0.1", "/")],
            port,
            limit: Duration::from_millis(400),
            rounds: 2,
            gap: Duration::from_millis(10),
            sign_in_host: "127.0.0.1".into(),
            neutral_sni: "localhost".into(),
            require_cloudflare: false,
        }
    }

    async fn listener(reply: Option<&'static [u8]>) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((mut stream, _)) = listener.accept().await {
                match reply {
                    // Reads the client's first message and keeps the connection, so closing it
                    // with unread data cannot reset it before the reply arrives.
                    Some(bytes) => {
                        let mut hello = [0u8; 4096];
                        let _ = stream.read(&mut hello).await;
                        let _ = stream.write_all(bytes).await;
                        held.push(stream);
                    }
                    // Holds the connection open and silent, as a filter that drops packets does.
                    None => held.push(stream),
                }
            }
        });
        port
    }

    #[tokio::test]
    async fn a_silent_server_times_out_at_tls() {
        let config = local(listener(None).await);
        let tls = tls_config().unwrap();
        let probe = probe_host(&config.targets[0], &config, &tls).await;
        assert_eq!(probe.address, Some(Ipv4Addr::LOCALHOST));
        assert!(probe.tcp_ms.is_some());
        assert_eq!(
            probe.failure,
            Some((Stage::Tls, Failure::TimedOut { after_ms: 400 }))
        );
        let neutral = probe_neutral(&config, &tls).await;
        assert_eq!(neutral.host, "localhost");
        assert_eq!(
            neutral.failure,
            Some((Stage::Tls, Failure::TimedOut { after_ms: 400 }))
        );
    }

    #[tokio::test]
    async fn a_plain_reply_is_a_tls_error_and_a_closed_port_is_refused() {
        let config = local(listener(Some(b"HTTP/1.1 400 Bad Request\r\n\r\n")).await);
        let tls = tls_config().unwrap();
        let probe = probe_host(&config.targets[0], &config, &tls).await;
        assert!(
            matches!(probe.failure, Some((Stage::Tls, Failure::Tls(_)))),
            "{probe:?}"
        );

        let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        // Windows retries a refused connect for about two seconds before it reports it.
        let config = StageConfig {
            limit: Duration::from_secs(5),
            ..local(port)
        };
        let probe = probe_host(&config.targets[0], &config, &tls).await;
        assert_eq!(probe.failure, Some((Stage::Tcp, Failure::Refused)));
        assert_eq!(probe.tcp_ms, None);
    }

    #[tokio::test]
    async fn dns_failures_and_missing_cloudflare_addresses_are_reported() {
        let tls = tls_config().unwrap();
        let mut config = local(1);
        config.targets = vec![Target::new("no-such-host.invalid", "/")];
        let probe = probe_host(&config.targets[0], &config, &tls).await;
        assert!(matches!(probe.failure, Some((Stage::Dns, _))), "{probe:?}");
        config.require_cloudflare = true;
        let neutral = probe_neutral(&config, &tls).await;
        assert_eq!(neutral.failure, Some((Stage::Dns, Failure::NotCloudflare)));
    }

    #[tokio::test]
    async fn the_first_byte_and_status_are_read_from_the_reply() {
        let (mut client, mut server) = tokio::io::duplex(4096);
        let serve = tokio::spawn(async move {
            let mut request = [0u8; 512];
            let read = server.read(&mut request).await.unwrap();
            let request = String::from_utf8_lossy(&request[..read]).into_owned();
            server.write_all(b"HTTP/1.1 ").await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
            server.write_all(b"204 No Content\r\n\r\n").await.unwrap();
            request
        });
        let (_, status) = first_byte(&mut client, "api.example", "/x", Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(status, 204);
        let request = serve.await.unwrap();
        assert!(
            request.starts_with("GET /x HTTP/1.1\r\nHost: api.example\r\n"),
            "{request}"
        );

        let (mut client, server) = tokio::io::duplex(4096);
        drop(server);
        assert!(
            first_byte(&mut client, "h", "/", Duration::from_secs(1))
                .await
                .is_err()
        );

        let (mut client, _server) = tokio::io::duplex(4096);
        assert_eq!(
            first_byte(&mut client, "h", "/", Duration::from_millis(50)).await,
            Err(Failure::TimedOut { after_ms: 50 })
        );

        let (mut client, mut server) = tokio::io::duplex(4096);
        tokio::spawn(async move {
            let mut request = [0u8; 512];
            let _ = server.read(&mut request).await;
            let _ = server.write_all(b"SSH-2.0-x\r\n").await;
        });
        assert_eq!(
            first_byte(&mut client, "h", "/", Duration::from_secs(1)).await,
            Err(Failure::NotHttp)
        );
    }

    #[tokio::test]
    async fn rounds_run_the_configured_number_of_times() {
        let config = local(listener(None).await);
        let rounds = run(config).await;
        assert_eq!(rounds.len(), 2);
        assert!(rounds.iter().all(|round| round.hosts.len() == 1));
        assert!(rounds.iter().all(|round| round.neutral.host == "localhost"));
    }

    #[tokio::test]
    #[ignore = "contacts the real services (read-only)"]
    async fn live_connection_stages() {
        let rounds = run(StageConfig {
            gap: Duration::from_secs(3),
            ..StageConfig::default()
        })
        .await;
        for (index, round) in rounds.iter().enumerate() {
            println!("Round {}", index + 1);
            for probe in round.hosts.iter().chain([&round.neutral]) {
                println!(
                    "  {:<24}{:<28}{}",
                    probe.host,
                    probe.address_text(),
                    probe.stages_text()
                );
            }
        }
        println!("Verdict: {}", verdict(&rounds));
    }
}
