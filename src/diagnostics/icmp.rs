//! ICMP ping (spec 14.4 "ICMP ping"): four echoes, a 2000 ms timeout with a 2500 ms watchdog and
//! 250 ms between them. Windows uses `IcmpSendEcho` from iphlpapi, which needs no raw socket
//! or elevation, like `System.Net.NetworkInformation.Ping`.
//!
//! Only IPv4 is pinged (`IcmpSendEcho`); a host that resolves to IPv6 addresses only counts as
//! unreachable.

use std::{net::Ipv4Addr, time::Duration};

const REPLY_TIMEOUT_MS: u32 = 2000;
const WATCHDOG: Duration = Duration::from_millis(2500);
const PAUSE: Duration = Duration::from_millis(250);

/// `PingResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PingResult {
    pub success: bool,
    pub avg_ms: u32,
    pub min_ms: u32,
    pub max_ms: u32,
    pub loss_percent: u32,
}

impl PingResult {
    /// No echo came back: failure with 100 % loss.
    pub fn unreachable() -> Self {
        Self {
            success: false,
            avg_ms: 0,
            min_ms: 0,
            max_ms: 0,
            loss_percent: 100,
        }
    }

    /// Averages (truncated, as `(int)times.Average()`), min and max; the loss is
    /// `round(lost * 100 / count)`. With no successful echo: failure with 100 % loss.
    pub fn from_samples(times: &[u32], lost: u32, count: u32) -> Self {
        if times.is_empty() {
            return Self::unreachable();
        }
        let sum: u64 = times.iter().map(|&t| u64::from(t)).sum();
        Self {
            success: true,
            avg_ms: (sum / times.len() as u64) as u32,
            min_ms: times.iter().copied().min().unwrap_or(0),
            max_ms: times.iter().copied().max().unwrap_or(0),
            // `Math.Round` rounds halves to even.
            loss_percent: (f64::from(lost) * 100.0 / f64::from(count.max(1))).round_ties_even()
                as u32,
        }
    }
}

/// One echo to `address`; the round-trip time in milliseconds on success.
pub async fn echo(address: Ipv4Addr) -> Option<u32> {
    let work = tokio::task::spawn_blocking(move || send_echo(address, REPLY_TIMEOUT_MS));
    match tokio::time::timeout(WATCHDOG, work).await {
        Ok(Ok(rtt)) => rtt,
        _ => None,
    }
}

/// `CheckIcmpPingAsync`: `count` echoes to `host` (a name or an address).
pub async fn check_ping(host: &str, count: u32) -> PingResult {
    let Some(address) = resolve_ipv4(host).await else {
        return PingResult::unreachable();
    };
    let mut times = Vec::new();
    let mut lost = 0;
    for i in 0..count {
        match echo(address).await {
            Some(rtt) => times.push(rtt),
            None => lost += 1,
        }
        if i + 1 < count {
            tokio::time::sleep(PAUSE).await;
        }
    }
    PingResult::from_samples(&times, lost, count)
}

async fn resolve_ipv4(host: &str) -> Option<Ipv4Addr> {
    if let Ok(address) = host.parse::<Ipv4Addr>() {
        return Some(address);
    }
    tokio::net::lookup_host((host, 0))
        .await
        .ok()?
        .find_map(|a| match a.ip() {
            std::net::IpAddr::V4(v4) => Some(v4),
            std::net::IpAddr::V6(_) => None,
        })
}

#[cfg(windows)]
fn send_echo(address: Ipv4Addr, timeout_ms: u32) -> Option<u32> {
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        NetworkManagement::IpHelper::{
            ICMP_ECHO_REPLY, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho,
        },
    };
    const IP_SUCCESS: u32 = 0;
    let payload = [b'a'; 32];
    // The reply buffer holds one ICMP_ECHO_REPLY, the echoed payload and the error block; it is
    // 8-byte aligned for the struct read.
    let mut reply = [0u64; 64];
    // SAFETY: the handle comes from IcmpCreateFile and is closed on every path; the request
    // and reply buffers are valid for the sizes passed; the reply struct is read after the call
    // reports at least one reply.
    unsafe {
        let handle = IcmpCreateFile();
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let replies = IcmpSendEcho(
            handle,
            u32::from_ne_bytes(address.octets()),
            payload.as_ptr().cast(),
            payload.len() as u16,
            std::ptr::null(),
            reply.as_mut_ptr().cast(),
            std::mem::size_of_val(&reply) as u32,
            timeout_ms,
        );
        let rtt = if replies > 0 {
            let echo = &*(reply.as_ptr().cast::<ICMP_ECHO_REPLY>());
            (echo.Status == IP_SUCCESS).then_some(echo.RoundTripTime)
        } else {
            None
        };
        IcmpCloseHandle(handle);
        rtt
    }
}

#[cfg(not(windows))]
fn send_echo(_address: Ipv4Addr, _timeout_ms: u32) -> Option<u32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statistics_follow_the_csharp_rules() {
        let r = PingResult::from_samples(&[10, 21, 40], 1, 4);
        assert_eq!(
            r,
            PingResult {
                success: true,
                avg_ms: 23,
                min_ms: 10,
                max_ms: 40,
                loss_percent: 25
            }
        );
        assert_eq!(PingResult::from_samples(&[5; 4], 0, 4).loss_percent, 0);
        assert_eq!(PingResult::from_samples(&[5], 3, 4).loss_percent, 75);
        // 1 of 8 lost is 12.5 %: banker's rounding gives 12.
        assert_eq!(PingResult::from_samples(&[5; 7], 1, 8).loss_percent, 12);
        assert_eq!(
            PingResult::from_samples(&[], 4, 4),
            PingResult::unreachable()
        );
        assert_eq!(PingResult::unreachable().loss_percent, 100);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn loopback_answers() {
        let result = check_ping("127.0.0.1", 2).await;
        assert!(result.success, "{result:?}");
        assert_eq!(result.loss_percent, 0);
        assert!(result.max_ms < 2000);
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "sends ICMP echoes to the internet"]
    async fn live_cloudflare_ping() {
        let result = check_ping("1.1.1.1", 4).await;
        println!("{result:?}");
        assert!(result.success);
    }

    #[tokio::test]
    async fn names_that_do_not_resolve_are_unreachable() {
        let result = check_ping("no-such-host.invalid", 2).await;
        assert_eq!(result, PingResult::unreachable());
    }
}
