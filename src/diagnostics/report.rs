//! The format, including the label padding, is pinned by the files in `testdata`.
//! Lines end with CRLF.
//! Numbers always use `.` as the decimal separator, whatever the machine's culture.

use super::{CheckResult, DiagnosticsResult, stages};
use regex::{NoExpand, RegexBuilder};
use std::fmt::Write as _;
use unicode_segmentation::UnicodeSegmentation;

const NEW_LINE: &str = "\r\n";

pub fn format_check(check: &CheckResult) -> String {
    format!("{}: {}", check.status, check.detail)
}

pub fn redact_ip(ip: &str) -> String {
    match ip.rfind('.') {
        Some(last) => format!("{}.XXX", &ip[..last]),
        None => ip.to_owned(),
    }
}

pub fn redact_endpoint(endpoint: &str) -> String {
    match endpoint.rfind(':') {
        Some(colon) => format!("{}{}", redact_ip(&endpoint[..colon]), &endpoint[colon..]),
        None => redact_ip(endpoint),
    }
}

/// The location line, shared by the report and the screen, is `"City, Country"` for the United States when a city is known and the country otherwise.
pub fn location(result: &DiagnosticsResult) -> String {
    if result.geo_country_code == "US" && !result.geo_city.is_empty() {
        format!("{}, {}", result.geo_city, result.geo_country)
    } else {
        result.geo_country.clone()
    }
}

/// Grapheme clusters are sorted by `SHA256_hex_upper("GeneralsOnline:" + value + ":" + index)` compared ordinally, to match the previous launcher.
/// A scramble that would leave the name unchanged is rotated left by one.
pub fn scramble_characters(value: &str) -> String {
    let characters: Vec<&str> = value.graphemes(true).collect();
    let mut distinct = characters.clone();
    distinct.sort_unstable();
    distinct.dedup();
    if characters.len() < 2 || distinct.len() < 2 {
        return value.to_owned();
    }
    let mut keyed: Vec<(String, &str)> = characters
        .iter()
        .enumerate()
        .map(|(index, character)| {
            let key = crate::platform::fsutil::sha256_hex_upper(
                format!("GeneralsOnline:{value}:{index}").as_bytes(),
            );
            (key, *character)
        })
        .collect();
    // Upper-case hex sorts the same as bytes, so an ordinal sort is enough.
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    let mut scrambled: Vec<&str> = keyed.into_iter().map(|(_, c)| c).collect();
    if scrambled.concat() == value {
        scrambled.rotate_left(1);
    }
    scrambled.concat()
}

/// The user name and the leaf of the profile folder, each once and compared case-insensitively, in that order.
pub fn candidate_names() -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut add = |name: String| {
        if !name.is_empty() && !names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
            names.push(name);
        }
    };
    if let Some(user) = crate::platform::log::current_user_name() {
        add(user);
    }
    let profile = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME"));
    if let Some(leaf) = profile.ok().and_then(|p| {
        p.trim_end_matches(['\\', '/'])
            .rsplit(['\\', '/'])
            .next()
            .map(str::to_owned)
    }) {
        add(leaf);
    }
    names
}

/// Each name longer than one UTF-16 unit is replaced case-insensitively, one name after the other.
pub fn scramble_user_names(text: &str, names: &[String]) -> String {
    let mut text = text.to_owned();
    let mut seen: Vec<&String> = Vec::new();
    for name in names {
        if seen.iter().any(|n| n.eq_ignore_ascii_case(name)) {
            continue;
        }
        seen.push(name);
        if name.encode_utf16().count() <= 1 {
            continue;
        }
        let Ok(pattern) = RegexBuilder::new(&regex::escape(name))
            .case_insensitive(true)
            .build()
        else {
            continue;
        };
        text = pattern
            .replace_all(&text, NoExpand(&scramble_characters(name)))
            .into_owned();
    }
    text
}

fn line(out: &mut String, text: impl AsRef<str>) {
    out.push_str(text.as_ref());
    out.push_str(NEW_LINE);
}

