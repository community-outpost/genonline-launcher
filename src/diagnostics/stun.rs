//! STUN and NAT classification (spec 14.4 "STUN").
//!
//! Binding requests go over one UDP socket: a plain 20-byte request (RFC 5389), and 28-byte
//! requests with a CHANGE-REQUEST attribute (RFC 3489) for the cone tests. The classification
//! mirrors `CheckStunAndNatAsync` step by step, including its text.

use super::NatType;
use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    time::{Duration, Instant},
};

const MAGIC_COOKIE: [u8; 4] = [0x21, 0x12, 0xA4, 0x42];
const TRANSACTION_TIMEOUT: Duration = Duration::from_secs(2);
const CHANGE_IP_AND_PORT: u8 = 0x06;
const CHANGE_PORT: u8 = 0x02;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StunServer {
    pub host: String,
    pub port: u16,
}

impl StunServer {
    pub fn new(host: &str, port: u16) -> Self {
        Self {
            host: host.to_owned(),
            port,
        }
    }
}

/// The primary server and the alternate one used to detect symmetric mappings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StunConfig {
    pub primary: StunServer,
    pub alternate: StunServer,
}

impl Default for StunConfig {
    fn default() -> Self {
        Self {
            primary: StunServer::new("stun.playgenerals.online", 3478),
            alternate: StunServer::new("stun.cloudflare.com", 3478),
        }
    }
}

/// `StunNatResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StunNatResult {
    pub success: bool,
    pub latency_ms: u32,
    pub external_endpoint: String,
    pub nat_type: NatType,
    pub nat_type_detail: String,
}

impl StunNatResult {
    pub fn failed(detail: impl Into<String>) -> Self {
        Self {
            success: false,
            latency_ms: 0,
            external_endpoint: String::new(),
            nat_type: NatType::Unknown,
            nat_type_detail: detail.into(),
        }
    }

    fn found(latency_ms: u32, endpoint: SocketAddrV4, nat_type: NatType, detail: &str) -> Self {
        Self {
            success: true,
            latency_ms,
            external_endpoint: endpoint.to_string(),
            nat_type,
            nat_type_detail: detail.to_owned(),
        }
    }
}

/// A parsed binding response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StunReply {
    pub mapped: SocketAddrV4,
    pub ms: u32,
    /// Where the datagram came from (differs from the server asked after a change request).
    pub source: SocketAddr,
}

/// The network side of a classification, so the algorithm can be tested without a network.
pub trait StunExchange: Sync {
    fn resolve(&self, host: &str) -> impl Future<Output = io::Result<Vec<IpAddr>>> + Send;
    /// One transaction with a 2 s limit; `None` for no or an invalid answer.
    fn transact(
        &self,
        server: SocketAddr,
        change_flags: Option<u8>,
    ) -> impl Future<Output = Option<StunReply>> + Send;
    /// Drops stale datagrams so one test cannot be answered by the previous one.
    fn drain(&self);
    /// The local address used for internet traffic (a UDP `connect` to 8.8.8.8:80).
    fn local_ip(&self) -> Option<Ipv4Addr>;
}

/// A 20-byte binding request, or 28 bytes with a CHANGE-REQUEST attribute.
pub fn build_request(change_flags: Option<u8>, transaction_id: [u8; 12]) -> Vec<u8> {
    let mut packet = vec![0u8; if change_flags.is_some() { 28 } else { 20 }];
    packet[0] = 0x00;
    packet[1] = 0x01;
    if change_flags.is_some() {
        packet[3] = 0x08;
    }
    packet[4..8].copy_from_slice(&MAGIC_COOKIE);
    packet[8..20].copy_from_slice(&transaction_id);
    if let Some(flags) = change_flags {
        packet[20] = 0x00;
        packet[21] = 0x03;
        packet[22] = 0x00;
        packet[23] = 0x04;
        packet[27] = flags;
    }
    packet
}

