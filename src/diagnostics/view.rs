//! The rows of the Options > Troubleshooting list (the `UpdateDiagnosticsUI` half of the WPF
//! page): titles and values in English or German, a tone and a status per row, with the
//! C# colour thresholds and user-name scrambling.

use super::{CheckResult, CheckStatus, DiagnosticsResult, NatType, report};
use crate::app_state::Language;

/// One row. `header` is non-empty on the first row of a group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub header: String,
    pub title: String,
    pub detail: String,
    /// "OK", "Review", "Problem", "Checking", or empty for plain information.
    pub status: String,
    /// `green`, `tan`, `danger`, or `muted` (information and pending rows).
    pub tone: &'static str,
}

fn pick<'a>(language: Language, en: &'a str, de: &'a str) -> &'a str {
    if language == Language::German { de } else { en }
}

/// Latency colours: green up to 60 ms, tan up to 150 ms, else danger.
pub fn latency_tone(ms: u32) -> &'static str {
    if ms <= 60 {
        "green"
    } else if ms <= 150 {
        "tan"
    } else {
        "danger"
    }
}

/// Packet loss: green for none, tan below 25 %, else danger.
pub fn loss_tone(percent: u32) -> &'static str {
    if percent == 0 {
        "green"
    } else if percent < 25 {
        "tan"
    } else {
        "danger"
    }
}

/// Throughput: green from 10 Mbps, tan from 1 Mbps, else danger.
pub fn speed_tone(mbps: f64) -> &'static str {
    if mbps >= 10.0 {
        "green"
    } else if mbps >= 1.0 {
        "tan"
    } else {
        "danger"
    }
}

fn check_tone(check: &CheckResult) -> &'static str {
    match check.status {
        CheckStatus::Passed => "green",
        CheckStatus::Warning => "tan",
        CheckStatus::Failed => "danger",
    }
}

fn status_text(tone: &str, language: Language) -> &'static str {
    match tone {
        "green" => "OK",
        "tan" => pick(language, "Review", "Pr\u{fc}fen"),
        "danger" => "Problem",
        _ => "",
    }
}

/// `scheme://host` of a source URL.
fn source_label(source: &str) -> String {
    match url::Url::parse(source) {
        Ok(url) => format!("{}://{}", url.scheme(), url.host_str().unwrap_or_default()),
        Err(_) => source.to_owned(),
    }
}

struct Builder<'a> {
    rows: Vec<Row>,
    pending: bool,
    language: Language,
    names: &'a [String],
    header: Option<&'static str>,
}

impl Builder<'_> {
    fn group(&mut self, en: &'static str, de: &'static str) {
        self.header = Some(pick(self.language, en, de));
    }

    fn push(&mut self, title: &str, detail: String, tone: &'static str) {
        let (detail, status, tone) = if self.pending {
            (
                pick(
                    self.language,
                    "checking\u{2026}",
                    "wird gepr\u{fc}ft\u{2026}",
                )
                .to_owned(),
                pick(self.language, "Checking", "Pr\u{fc}fung").to_owned(),
                "muted",
            )
        } else {
            (detail, status_text(tone, self.language).to_owned(), tone)
        };
        self.rows.push(Row {
            header: self.header.take().unwrap_or_default().to_owned(),
            title: title.to_owned(),
            detail,
            status,
            tone,
        });
    }

    /// Plain information: no pill, "Unknown" for blank values.
    fn info(&mut self, title: &str, value: &str) {
        let known = !value.trim().is_empty() && !value.eq_ignore_ascii_case("Unknown");
        let value = if known {
            value.to_owned()
        } else {
            pick(self.language, "Unknown", "Unbekannt").to_owned()
        };
        self.push(title, value, "muted");
    }

    fn check(&mut self, title: &str, check: &CheckResult) {
        let detail = report::scramble_user_names(&check.detail, self.names);
        self.push(title, detail, check_tone(check));
    }
}