/// `recent_log` comes from the log's `recent_for_report`, and the scramble covers it too.
pub fn build_report(result: &DiagnosticsResult, recent_log: &str, names: &[String]) -> String {
    let r = result;
    let mut out = String::new();
    line(&mut out, "=== Generals Online Diagnostics ===");
    line(
        &mut out,
        format!("Time:         {}", r.timestamp.format("%Y-%m-%d %H:%M:%S")),
    );
    line(
        &mut out,
        "Privacy:      User name characters have been scrambled",
    );
    line(&mut out, "");
    line(&mut out, "--- System information ---");
    line(&mut out, format!("CPU:          {}", r.cpu_name));
    line(&mut out, format!("RAM:          {}", r.ram_amount));
    for adapter in &r.graphics_adapters {
        line(&mut out, format!("GPU:          {}", adapter.name));
        line(
            &mut out,
            format!("  Driver:     {}", adapter.driver_version),
        );
    }
    line(&mut out, format!("Launcher dir: {}", r.launcher_directory));
    line(
        &mut out,
        format!("Game dir:     {}", r.game_install_directory),
    );
    line(
        &mut out,
        format!("Documents:    {}", r.documents_directory_path),
    );
    line(&mut out, "");
    line(&mut out, "--- Installation ---");
    line(
        &mut out,
        format!("Installation: {}", format_check(&r.game_installation)),
    );
    line(
        &mut out,
        format!("Online client:{}", format_check(&r.online_client)),
    );
    line(
        &mut out,
        format!("Updater:      {}", format_check(&r.updater_settings)),
    );
    line(
        &mut out,
        format!("Documents:    {}", format_check(&r.documents_directory)),
    );
    line(
        &mut out,
        format!("Settings:     {}", format_check(&r.settings_files)),
    );
    line(&mut out, format!("Anti-cheat:   {}", r.selected_anti_cheat));
    line(
        &mut out,
        format!("Community patch: {}", format_check(&r.community_patch)),
    );
    line(&mut out, "");
    line(&mut out, "--- System ---");
    line(
        &mut out,
        format!("Windows:      {}", format_check(&r.operating_system)),
    );
    line(
        &mut out,
        format!("Data path:    {}", format_check(&r.path_compatibility)),
    );
    line(
        &mut out,
        format!("Compatibility: {}", format_check(&r.compatibility_settings)),
    );
    if let Some(runtime) = &r.visual_cpp_runtime {
        line(&mut out, format!("Visual C++:   {}", format_check(runtime)));
    }
    if r.geo_success {
        line(
            &mut out,
            format!("Location:     {} - {}", location(r), r.geo_continent),
        );
        line(&mut out, format!("ISP:          {}", r.geo_isp));
        line(&mut out, format!("External IP:  {}", redact_ip(&r.geo_ip)));
    }
    line(&mut out, "");
    line(&mut out, "--- Internet ---");
    let cloudflare = if r.cloudflare_success {
        format!(
            "{}ms avg, {}% loss",
            r.cloudflare_avg_ms, r.cloudflare_loss_percent
        )
    } else {
        "Unreachable".to_owned()
    };
    line(&mut out, format!("Cloudflare:   {cloudflare}"));
    line(
        &mut out,
        format!("Download:     {}", speed_text(r.download_mbps)),
    );
    line(
        &mut out,
        format!("Upload:       {}", speed_text(r.upload_mbps)),
    );
    line(&mut out, "");
    line(&mut out, "--- Game server ---");
    let dns = if r.dns_success {
        format!("OK - {}", r.dns_addresses)
    } else {
        "FAILED".to_owned()
    };
    line(&mut out, format!("DNS:          {dns}"));
    let ping = if r.ping_success {
        format!(
            "{}ms avg (min {} / max {}), {}% loss",
            r.ping_avg_ms, r.ping_min_ms, r.ping_max_ms, r.ping_loss_percent
        )
    } else {
        "Unreachable".to_owned()
    };
    line(&mut out, format!("Ping (ICMP):  {ping}"));
    line(&mut out, format!("Protocol:     {}", r.protocol));
    let http = if r.http_success {
        format!("{}ms", r.http_latency_ms)
    } else {
        "Failed".to_owned()
    };
    line(&mut out, format!("HTTP Latency: {http}"));
    let server = if r.server_online {
        format!(
            "Online - {} players, {} lobbies",
            r.players_online, r.lobbies
        )
    } else {
        "Offline / Unreachable".to_owned()
    };
    line(&mut out, format!("Server:       {server}"));
    line(&mut out, "");
    line(&mut out, "--- Connectivity ---");
    let source = if r.update_source.is_empty() {
        "None available"
    } else {
        &r.update_source
    };
    line(&mut out, format!("Update source: {source}"));
    line(
        &mut out,
        format!("Availability: {}", r.update_source_detail),
    );
    let stun = if r.stun_success {
        format!(
            "OK - {} ({}ms)",
            redact_endpoint(&r.stun_external_endpoint),
            r.stun_latency_ms
        )
    } else {
        "Unreachable".to_owned()
    };
    line(&mut out, format!("STUN:         {stun}"));
    let turn = if r.turn_success {
        format!("OK - {} ({}ms)", r.turn_endpoint, r.turn_latency_ms)
    } else {
        "Unreachable".to_owned()
    };
    line(&mut out, format!("TURN:         {turn}"));
    let _ = write!(
        out,
        "NAT Type:     {} - {}{NEW_LINE}",
        r.nat_type, r.nat_type_detail
    );
    line(&mut out, "");
    if !r.connection_stages.is_empty() {
        connection_stages(&mut out, &r.connection_stages);
        line(&mut out, "");
    }
    line(
        &mut out,
        "--- Recent launcher logs (current session, up to 64 KB) ---",
    );
    line(&mut out, recent_log);
    scramble_user_names(&out, names)
}