/// `ParseMappedAddress`: a binding success response (0x0101); XOR-MAPPED-ADDRESS (0x0020) or
/// MAPPED-ADDRESS (0x0001), IPv4 only; attributes are padded to 4 bytes.
pub fn parse_mapped_address(data: &[u8]) -> Option<SocketAddrV4> {
    if data.len() < 20 || (usize::from(data[0]) << 8 | usize::from(data[1])) != 0x0101 {
        return None;
    }
    let message_length = usize::from(data[2]) << 8 | usize::from(data[3]);
    let mut i = 20;
    while i + 4 <= data.len() && i < 20 + message_length {
        let kind = usize::from(data[i]) << 8 | usize::from(data[i + 1]);
        let length = usize::from(data[i + 2]) << 8 | usize::from(data[i + 3]);
        i += 4;
        if i + length > data.len() {
            break;
        }
        if kind == 0x0020 && length >= 8 && data[i + 1] == 0x01 {
            let port = (u16::from(data[i + 2]) << 8 | u16::from(data[i + 3])) ^ 0x2112;
            let address = Ipv4Addr::new(
                data[i + 4] ^ MAGIC_COOKIE[0],
                data[i + 5] ^ MAGIC_COOKIE[1],
                data[i + 6] ^ MAGIC_COOKIE[2],
                data[i + 7] ^ MAGIC_COOKIE[3],
            );
            return Some(SocketAddrV4::new(address, port));
        }
        if kind == 0x0001 && length >= 8 && data[i + 1] == 0x01 {
            let port = u16::from(data[i + 2]) << 8 | u16::from(data[i + 3]);
            let address = Ipv4Addr::new(data[i + 4], data[i + 5], data[i + 6], data[i + 7]);
            return Some(SocketAddrV4::new(address, port));
        }
        i += length + if length % 4 != 0 { 4 - length % 4 } else { 0 };
    }
    None
}

fn pick_address(addresses: &[IpAddr]) -> Option<IpAddr> {
    addresses
        .iter()
        .find(|a| a.is_ipv4())
        .or_else(|| addresses.first())
        .copied()
}

/// `CheckStunAndNatAsync`.
pub async fn check_stun_and_nat(
    exchange: &impl StunExchange,
    config: &StunConfig,
) -> StunNatResult {
    let primary = &config.primary;
    let stun_ip = match exchange.resolve(&primary.host).await {
        Ok(addresses) => match pick_address(&addresses) {
            Some(ip) => ip,
            None => return StunNatResult::failed("DNS resolution failed for STUN host"),
        },
        Err(error) => return StunNatResult::failed(format!("Error: {error}")),
    };
    let server = SocketAddr::new(stun_ip, primary.port);
    let Some(first) = exchange.transact(server, None).await else {
        return StunNatResult::failed("No response from STUN server");
    };
    let (mapped, latency) = (first.mapped, first.ms);

    if exchange.local_ip() == Some(*mapped.ip()) {
        return StunNatResult::found(
            latency,
            mapped,
            NatType::Open,
            "No NAT - directly connected to internet",
        );
    }

    // A second destination detects symmetric mappings.
    exchange.drain();
    if let Ok(addresses) = exchange.resolve(&config.alternate.host).await
        && let Some(alternate_ip) = pick_address(&addresses)
        && let Some(second) = exchange
            .transact(SocketAddr::new(alternate_ip, config.alternate.port), None)
            .await
        && second.mapped.port() != mapped.port()
    {
        return StunNatResult::found(
            latency,
            mapped,
            NatType::Symmetric,
            "Symmetric NAT - direct P2P may fail; TURN relay will be used",
        );
    }

    exchange.drain();
    let change_ip_and_port = exchange.transact(server, Some(CHANGE_IP_AND_PORT)).await;
    if change_ip_and_port.is_some_and(|r| r.source != server) {
        return StunNatResult::found(
            latency,
            mapped,
            NatType::FullCone,
            "Full Cone NAT - best for P2P gaming",
        );
    }

    exchange.drain();
    let change_port = exchange.transact(server, Some(CHANGE_PORT)).await;
    if change_port.is_some_and(|r| r.source != server) {
        return StunNatResult::found(
            latency,
            mapped,
            NatType::RestrictedCone,
            "P2P works after you initiate the connection",
        );
    }
    if change_port.is_none() {
        return StunNatResult::found(
            latency,
            mapped,
            NatType::PortRestrictedCone,
            "P2P works with STUN hole-punching",
        );
    }
    StunNatResult::found(
        latency,
        mapped,
        NatType::PortRestrictedCone,
        "Cone NAT (type undetermined) - P2P should work",
    )
}