fn nat_row(result: &DiagnosticsResult) -> (String, &'static str) {
    let detail = &result.nat_type_detail;
    match result.nat_type {
        NatType::Open => (format!("Open - {detail}"), "green"),
        NatType::FullCone => (format!("Full Cone - {detail}"), "green"),
        NatType::RestrictedCone => (format!("Restricted - {detail}"), "green"),
        NatType::PortRestrictedCone => (format!("Port Restricted Cone - {detail}"), "tan"),
        NatType::Symmetric => (format!("Symmetric - {detail}"), "danger"),
        NatType::Unknown => (format!("Unknown - {detail}"), "muted"),
    }
}

/// All rows in WPF order. `None` produces the pending list shown while the checks run.
pub fn rows(result: Option<&DiagnosticsResult>, names: &[String], language: Language) -> Vec<Row> {
    let default = DiagnosticsResult::default();
    let r = result.unwrap_or(&default);
    let mut b = Builder {
        rows: Vec::new(),
        pending: result.is_none(),
        language,
        names,
        header: None,
    };
    let de = language == Language::German;
    let scrambled = |text: &str| report::scramble_user_names(text, names);

    b.group("RUN", "LAUF");
    b.info(
        pick(language, "Completed", "Abgeschlossen"),
        &r.timestamp.format("%Y-%m-%d %H:%M:%S").to_string(),
    );

    b.group("SYSTEM INFORMATION", "SYSTEMINFORMATIONEN");
    b.info(pick(language, "Processor", "Prozessor"), &r.cpu_name);
    b.info(pick(language, "Memory", "Arbeitsspeicher"), &r.ram_amount);
    let graphics = pick(language, "Graphics", "Grafik");
    if r.graphics_adapters.is_empty() {
        b.info(
            graphics,
            pick(language, "Unavailable", "Nicht verf\u{fc}gbar"),
        );
    }
    for adapter in &r.graphics_adapters {
        b.info(
            graphics,
            &format!(
                "{} \u{b7} {} {}",
                adapter.name,
                pick(language, "Driver", "Treiber"),
                adapter.driver_version
            ),
        );
    }
    b.info(
        pick(language, "Launcher folder", "Launcher-Ordner"),
        &scrambled(&r.launcher_directory),
    );
    b.info(
        pick(language, "Game folder", "Spielordner"),
        &scrambled(&r.game_install_directory),
    );
    b.info(
        pick(language, "Documents folder path", "Dokumentenordner-Pfad"),
        &scrambled(&r.documents_directory_path),
    );

    b.group("INSTALLATION", "INSTALLATION");
    b.check(
        pick(
            language,
            "Generals Online installation",
            "Generals-Online-Installation",
        ),
        &r.game_installation,
    );
    b.check(
        pick(language, "Generals Online client", "Generals-Online-Client"),
        &r.online_client,
    );
    b.check(
        pick(language, "Updater settings", "Updater-Einstellungen"),
        &r.updater_settings,
    );
    b.check(
        pick(language, "Documents folder", "Dokumentenordner"),
        &r.documents_directory,
    );
    b.check(
        pick(language, "Settings files", "Einstellungsdateien"),
        &r.settings_files,
    );
    b.info(
        pick(language, "Anti-cheat provider", "Anti-Cheat-Anbieter"),
        &r.selected_anti_cheat,
    );
    b.check(
        pick(language, "Community Data Patch", "Community-Daten-Patch"),
        &r.community_patch,
    );
    b.check(
        pick(language, "Managed maps", "Verwaltete Karten"),
        &r.managed_maps,
    );
    b.push(
        "Zero Hour MapCache.ini",
        format!(
            "{}  \u{b7}  {}",
            scrambled(&r.map_cache.detail),
            scrambled(&r.map_cache_path)
        ),
        check_tone(&r.map_cache),
    );

    b.group("SYSTEM", "SYSTEM");
    b.check("Windows", &r.operating_system);
    b.check(
        pick(
            language,
            "Data path compatibility",
            "Pfadkompatibilit\u{e4}t",
        ),
        &r.path_compatibility,
    );
    b.check(
        pick(language, "Visual C++ runtime", "Visual-C++-Laufzeit"),
        &r.visual_cpp_runtime,
    );

    b.group("INTERNET", "INTERNET");
    if r.geo_success {
        let mut place = report::location(r);
        if !r.geo_continent.is_empty() {
            place.push_str(&format!(" - {}", r.geo_continent));
        }
        b.info(
            pick(language, "Approximate location", "Ungef\u{e4}hrer Standort"),
            &place,
        );
        b.info(
            pick(language, "Internet provider", "Internetanbieter"),
            &r.geo_isp,
        );
        b.info(
            pick(language, "External IP", "Externe IP"),
            &report::redact_ip(&r.geo_ip),
        );
    } else {
        b.info(
            pick(language, "Approximate location", "Ungef\u{e4}hrer Standort"),
            "Unknown",
        );
        b.info(
            pick(language, "Internet provider", "Internetanbieter"),
            "Unknown",
        );
        b.info(pick(language, "External IP", "Externe IP"), "Unknown");
    }
    if r.cloudflare_success {
        b.push(
            "Cloudflare",
            format!(
                "{}ms avg  {}% loss",
                r.cloudflare_avg_ms, r.cloudflare_loss_percent
            ),
            loss_tone(r.cloudflare_loss_percent),
        );
    } else {
        b.push(
            "Cloudflare",
            pick(language, "Unreachable", "Nicht erreichbar").to_owned(),
            "danger",
        );
    }
    let failed = pick(language, "Failed", "Fehlgeschlagen").to_owned();
    for (title, mbps) in [
        (
            pick(language, "Download speed", "Download-Geschwindigkeit"),
            r.download_mbps,
        ),
        (
            pick(language, "Upload speed", "Upload-Geschwindigkeit"),
            r.upload_mbps,
        ),
    ] {
        if mbps > 0.0 {
            b.push(title, format!("{mbps:.1} Mbps"), speed_tone(mbps));
        } else {
            b.push(title, failed.clone(), "danger");
        }
    }

    b.group("GAME SERVER", "SPIELSERVER");
    if r.dns_success {
        b.push(
            pick(language, "DNS resolution", "DNS-Aufl\u{f6}sung"),
            r.dns_addresses.clone(),
            "green",
        );
    } else {
        b.push(
            pick(language, "DNS resolution", "DNS-Aufl\u{f6}sung"),
            pick(
                language,
                "Resolution failed",
                "Aufl\u{f6}sung fehlgeschlagen",
            )
            .to_owned(),
            "danger",
        );
    }
    if r.ping_success {
        b.push(
            pick(language, "Server ping", "Server-Ping"),
            format!(
                "{}ms avg  (min {} / max {})  {}% loss",
                r.ping_avg_ms, r.ping_min_ms, r.ping_max_ms, r.ping_loss_percent
            ),
            latency_tone(r.ping_avg_ms),
        );
    } else {
        b.push(
            pick(language, "Server ping", "Server-Ping"),
            pick(
                language,
                "Unreachable (ICMP may be blocked)",
                "Nicht erreichbar (ICMP evtl. blockiert)",
            )
            .to_owned(),
            "danger",
        );
    }
    b.info(pick(language, "Protocol", "Protokoll"), &r.protocol);
    if r.http_success {
        b.push(
            pick(language, "HTTP latency", "HTTP-Latenz"),
            format!("{}ms", r.http_latency_ms),
            latency_tone(r.http_latency_ms),
        );
    } else {
        b.push(
            pick(language, "HTTP latency", "HTTP-Latenz"),
            pick(language, "Request failed", "Anfrage fehlgeschlagen").to_owned(),
            "danger",
        );
    }
    if r.server_online {
        let (online, players, lobbies) = if de {
            ("Online", "Spieler", "Lobbys")
        } else {
            ("Online", "players", "lobbies")
        };
        b.push(
            pick(language, "Server status", "Serverstatus"),
            format!(
                "{online} - {} {players}  \u{2022}  {} {lobbies}",
                r.players_online, r.lobbies
            ),
            "green",
        );
    } else {
        let detail = if r.http_success {
            pick(
                language,
                "Degraded (HTTP error)",
                "Eingeschr\u{e4}nkt (HTTP-Fehler)",
            )
        } else {
            pick(
                language,
                "Offline / Unreachable",
                "Offline / nicht erreichbar",
            )
        };
        b.push(
            pick(language, "Server status", "Serverstatus"),
            detail.to_owned(),
            "danger",
        );
    }

    b.group("CONNECTIVITY", "VERBINDUNG");
    if r.cdn_success {
        b.push(
            pick(language, "Update source", "Update-Quelle"),
            format!(
                "{}  \u{b7}  {}",
                source_label(&r.update_source),
                pick(language, "Available", "Verf\u{fc}gbar")
            ),
            "green",
        );
    } else {
        b.push(
            pick(language, "Update source", "Update-Quelle"),
            r.update_source_detail.clone(),
            "danger",
        );
    }
    let unreachable = pick(language, "Unreachable", "Nicht erreichbar").to_owned();
    if r.stun_success {
        b.push(
            "STUN",
            format!(
                "{}ms  ({})",
                r.stun_latency_ms,
                report::redact_endpoint(&r.stun_external_endpoint)
            ),
            latency_tone(r.stun_latency_ms),
        );
    } else {
        b.push("STUN", unreachable.clone(), "danger");
    }
    if r.turn_success {
        b.push(
            "TURN",
            format!("{}ms  ({})", r.turn_latency_ms, r.turn_endpoint),
            latency_tone(r.turn_latency_ms),
        );
    } else {
        b.push("TURN", unreachable, "danger");
    }
    let (nat, tone) = nat_row(r);
    b.push(pick(language, "NAT type", "NAT-Typ"), nat, tone);
    b.rows
}