/// One line per host and round: its first IPv4 address, then the time of each stage up to the
/// first byte of the reply, or the stage that failed and how.
fn connection_stages(out: &mut String, rounds: &[stages::Round]) {
    line(
        out,
        "--- Connection stages (address, TCP connect, TLS handshake, first byte) ---",
    );
    for (index, round) in rounds.iter().enumerate() {
        line(
            out,
            format!(
                "Round {} at {}:",
                index + 1,
                round.started.format("%H:%M:%S")
            ),
        );
        let neutral = format!("SNI {}", round.neutral.host);
        let rows = round
            .hosts
            .iter()
            .map(|probe| (probe.host.as_str(), probe))
            .chain([(neutral.as_str(), &round.neutral)]);
        for (label, probe) in rows {
            line(
                out,
                format!(
                    "  {label:<23} {:<27} {}",
                    probe.address_text(),
                    probe.stages_text()
                ),
            );
        }
    }
    line(out, format!("Verdict:      {}", stages::verdict(rounds)));
}

/// Formats one decimal place, or "Failed" when nothing was measured.
fn speed_text(mbps: f64) -> String {
    if mbps > 0.0 {
        format!("{mbps:.1} Mbps")
    } else {
        "Failed".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        diagnostics::{CheckStatus, NatType},
        platform::system::GraphicsAdapter,
    };
    use chrono::TimeZone;

    fn crlf(text: &str) -> String {
        text.replace('\n', "\r\n")
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    /// The expected values come from the previous launcher's character scrambling.
    #[test]
    fn scrambles_match_the_csharp_implementation() {
        for (name, expected) in [
            ("alice", "elica"),
            ("ExamplePlayer", "EaxrlaPpyemle"),
            ("Zo\u{eb} M\u{fc}ller", "Zl\u{eb}le\u{fc}r Mo"),
            ("ab", "ba"),
            ("x1", "1x"),
            (
                "\u{65e5}\u{672c}\u{8a9e}\u{30e6}\u{30fc}\u{30b6}\u{30fc}",
                "\u{30fc}\u{65e5}\u{672c}\u{30fc}\u{8a9e}\u{30e6}\u{30b6}",
            ),
            ("John Smith", "mtohnhJ Si"),
            ("Bob", "oBb"),
            // Combining marks stay with their base letter.
            ("e\u{301}a\u{308}b", "e\u{301}ba\u{308}"),
        ] {
            assert_eq!(scramble_characters(name), expected, "{name}");
        }
    }

    #[test]
    fn short_or_uniform_names_are_not_scrambled() {
        assert_eq!(scramble_characters("a"), "a");
        assert_eq!(scramble_characters("aa"), "aa");
        assert_eq!(scramble_characters("zzzz"), "zzzz");
        assert_eq!(scramble_characters(""), "");
        let scrambled = scramble_characters("Zo\u{eb} M\u{fc}ller");
        assert_eq!(scrambled.chars().count(), 10);
        assert_ne!(scrambled, "Zo\u{eb} M\u{fc}ller");
    }

    #[test]
    fn replacement_is_case_insensitive_literal_and_one_name_at_a_time() {
        let text = "C:\\Users\\Alice\\x alice ALICE bob";
        let out = scramble_user_names(text, &names(&["alice", "Alice", "bob", "b"]));
        assert_eq!(
            out,
            "C:\\Users\\elica\\x elica elica oob".replace("oob", &scramble_characters("bob"))
        );
        // Regex metacharacters in a name are literal. `$` is not a group reference.
        let tricky = scramble_user_names("a.b a+b $1", &names(&["a.b"]));
        assert!(tricky.ends_with(" a+b $1"), "{tricky}");
        assert_ne!(tricky, "a.b a+b $1");
        assert_eq!(scramble_user_names("x y", &names(&["x"])), "x y");
        assert_eq!(scramble_user_names("alice", &[]), "alice");
    }

    #[test]
    fn redaction_replaces_only_the_last_octet() {
        assert_eq!(redact_ip("203.0.113.77"), "203.0.113.XXX");
        assert_eq!(redact_ip("2001:db8::1"), "2001:db8::1");
        assert_eq!(redact_ip(""), "");
        assert_eq!(redact_endpoint("203.0.113.77:54321"), "203.0.113.XXX:54321");
        assert_eq!(redact_endpoint("203.0.113.77"), "203.0.113.XXX");
        assert_eq!(redact_endpoint(""), "");
    }

    fn fixture() -> DiagnosticsResult {
        let ok = CheckResult::passed;
        DiagnosticsResult {
            timestamp: chrono::Local
                .with_ymd_and_hms(2026, 3, 14, 9, 26, 53)
                .unwrap(),
            launcher_directory: r"C:\Users\Alice\AppData\Local\GeneralsOnline\Launcher\".into(),
            game_install_directory: r"D:\Games\Command & Conquer Generals - Zero Hour".into(),
            documents_directory_path:
                r"C:\Users\Alice\Documents\Command and Conquer Generals Zero Hour Data".into(),
            cpu_name: "Example CPU 8-Core".into(),
            ram_amount: "31.9 GB".into(),
            graphics_adapters: vec![
                GraphicsAdapter {
                    name: "Example GPU".into(),
                    driver_version: "31.0.15.3623".into(),
                },
                GraphicsAdapter {
                    name: "Example Integrated GPU".into(),
                    driver_version: "Unknown".into(),
                },
            ],
            selected_anti_cheat: "easyanticheat".into(),
            game_installation: ok(r"D:\Games\Command & Conquer Generals - Zero Hour"),
            online_client: ok("240117_QFE2"),
            updater_settings: ok("Valid"),
            documents_directory: ok("Writable"),
            settings_files: CheckResult::warning("Settings have not been created yet"),
            community_patch: ok("Published release v1.2.3"),
            operating_system: ok("Microsoft Windows NT 10.0.26200.0"),
            path_compatibility: ok("Compatible path"),
            compatibility_settings: ok("No harmful settings"),
            visual_cpp_runtime: Some(CheckResult::failed(
                "Visual C++ 2015\u{2013}2022 x86 is missing",
            )),
            dns_success: true,
            dns_addresses: "104.21.4.5, 172.67.1.2, 2606:4700::6815:405".into(),
            cloudflare_success: true,
            cloudflare_avg_ms: 12,
            cloudflare_loss_percent: 0,
            ping_success: true,
            ping_avg_ms: 23,
            ping_min_ms: 10,
            ping_max_ms: 40,
            ping_loss_percent: 25,
            protocol: "HTTP/2.0 \u{b7} primary".into(),
            http_success: true,
            http_latency_ms: 83,
            server_online: true,
            players_online: 1412,
            lobbies: 34,
            speed_test_success: true,
            download_mbps: 94.25,
            upload_mbps: 12.349,
            geo_success: true,
            geo_ip: "203.0.113.77".into(),
            geo_city: "Example City".into(),
            geo_country_code: "US".into(),
            geo_country: "Example Country".into(),
            geo_continent: "North America".into(),
            geo_isp: "Example ISP (alice's home)".into(),
            cdn_success: true,
            update_source: "https://cdn.generals.online/".into(),
            update_source_detail: "Release pointer available".into(),
            stun_success: true,
            stun_latency_ms: 31,
            stun_external_endpoint: "203.0.113.77:54321".into(),
            turn_success: true,
            turn_latency_ms: 29,
            turn_endpoint: "turn.generals.online:3478".into(),
            nat_type: NatType::PortRestrictedCone,
            nat_type_detail: "P2P works with STUN hole-punching".into(),
            connection_stages: Vec::new(),
        }
    }

    const LOG: &str = "2026-03-14T09:26:40.1234567Z [INFO] [Startup] Starting\r\n2026-03-14T09:26:41.0000000Z [WARN] [Network] Stats unavailable for alice at https://api.example/x";

    /// The expected text comes from the previous launcher's report builder and user-name scrambling over the same data.
    #[test]
    fn full_report_matches_the_csharp_output() {
        let report = build_report(&fixture(), LOG, &names(&["Alice", "alice"]));
        assert_eq!(report, crlf(include_str!("testdata/report_full.txt")));
    }

    #[test]
    fn default_result_matches_the_csharp_output() {
        let mut result = DiagnosticsResult {
            timestamp: chrono::Local.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap(),
            ..DiagnosticsResult::default()
        };
        assert_eq!(result.game_installation.status, CheckStatus::Failed);
        let report = build_report(&result, "No launcher events recorded in this session.", &[]);
        assert_eq!(report, crlf(include_str!("testdata/report_defaults.txt")));
        assert!(!report.contains("Location:"));
        result.geo_success = true;
        assert!(build_report(&result, "", &[]).contains("Location:"));
    }

    #[test]
    fn user_names_are_hidden_everywhere_including_the_log() {
        let report = build_report(&fixture(), LOG, &names(&["Alice"]));
        assert!(!report.to_lowercase().contains("alice"));
        assert!(report.contains("Aiecl"));
        assert!(report.contains("203.0.113.XXX:54321"));
        assert!(!report.contains("203.0.113.77"));
        assert!(build_report(&fixture(), LOG, &[]).contains("Alice"));
    }

    /// The section comes after Connectivity and only when the probes ran.
    #[test]
    fn connection_stages_are_listed_per_round_with_a_verdict() {
        use stages::{Failure, HostProbe, Round, Stage};
        use std::net::Ipv4Addr;
        let probe = |host: &str, address: [u8; 4], failure: Option<(Stage, Failure)>| {
            // Whether the probe got past `stage`.
            let past = |stage: Stage| match &failure {
                Some((failed, _)) => (*failed as u8) > (stage as u8),
                None => true,
            };
            HostProbe {
                host: host.into(),
                address: past(Stage::Dns).then(|| Ipv4Addr::from(address)),
                tcp_ms: past(Stage::Tcp).then_some(73),
                tls_ms: past(Stage::Tls).then_some(151),
                first_byte_ms: failure.is_none().then_some(88),
                status: failure.is_none().then_some(200),
                failure,
            }
        };
        let cf = [104, 21, 34, 221];
        let ours = [93, 177, 67, 242];
        let stall = || Some((Stage::Tls, Failure::TimedOut { after_ms: 10_000 }));
        let neutral = HostProbe {
            first_byte_ms: None,
            status: None,
            ..probe("www.cloudflare.com", cf, None)
        };
        let at = |second| {
            chrono::Local
                .with_ymd_and_hms(2026, 3, 14, 9, 27, second)
                .unwrap()
        };
        let mut result = fixture();
        result.connection_stages = vec![
            Round {
                started: at(0),
                hosts: vec![
                    probe("login.generals.online", cf, stall()),
                    probe("api.go.oldanal.com", ours, None),
                    probe(
                        "cdn.go.oldanal.com",
                        ours,
                        Some((Stage::Dns, Failure::NoAddress)),
                    ),
                ],
                neutral: neutral.clone(),
            },
            Round {
                started: at(15),
                hosts: vec![
                    probe("login.generals.online", cf, None),
                    probe(
                        "api.go.oldanal.com",
                        ours,
                        Some((Stage::Tcp, Failure::Reset)),
                    ),
                    probe(
                        "cdn.go.oldanal.com",
                        ours,
                        Some((Stage::Dns, Failure::NoAddress)),
                    ),
                ],
                neutral,
            },
        ];
        let report = build_report(&result, LOG, &[]);
        let start = report.find("--- Connection stages").unwrap();
        let end = report.find("--- Recent launcher logs").unwrap();
        assert!(report[..start].ends_with("hole-punching\r\n\r\n"));
        assert_eq!(
            &report[start..end],
            crlf(include_str!("testdata/report_stages.txt"))
        );
    }

    #[test]
    fn candidate_names_are_unique_and_non_trivial() {
        let names = candidate_names();
        for (i, a) in names.iter().enumerate() {
            assert!(!a.is_empty());
            assert!(names.iter().skip(i + 1).all(|b| !a.eq_ignore_ascii_case(b)));
        }
    }

    #[test]
    fn speeds_use_one_decimal_with_a_dot() {
        assert_eq!(speed_text(94.25), "94.2 Mbps");
        assert_eq!(speed_text(12.349), "12.3 Mbps");
        assert_eq!(speed_text(10.0), "10.0 Mbps");
        assert_eq!(speed_text(0.0), "Failed");
    }

    #[test]
    fn location_prefers_the_state_only_for_the_us() {
        let mut r = fixture();
        assert_eq!(location(&r), "Example City, Example Country");
        r.geo_city = String::new();
        assert_eq!(location(&r), "Example Country");
        r.geo_country_code = "DE".into();
        r.geo_city = "Berlin".into();
        r.geo_country = "Germany".into();
        assert_eq!(location(&r), "Germany");
    }
}