/// The real exchange: one IPv4 UDP socket for the whole classification.
pub struct UdpExchange {
    socket: tokio::net::UdpSocket,
}

impl UdpExchange {
    pub fn bind() -> io::Result<Self> {
        let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        socket.set_nonblocking(true)?;
        suppress_connection_reset(&socket);
        Ok(Self {
            socket: tokio::net::UdpSocket::from_std(socket)?,
        })
    }

    /// The local address, for tests.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }
}

/// Windows reports ICMP port-unreachable as a receive error on UDP sockets; turn that off
/// (`SIO_UDP_CONNRESET`).
#[cfg(windows)]
fn suppress_connection_reset(socket: &std::net::UdpSocket) {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{SIO_UDP_CONNRESET, WSAIoctl};
    let disable: u32 = 0;
    let mut returned: u32 = 0;
    // SAFETY: the socket is valid for the call; the input is a 4-byte flag and no output or
    // overlapped structure is used. The result is deliberately ignored, as in the C# code.
    unsafe {
        WSAIoctl(
            socket.as_raw_socket() as usize,
            SIO_UDP_CONNRESET,
            std::ptr::from_ref(&disable).cast(),
            4,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
            None,
        );
    }
}

#[cfg(not(windows))]
fn suppress_connection_reset(_socket: &std::net::UdpSocket) {}

/// Twelve unpredictable bytes (a transaction id needs no cryptographic strength).
fn transaction_id() -> [u8; 12] {
    use std::hash::{BuildHasher, Hasher, RandomState};
    let mut bytes = [0u8; 12];
    for chunk in bytes.chunks_mut(8) {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        let value = hasher.finish().to_le_bytes();
        chunk.copy_from_slice(&value[..chunk.len()]);
    }
    bytes
}

impl StunExchange for UdpExchange {
    async fn resolve(&self, host: &str) -> io::Result<Vec<IpAddr>> {
        let mut addresses: Vec<IpAddr> = Vec::new();
        for address in tokio::net::lookup_host((host, 0)).await? {
            if !addresses.contains(&address.ip()) {
                addresses.push(address.ip());
            }
        }
        Ok(addresses)
    }

    async fn transact(&self, server: SocketAddr, change_flags: Option<u8>) -> Option<StunReply> {
        // The socket is IPv4: sending to an IPv6 server fails, which counts as no answer.
        if !server.is_ipv4() {
            return None;
        }
        let packet = build_request(change_flags, transaction_id());
        let started = Instant::now();
        let exchange = async {
            self.socket.send_to(&packet, server).await.ok()?;
            let mut buffer = [0u8; 512];
            let (received, source) = self.socket.recv_from(&mut buffer).await.ok()?;
            let mapped = parse_mapped_address(&buffer[..received])?;
            Some((mapped, source))
        };
        let (mapped, source) = tokio::time::timeout(TRANSACTION_TIMEOUT, exchange)
            .await
            .ok()??;
        Some(StunReply {
            mapped,
            ms: u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX),
            source,
        })
    }

    fn drain(&self) {
        let mut buffer = [0u8; 512];
        while self.socket.try_recv_from(&mut buffer).is_ok() {}
    }

    fn local_ip(&self) -> Option<Ipv4Addr> {
        let probe = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
        probe.connect((Ipv4Addr::new(8, 8, 8, 8), 80)).ok()?;
        match probe.local_addr().ok()?.ip() {
            IpAddr::V4(address) => Some(address),
            IpAddr::V6(_) => None,
        }
    }
}