/// `Checks complete. ...` for a finished run (English or German).
pub fn summary(result: &DiagnosticsResult, language: Language) -> String {
    let issues = result.issue_count();
    match (language, issues) {
        (Language::English, 0) => "Checks complete. No issues detected.".to_owned(),
        (Language::English, 1) => "Checks complete. 1 check needs review below.".to_owned(),
        (Language::English, n) => format!("Checks complete. {n} checks need review below."),
        (Language::German, 0) => "Pr\u{fc}fung abgeschlossen. Keine Probleme gefunden.".to_owned(),
        (Language::German, 1) => {
            "Pr\u{fc}fung abgeschlossen. 1 Pr\u{fc}fung braucht Aufmerksamkeit.".to_owned()
        }
        (Language::German, n) => {
            format!("Pr\u{fc}fung abgeschlossen. {n} Pr\u{fc}fungen brauchen Aufmerksamkeit.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::GraphicsAdapter;

    fn healthy() -> DiagnosticsResult {
        DiagnosticsResult {
            launcher_directory: r"C:\Users\Alice\Launcher\".into(),
            game_install_directory: r"D:\Games\Zero Hour".into(),
            documents_directory_path: r"C:\Users\Alice\Documents\Data".into(),
            cpu_name: "CPU".into(),
            ram_amount: "16.0 GB".into(),
            graphics_adapters: vec![GraphicsAdapter {
                name: "GPU".into(),
                driver_version: "1.2".into(),
            }],
            game_installation: CheckResult::passed("D:\\Games"),
            online_client: CheckResult::passed("240117"),
            updater_settings: CheckResult::passed("Valid"),
            documents_directory: CheckResult::passed("Writable"),
            settings_files: CheckResult::passed("Valid JSON"),
            community_patch: CheckResult::passed("Published release v1"),
            managed_maps: CheckResult::passed("All managed map files are present"),
            map_cache: CheckResult::passed("Zero Hour MapCache.ini is healthy"),
            map_cache_path: r"C:\Users\Alice\Documents\Data\Maps\MapCache.ini".into(),
            operating_system: CheckResult::passed("Windows"),
            path_compatibility: CheckResult::passed("Compatible path"),
            visual_cpp_runtime: CheckResult::passed("Installed"),
            dns_success: true,
            dns_addresses: "1.2.3.4".into(),
            cloudflare_success: true,
            cloudflare_avg_ms: 12,
            ping_success: true,
            ping_avg_ms: 40,
            ping_min_ms: 30,
            ping_max_ms: 50,
            protocol: "HTTP/2.0 \u{b7} primary".into(),
            http_success: true,
            http_latency_ms: 80,
            server_online: true,
            players_online: 5,
            lobbies: 2,
            speed_test_success: true,
            download_mbps: 90.0,
            upload_mbps: 5.0,
            geo_success: true,
            geo_ip: "203.0.113.77".into(),
            geo_country: "Germany".into(),
            geo_country_code: "DE".into(),
            geo_continent: "Europe".into(),
            geo_isp: "ISP".into(),
            cdn_success: true,
            update_source: "https://cdn.example.com/path/".into(),
            update_source_detail: "Manifest and package available".into(),
            stun_success: true,
            stun_latency_ms: 20,
            stun_external_endpoint: "203.0.113.77:5000".into(),
            turn_success: true,
            turn_latency_ms: 200,
            turn_endpoint: "turn.example:3478".into(),
            nat_type: NatType::FullCone,
            nat_type_detail: "best".into(),
            ..DiagnosticsResult::default()
        }
    }

    fn find<'a>(rows: &'a [Row], title: &str) -> &'a Row {
        rows.iter()
            .find(|r| r.title == title)
            .unwrap_or_else(|| panic!("{title}"))
    }

    #[test]
    fn thresholds_match_the_wpf_page() {
        assert_eq!(
            [
                latency_tone(60),
                latency_tone(61),
                latency_tone(150),
                latency_tone(151)
            ],
            ["green", "tan", "tan", "danger"]
        );
        assert_eq!(
            [loss_tone(0), loss_tone(1), loss_tone(24), loss_tone(25)],
            ["green", "tan", "tan", "danger"]
        );
        assert_eq!(
            [
                speed_tone(10.0),
                speed_tone(9.99),
                speed_tone(1.0),
                speed_tone(0.99)
            ],
            ["green", "tan", "tan", "danger"]
        );
    }

    #[test]
    fn healthy_rows_and_groups() {
        let rows = rows(Some(&healthy()), &[], Language::English);
        let headers: Vec<&str> = rows
            .iter()
            .filter(|r| !r.header.is_empty())
            .map(|r| r.header.as_str())
            .collect();
        assert_eq!(
            headers,
            [
                "RUN",
                "SYSTEM INFORMATION",
                "INSTALLATION",
                "SYSTEM",
                "INTERNET",
                "GAME SERVER",
                "CONNECTIVITY"
            ]
        );
        assert_eq!(rows.len(), 34);
        assert_eq!(find(&rows, "Download speed").detail, "90.0 Mbps");
        assert_eq!(find(&rows, "Server ping").tone, "green");
        assert_eq!(
            find(&rows, "Server ping").detail,
            "40ms avg  (min 30 / max 50)  0% loss"
        );
        assert_eq!(find(&rows, "TURN").tone, "danger", "200 ms is slow");
        assert_eq!(find(&rows, "TURN").status, "Problem");
        assert_eq!(find(&rows, "STUN").detail, "20ms  (203.0.113.XXX:5000)");
        assert_eq!(
            find(&rows, "Server status").detail,
            "Online - 5 players  \u{2022}  2 lobbies"
        );
        assert_eq!(
            find(&rows, "Update source").detail,
            "https://cdn.example.com  \u{b7}  Available"
        );
        assert_eq!(find(&rows, "NAT type").detail, "Full Cone - best");
        assert_eq!(find(&rows, "External IP").detail, "203.0.113.XXX");
        assert_eq!(
            find(&rows, "Approximate location").detail,
            "Germany - Europe"
        );
        let info = find(&rows, "Processor");
        assert_eq!((info.tone, info.status.as_str()), ("muted", ""));
    }

    #[test]
    fn user_names_are_scrambled_in_paths() {
        let rows = rows(Some(&healthy()), &["Alice".to_owned()], Language::English);
        for title in ["Launcher folder", "Documents folder path"] {
            assert!(!find(&rows, title).detail.contains("Alice"), "{title}");
        }
        assert!(
            find(&rows, "Zero Hour MapCache.ini")
                .detail
                .contains("  \u{b7}  C:\\Users\\")
        );
        assert!(
            !find(&rows, "Zero Hour MapCache.ini")
                .detail
                .contains("Alice")
        );
    }

    #[test]
    fn failures_use_the_wpf_wording() {
        let mut r = healthy();
        r.dns_success = false;
        r.ping_success = false;
        r.http_success = false;
        r.server_online = false;
        r.cdn_success = false;
        r.update_source_detail = "No update source has an available manifest and package".into();
        r.stun_success = false;
        r.turn_success = false;
        r.cloudflare_success = false;
        r.download_mbps = 0.0;
        r.geo_success = false;
        r.nat_type = NatType::Symmetric;
        let rows = rows(Some(&r), &[], Language::English);
        assert_eq!(find(&rows, "DNS resolution").detail, "Resolution failed");
        assert_eq!(
            find(&rows, "Server ping").detail,
            "Unreachable (ICMP may be blocked)"
        );
        assert_eq!(find(&rows, "HTTP latency").detail, "Request failed");
        assert_eq!(find(&rows, "Server status").detail, "Offline / Unreachable");
        assert_eq!(
            find(&rows, "Update source").detail,
            "No update source has an available manifest and package"
        );
        assert_eq!(find(&rows, "Download speed").detail, "Failed");
        assert_eq!(find(&rows, "Cloudflare").detail, "Unreachable");
        assert_eq!(find(&rows, "External IP").detail, "Unknown");
        assert_eq!(find(&rows, "NAT type").tone, "danger");
        // An HTTP answer without the server counts as degraded.
        let mut degraded = healthy();
        degraded.server_online = false;
        let rows = super::rows(Some(&degraded), &[], Language::English);
        assert_eq!(find(&rows, "Server status").detail, "Degraded (HTTP error)");
    }

    #[test]
    fn pending_rows_while_running_and_german_text() {
        let pending = rows(None, &[], Language::German);
        assert_eq!(pending.len(), 34);
        assert!(
            pending
                .iter()
                .all(|r| r.tone == "muted" && r.detail == "wird gepr\u{fc}ft\u{2026}")
        );
        assert_eq!(pending[0].header, "LAUF");
        let done = rows(Some(&healthy()), &[], Language::German);
        assert_eq!(find(&done, "Prozessor").detail, "CPU");
        assert_eq!(find(&done, "Server-Ping").status, "OK");
        let mut r = healthy();
        r.ping_avg_ms = 100;
        assert_eq!(
            find(&rows(Some(&r), &[], Language::German), "Server-Ping").status,
            "Pr\u{fc}fen"
        );
    }

    #[test]
    fn summary_text() {
        let mut r = healthy();
        r.timestamp = chrono::Local::now();
        // The healthy fixture still has the speed test flag unset.
        r.speed_test_success = true;
        assert_eq!(
            summary(&r, Language::English),
            "Checks complete. No issues detected."
        );
        r.stun_success = false;
        assert_eq!(
            summary(&r, Language::English),
            "Checks complete. 1 check needs review below."
        );
        r.turn_success = false;
        assert_eq!(
            summary(&r, Language::English),
            "Checks complete. 2 checks need review below."
        );
        assert!(summary(&r, Language::German).contains("2 Pr\u{fc}fungen"));
    }
}