/// The diagnostics entry point.
pub async fn check_stun_and_nat_system(config: &StunConfig) -> StunNatResult {
    match UdpExchange::bind() {
        Ok(exchange) => check_stun_and_nat(&exchange, config).await,
        Err(error) => StunNatResult::failed(format!("Error: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashMap, sync::Mutex};

    fn response(attributes: &[u8]) -> Vec<u8> {
        let mut packet = vec![
            0x01,
            0x01,
            (attributes.len() >> 8) as u8,
            attributes.len() as u8,
        ];
        packet.extend_from_slice(&MAGIC_COOKIE);
        packet.extend_from_slice(&[7u8; 12]);
        packet.extend_from_slice(attributes);
        packet
    }

    fn xor_mapped(address: [u8; 4], port: u16) -> Vec<u8> {
        let port = port ^ 0x2112;
        vec![
            0x00,
            0x20,
            0x00,
            0x08,
            0x00,
            0x01,
            (port >> 8) as u8,
            port as u8,
            address[0] ^ 0x21,
            address[1] ^ 0x12,
            address[2] ^ 0xA4,
            address[3] ^ 0x42,
        ]
    }

    #[test]
    fn request_layouts() {
        let id = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let plain = build_request(None, id);
        assert_eq!(plain.len(), 20);
        assert_eq!(&plain[..8], &[0, 1, 0, 0, 0x21, 0x12, 0xA4, 0x42]);
        assert_eq!(&plain[8..], &id);
        let change = build_request(Some(0x06), id);
        assert_eq!(change.len(), 28);
        assert_eq!(&change[..4], &[0, 1, 0, 8]);
        assert_eq!(&change[20..], &[0, 3, 0, 4, 0, 0, 0, 0x06]);
        assert_eq!(build_request(Some(0x02), id)[27], 0x02);
        assert_ne!(transaction_id(), transaction_id());
    }

    #[test]
    fn mapped_addresses_are_parsed() {
        let xor = response(&xor_mapped([203, 0, 113, 9], 54321));
        assert_eq!(
            parse_mapped_address(&xor),
            Some(SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 9), 54321))
        );
        let plain = response(&[0, 1, 0, 8, 0, 1, 0x1F, 0x90, 198, 51, 100, 7]);
        assert_eq!(
            parse_mapped_address(&plain),
            Some(SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 7), 8080))
        );
        // An unknown attribute with padding comes first (length 5 pads to 8).
        let mut padded = vec![
            0x80, 0x22, 0x00, 0x05, b'a', b'b', b'c', b'd', b'e', 0, 0, 0,
        ];
        padded.extend(xor_mapped([1, 2, 3, 4], 1000));
        assert_eq!(
            parse_mapped_address(&response(&padded)),
            Some(SocketAddrV4::new(Ipv4Addr::new(1, 2, 3, 4), 1000))
        );
    }

    #[test]
    fn invalid_responses_are_rejected() {
        assert_eq!(parse_mapped_address(&[]), None);
        assert_eq!(parse_mapped_address(&[0u8; 19]), None);
        let mut error = response(&xor_mapped([1, 2, 3, 4], 5));
        error[1] = 0x11; // binding error response
        assert_eq!(parse_mapped_address(&error), None);
        // IPv6 family is ignored.
        let mut v6 = xor_mapped([1, 2, 3, 4], 5);
        v6[5] = 0x02;
        assert_eq!(parse_mapped_address(&response(&v6)), None);
        // An attribute running past the end of the datagram.
        let mut truncated = response(&xor_mapped([1, 2, 3, 4], 5));
        truncated.truncate(truncated.len() - 3);
        assert_eq!(parse_mapped_address(&truncated), None);
        // The message length bounds the walk.
        let mut bounded = response(&xor_mapped([1, 2, 3, 4], 5));
        bounded[3] = 0;
        assert_eq!(parse_mapped_address(&bounded), None);
        assert_eq!(parse_mapped_address(&response(&[])), None);
    }

    /// Scripted answers keyed by (server, change flags).
    struct Script {
        dns: HashMap<String, Vec<IpAddr>>,
        replies: Mutex<HashMap<(SocketAddr, Option<u8>), StunReply>>,
        local: Option<Ipv4Addr>,
        log: Mutex<Vec<(SocketAddr, Option<u8>)>>,
        drains: Mutex<u32>,
    }

    const PRIMARY: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
    const ALTERNATE: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2));

    fn endpoint(port: u16) -> SocketAddrV4 {
        SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 5), port)
    }

    fn reply(mapped_port: u16, source: SocketAddr) -> StunReply {
        StunReply {
            mapped: endpoint(mapped_port),
            ms: 42,
            source,
        }
    }

    fn primary() -> SocketAddr {
        SocketAddr::new(PRIMARY, 3478)
    }

    fn script(replies: &[((SocketAddr, Option<u8>), StunReply)]) -> Script {
        Script {
            dns: HashMap::from([
                (
                    "stun.playgenerals.online".to_owned(),
                    vec![IpAddr::V6("::1".parse().unwrap()), PRIMARY],
                ),
                ("stun.cloudflare.com".to_owned(), vec![ALTERNATE]),
            ]),
            replies: Mutex::new(replies.iter().copied().collect()),
            local: Some(Ipv4Addr::new(192, 168, 1, 10)),
            log: Mutex::default(),
            drains: Mutex::new(0),
        }
    }

    impl StunExchange for Script {
        async fn resolve(&self, host: &str) -> io::Result<Vec<IpAddr>> {
            self.dns
                .get(host)
                .cloned()
                .ok_or_else(|| io::Error::other("no such host"))
        }

        async fn transact(
            &self,
            server: SocketAddr,
            change_flags: Option<u8>,
        ) -> Option<StunReply> {
            self.log.lock().unwrap().push((server, change_flags));
            self.replies
                .lock()
                .unwrap()
                .get(&(server, change_flags))
                .copied()
        }

        fn drain(&self) {
            *self.drains.lock().unwrap() += 1;
        }

        fn local_ip(&self) -> Option<Ipv4Addr> {
            self.local
        }
    }

    async fn classify(script: &Script) -> StunNatResult {
        check_stun_and_nat(script, &StunConfig::default()).await
    }

    #[tokio::test]
    async fn no_nat_is_open() {
        let mut s = script(&[((primary(), None), reply(40000, primary()))]);
        s.local = Some(*endpoint(1).ip());
        let r = classify(&s).await;
        assert_eq!(r.nat_type, NatType::Open);
        assert_eq!(r.nat_type_detail, "No NAT - directly connected to internet");
        assert!(r.success);
        assert_eq!(r.external_endpoint, "203.0.113.5:40000");
        assert_eq!(r.latency_ms, 42);
        assert_eq!(s.log.lock().unwrap().len(), 1, "no further tests");
    }

    #[tokio::test]
    async fn different_ports_per_destination_are_symmetric() {
        let alt = SocketAddr::new(ALTERNATE, 3478);
        let s = script(&[
            ((primary(), None), reply(40000, primary())),
            ((alt, None), reply(40001, alt)),
        ]);
        let r = classify(&s).await;
        assert_eq!(r.nat_type, NatType::Symmetric);
        assert_eq!(
            r.nat_type_detail,
            "Symmetric NAT - direct P2P may fail; TURN relay will be used"
        );
        // The IPv4 address of the primary host was preferred over the IPv6 one listed first.
        assert_eq!(s.log.lock().unwrap()[0].0, primary());
    }

    #[tokio::test]
    async fn answer_from_another_address_is_full_cone() {
        let other = SocketAddr::new(ALTERNATE, 3479);
        let alt = SocketAddr::new(ALTERNATE, 3478);
        let s = script(&[
            ((primary(), None), reply(40000, primary())),
            ((alt, None), reply(40000, alt)),
            ((primary(), Some(0x06)), reply(40000, other)),
        ]);
        let r = classify(&s).await;
        assert_eq!(r.nat_type, NatType::FullCone);
        assert_eq!(r.nat_type_detail, "Full Cone NAT - best for P2P gaming");
    }

    #[tokio::test]
    async fn answer_from_another_port_is_restricted_cone() {
        let other = SocketAddr::new(PRIMARY, 3479);
        let s = script(&[
            ((primary(), None), reply(40000, primary())),
            ((primary(), Some(0x06)), reply(40000, primary())),
            ((primary(), Some(0x02)), reply(40000, other)),
        ]);
        let r = classify(&s).await;
        assert_eq!(r.nat_type, NatType::RestrictedCone);
        assert_eq!(
            r.nat_type_detail,
            "P2P works after you initiate the connection"
        );
    }

    #[tokio::test]
    async fn no_change_port_answer_is_port_restricted() {
        let s = script(&[((primary(), None), reply(40000, primary()))]);
        let r = classify(&s).await;
        assert_eq!(r.nat_type, NatType::PortRestrictedCone);
        assert_eq!(r.nat_type_detail, "P2P works with STUN hole-punching");
        // Every test is preceded by draining the socket: alternate server and two change tests.
        assert_eq!(*s.drains.lock().unwrap(), 3);
    }

    #[tokio::test]
    async fn same_source_answers_are_undetermined_cone() {
        let s = script(&[
            ((primary(), None), reply(40000, primary())),
            ((primary(), Some(0x06)), reply(40000, primary())),
            ((primary(), Some(0x02)), reply(40000, primary())),
        ]);
        let r = classify(&s).await;
        assert_eq!(r.nat_type, NatType::PortRestrictedCone);
        assert_eq!(
            r.nat_type_detail,
            "Cone NAT (type undetermined) - P2P should work"
        );
    }

    #[tokio::test]
    async fn failures_have_their_own_messages() {
        let s = script(&[]);
        let r = classify(&s).await;
        assert_eq!(r, StunNatResult::failed("No response from STUN server"));
        let mut empty = script(&[]);
        empty.dns.insert("stun.playgenerals.online".into(), vec![]);
        assert_eq!(
            classify(&empty).await,
            StunNatResult::failed("DNS resolution failed for STUN host")
        );
        let mut broken = script(&[]);
        broken.dns.clear();
        assert_eq!(
            classify(&broken).await.nat_type_detail,
            "Error: no such host"
        );
        // The alternate server failing to resolve does not stop the classification.
        let mut no_alt = script(&[((primary(), None), reply(40000, primary()))]);
        no_alt.dns.remove("stun.cloudflare.com");
        assert_eq!(
            classify(&no_alt).await.nat_type,
            NatType::PortRestrictedCone
        );
    }

    #[tokio::test]
    async fn the_udp_socket_talks_to_a_local_server() {
        let server = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server_addr = server.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buffer = [0u8; 64];
            while let Ok((n, from)) = server.recv_from(&mut buffer).await {
                assert!(n == 20 || n == 28);
                let SocketAddr::V4(from) = from else { continue };
                let reply = response(&xor_mapped(from.ip().octets(), from.port()));
                let _ = server.send_to(&reply, from).await;
            }
        });
        let exchange = UdpExchange::bind().unwrap();
        let local_port = exchange.local_addr().unwrap().port();
        let reply = exchange.transact(server_addr, None).await.unwrap();
        assert_eq!(reply.mapped.port(), local_port);
        assert_eq!(reply.mapped.ip(), &Ipv4Addr::LOCALHOST);
        assert_eq!(reply.source, server_addr);
        assert!(exchange.transact(server_addr, Some(0x06)).await.is_some());
        // A stale datagram is drained instead of answering the next transaction.
        exchange.drain();
        // IPv6 servers are not reachable through the IPv4 socket.
        assert!(
            exchange
                .transact("[::1]:3478".parse().unwrap(), None)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn silence_times_out() {
        let silent = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let exchange = UdpExchange::bind().unwrap();
        let started = Instant::now();
        assert!(
            exchange
                .transact(silent.local_addr().unwrap(), None)
                .await
                .is_none()
        );
        assert!(started.elapsed() >= Duration::from_millis(1900));
    }

    #[tokio::test]
    #[ignore = "contacts the real STUN servers"]
    async fn live_nat_classification() {
        let result = check_stun_and_nat_system(&StunConfig::default()).await;
        println!("{result:?}");
        assert!(result.success);
    }
}
