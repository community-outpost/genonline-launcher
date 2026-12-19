//! Every network check has its own timeout so a hung endpoint cannot stall the run.
//! Dropping or aborting the future of `run` cancels the whole run.

pub mod bundle;
pub mod icmp;
pub mod net;
pub mod report;
pub mod stages;
pub mod stun;
pub mod system_logs;
pub mod view;

use crate::{
    game::{patch::PatchDetector, version},
    online::api::StatsClient,
    platform::{
        fsutil, log,
        system::{self, GraphicsAdapter},
        vcruntime::{RuntimeReading, RuntimeStatus, RuntimeVersion},
    },
    settings::config::UpdaterSettings,
};
use chrono::{DateTime, Local};
use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

pub const GAME_API_HOST: &str = "api.generals.online";
pub const CLOUDFLARE_IP: &str = "1.1.1.1";
pub const PING_COUNT: u32 = 4;

/// Outer per-check time limits, so one stuck check cannot block the run.
pub const DNS_TIMEOUT: Duration = Duration::from_secs(10);
pub const PING_TIMEOUT: Duration = Duration::from_secs(15);
pub const GEO_TIMEOUT: Duration = Duration::from_secs(12);
pub const PATCH_TIMEOUT: Duration = Duration::from_secs(45);
pub const HTTP_TIMEOUT: Duration = Duration::from_secs(25);
pub const CDN_TIMEOUT: Duration = Duration::from_secs(40);
pub const STUN_TIMEOUT: Duration = Duration::from_secs(15);
pub const TURN_TIMEOUT: Duration = Duration::from_secs(10);
pub const SPEED_TIMEOUT: Duration = Duration::from_secs(30);
/// Two rounds of at most four 10 s stages each, and the gap between them.
pub const STAGES_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckStatus {
    Passed,
    Warning,
    Failed,
}

impl fmt::Display for CheckStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Passed => "Passed",
            Self::Warning => "Warning",
            Self::Failed => "Failed",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckResult {
    pub status: CheckStatus,
    pub detail: String,
}

impl CheckResult {
    pub fn passed(detail: impl Into<String>) -> Self {
        Self::of(CheckStatus::Passed, detail)
    }

    pub fn warning(detail: impl Into<String>) -> Self {
        Self::of(CheckStatus::Warning, detail)
    }

    pub fn failed(detail: impl Into<String>) -> Self {
        Self::of(CheckStatus::Failed, detail)
    }

    fn of(status: CheckStatus, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: detail.into(),
        }
    }

    fn not_checked(status: CheckStatus) -> Self {
        Self::of(status, "Not checked")
    }
}

/// `Display` is the variant name, which the report prints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NatType {
    #[default]
    Unknown,
    Open,
    FullCone,
    RestrictedCone,
    PortRestrictedCone,
    Symmetric,
}

impl fmt::Display for NatType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unknown => "Unknown",
            Self::Open => "Open",
            Self::FullCone => "FullCone",
            Self::RestrictedCone => "RestrictedCone",
            Self::PortRestrictedCone => "PortRestrictedCone",
            Self::Symmetric => "Symmetric",
        })
    }
}

#[derive(Clone, Debug)]
pub struct DiagnosticsResult {
    pub timestamp: DateTime<Local>,
    pub launcher_directory: String,
    pub game_install_directory: String,
    pub documents_directory_path: String,
    pub cpu_name: String,
    pub ram_amount: String,
    pub graphics_adapters: Vec<GraphicsAdapter>,
    pub selected_anti_cheat: String,

    pub game_installation: CheckResult,
    pub online_client: CheckResult,
    pub updater_settings: CheckResult,
    pub documents_directory: CheckResult,
    pub settings_files: CheckResult,
    pub community_patch: CheckResult,
    pub operating_system: CheckResult,
    pub path_compatibility: CheckResult,
    pub compatibility_settings: CheckResult,
    /// `None` where the client needs no runtime.
    pub visual_cpp_runtime: Option<CheckResult>,

    pub dns_success: bool,
    pub dns_addresses: String,
    pub cloudflare_success: bool,
    pub cloudflare_avg_ms: u32,
    pub cloudflare_loss_percent: u32,
    pub ping_success: bool,
    pub ping_avg_ms: u32,
    pub ping_min_ms: u32,
    pub ping_max_ms: u32,
    pub ping_loss_percent: u32,
    pub protocol: String,
    pub http_success: bool,
    pub http_latency_ms: u32,
    pub server_online: bool,
    pub players_online: i32,
    pub lobbies: i32,
    pub speed_test_success: bool,
    pub download_mbps: f64,
    pub upload_mbps: f64,
    pub geo_success: bool,
    pub geo_ip: String,
    pub geo_city: String,
    pub geo_country_code: String,
    pub geo_country: String,
    pub geo_continent: String,
    pub geo_isp: String,
    pub cdn_success: bool,
    pub update_source: String,
    pub update_source_detail: String,
    pub stun_success: bool,
    pub stun_latency_ms: u32,
    pub stun_external_endpoint: String,
    pub turn_success: bool,
    pub turn_latency_ms: u32,
    pub turn_endpoint: String,
    pub nat_type: NatType,
    pub nat_type_detail: String,
    /// Each round of the per-stage connection probes, empty when they did not run.
    pub connection_stages: Vec<stages::Round>,
}

impl Default for DiagnosticsResult {
    fn default() -> Self {
        Self {
            timestamp: Local::now(),
            launcher_directory: String::new(),
            game_install_directory: String::new(),
            documents_directory_path: String::new(),
            cpu_name: "Unknown".into(),
            ram_amount: "Unknown".into(),
            graphics_adapters: Vec::new(),
            selected_anti_cheat: "Not configured".into(),
            game_installation: CheckResult::not_checked(CheckStatus::Failed),
            online_client: CheckResult::not_checked(CheckStatus::Failed),
            updater_settings: CheckResult::not_checked(CheckStatus::Failed),
            documents_directory: CheckResult::not_checked(CheckStatus::Failed),
            settings_files: CheckResult::not_checked(CheckStatus::Warning),
            community_patch: CheckResult::not_checked(CheckStatus::Warning),
            operating_system: CheckResult::not_checked(CheckStatus::Failed),
            path_compatibility: CheckResult::not_checked(CheckStatus::Warning),
            compatibility_settings: CheckResult::not_checked(CheckStatus::Warning),
            visual_cpp_runtime: Some(CheckResult::not_checked(CheckStatus::Failed)),
            dns_success: false,
            dns_addresses: String::new(),
            cloudflare_success: false,
            cloudflare_avg_ms: 0,
            cloudflare_loss_percent: 0,
            ping_success: false,
            ping_avg_ms: 0,
            ping_min_ms: 0,
            ping_max_ms: 0,
            ping_loss_percent: 0,
            protocol: "Unknown".into(),
            http_success: false,
            http_latency_ms: 0,
            server_online: false,
            players_online: 0,
            lobbies: 0,
            speed_test_success: false,
            download_mbps: 0.0,
            upload_mbps: 0.0,
            geo_success: false,
            geo_ip: String::new(),
            geo_city: String::new(),
            geo_country_code: String::new(),
            geo_country: String::new(),
            geo_continent: String::new(),
            geo_isp: String::new(),
            cdn_success: false,
            update_source: String::new(),
            update_source_detail: "Not checked".into(),
            stun_success: false,
            stun_latency_ms: 0,
            stun_external_endpoint: String::new(),
            turn_success: false,
            turn_latency_ms: 0,
            turn_endpoint: String::new(),
            nat_type: NatType::Unknown,
            nat_type_detail: String::new(),
            connection_stages: Vec::new(),
        }
    }
}

impl DiagnosticsResult {
    /// The stats API counts twice, through `http_success` and `server_online`.
    pub fn issue_count(&self) -> usize {
        let local = [
            &self.game_installation,
            &self.online_client,
            &self.updater_settings,
            &self.documents_directory,
            &self.settings_files,
            &self.operating_system,
            &self.path_compatibility,
            &self.compatibility_settings,
            &self.community_patch,
        ]
        .into_iter()
        .chain(&self.visual_cpp_runtime)
        .filter(|check| check.status != CheckStatus::Passed)
        .count();
        let network = [
            self.dns_success,
            self.cloudflare_success,
            self.ping_success,
            self.http_success,
            self.server_online,
            self.cdn_success,
            self.stun_success,
            self.turn_success,
            self.speed_test_success,
        ]
        .iter()
        .filter(|passed| !**passed)
        .count();
        local + network
    }
}

/// The endpoints default to the real services, and tests override what they need.
pub struct Context {
    /// The folder of the client Play runs: the new client's game folder or the retail folder.
    pub game_dir: PathBuf,
    /// The executable that Play runs.
    pub client_exe: PathBuf,
    /// Every exe of the launcher in the game folders, whose compatibility settings are checked.
    pub game_exes: Vec<PathBuf>,
    /// The release of the new client from its install record.
    pub client_release: Option<String>,
    pub documents_data: PathBuf,
    pub launcher_dir: PathBuf,
    pub updater: UpdaterSettings,
    pub client_json: PathBuf,
    pub launcher_json: PathBuf,
    pub patch: Arc<PatchDetector>,
    /// The game folder whose data packs the new client loads; `None` without a new client.
    pub patch_folder: Option<PathBuf>,
    /// The release the channel's pack feed installed last.
    pub patch_release: Option<String>,
    /// The active profile loads the community patch.
    pub patch_wanted: bool,
    /// `None` means the HTTP client could not be created, so the HTTP check fails.
    pub stats: Option<Arc<StatsClient>>,
    pub system: Arc<dyn system::SystemInfo>,
    pub endpoints: net::Endpoints,
}

async fn bounded<T>(limit: Duration, name: &str, check: impl Future<Output = T>, fallback: T) -> T {
    match tokio::time::timeout(limit, check).await {
        Ok(value) => value,
        Err(_) => {
            log::warning("Diagnostics", &format!("{name} check timed out"));
            fallback
        }
    }
}

pub async fn run(context: Arc<Context>) -> DiagnosticsResult {
    let mut result = DiagnosticsResult::default();
    log::info("Diagnostics", "Checks started");
    {
        let context = context.clone();
        let local = tokio::task::spawn_blocking(move || {
            let mut result = DiagnosticsResult::default();
            run_local_checks(&context, &mut result);
            result
        })
        .await;
        match local {
            Ok(local) => result = local,
            Err(error) => log::warning("Diagnostics", &format!("Local checks failed: {error}")),
        }
    }
    let endpoints = &context.endpoints;

    // The stage probes run before the speed test, which would slow every handshake down.
    let (dns, cloudflare, geo, patch, connection_stages) = tokio::join!(
        bounded(
            DNS_TIMEOUT,
            "DNS",
            net::check_dns(&endpoints.game_api_host),
            net::DnsResult::failed("Timed out")
        ),
        bounded(
            PING_TIMEOUT,
            "Cloudflare ping",
            icmp::check_ping(&endpoints.cloudflare_host, PING_COUNT),
            icmp::PingResult::unreachable()
        ),
        bounded(
            GEO_TIMEOUT,
            "Geolocation",
            net::check_geo(&endpoints.geo_url),
            net::GeoResult::default()
        ),
        bounded(
            PATCH_TIMEOUT,
            "Community patch",
            async {
                if context.patch_wanted {
                    check_community_patch(
                        &context.patch,
                        context.patch_folder.as_deref(),
                        context.patch_release.clone(),
                    )
                    .await
                } else {
                    CheckResult::passed("Turned off in this playset")
                }
            },
            CheckResult::warning("Release verification unavailable")
        ),
        bounded(
            STAGES_TIMEOUT,
            "Connection stages",
            stages::run(endpoints.stages.clone()),
            Vec::new()
        ),
    );
    result.community_patch = patch;
    result.connection_stages = connection_stages;
    result.dns_success = dns.success;
    result.dns_addresses = dns.addresses;
    result.cloudflare_success = cloudflare.success;
    result.cloudflare_avg_ms = cloudflare.avg_ms;
    result.cloudflare_loss_percent = cloudflare.loss_percent;
    result.geo_success = geo.success;
    result.geo_ip = geo.ip;
    result.geo_city = geo.state;
    result.geo_country_code = geo.country_code;
    result.geo_country = geo.country;
    result.geo_continent = geo.continent;
    result.geo_isp = geo.isp;

    let (ping, http, cdn, stun, turn, speed) = tokio::join!(
        bounded(
            PING_TIMEOUT,
            "Server ping",
            icmp::check_ping(&endpoints.game_api_host, PING_COUNT),
            icmp::PingResult::unreachable()
        ),
        bounded(
            HTTP_TIMEOUT,
            "HTTP",
            async {
                match &context.stats {
                    Some(stats) => net::check_http(stats).await,
                    None => net::HttpResult::failed(),
                }
            },
            net::HttpResult::failed()
        ),
        bounded(
            CDN_TIMEOUT,
            "Update source",
            net::check_cdn(&context.updater),
            net::UpdateSourceAvailability::failed("Update source could not be checked")
        ),
        bounded(
            STUN_TIMEOUT,
            "STUN",
            stun::check_stun_and_nat_system(&endpoints.stun),
            stun::StunNatResult::failed("Timed out")
        ),
        bounded(
            TURN_TIMEOUT,
            "TURN",
            net::check_turn(&endpoints.turn_host, &endpoints.turn_ports),
            net::TurnResult::failed()
        ),
        bounded(
            SPEED_TIMEOUT,
            "Speed",
            net::check_speed(&endpoints.speed),
            net::SpeedResult::default()
        ),
    );
    result.ping_success = ping.success;
    result.ping_avg_ms = ping.avg_ms;
    result.ping_min_ms = ping.min_ms;
    result.ping_max_ms = ping.max_ms;
    result.ping_loss_percent = ping.loss_percent;
    result.http_success = http.success;
    result.http_latency_ms = http.latency_ms;
    result.protocol = http.protocol;
    result.server_online = http.server_online;
    result.players_online = http.players;
    result.lobbies = http.lobbies;
    result.cdn_success = cdn.success;
    result.update_source = cdn.source;
    result.update_source_detail = cdn.detail;
    result.stun_success = stun.success;
    result.stun_latency_ms = stun.latency_ms;
    result.stun_external_endpoint = stun.external_endpoint;
    result.nat_type = stun.nat_type;
    result.nat_type_detail = stun.nat_type_detail;
    result.turn_success = turn.success;
    result.turn_latency_ms = turn.latency_ms;
    result.turn_endpoint = turn.endpoint;
    result.speed_test_success = speed.success;
    result.download_mbps = speed.download_mbps;
    result.upload_mbps = speed.upload_mbps;
    log::info("Diagnostics", "Checks completed");
    result
}

pub async fn check_community_patch(
    detector: &PatchDetector,
    pack_folder: Option<&Path>,
    recorded: Option<String>,
) -> CheckResult {
    use version::PatchStatus;
    let result = detector.detect(pack_folder, recorded).await;
    match result.status {
        PatchStatus::Recognized(version) => {
            CheckResult::passed(format!("Published release {version}"))
        }
        PatchStatus::Missing => CheckResult::failed("Missing; repair required"),
        PatchStatus::Unrecognized => CheckResult::failed(format!(
            "Does not match a published release ({})",
            result
                .sha256
                .as_deref()
                .map_or("", |hash| &hash[..hash.len().min(8)])
        )),
        PatchStatus::VerificationUnavailable => {
            CheckResult::warning("Present; release verification unavailable")
        }
    }
}

/// The synchronous half of [`run`].
pub fn run_local_checks(context: &Context, result: &mut DiagnosticsResult) {
    let game_dir = &context.game_dir;
    let documents = &context.documents_data;
    let mut launcher_dir = context.launcher_dir.to_string_lossy().into_owned();
    if !launcher_dir.ends_with(['\\', '/']) {
        // The report shows the launcher folder with a trailing separator.
        launcher_dir.push('\\');
    }
    result.launcher_directory = launcher_dir;
    result.game_install_directory = game_dir.to_string_lossy().into_owned();
    result.documents_directory_path = documents.to_string_lossy().into_owned();
    result.cpu_name = context.system.cpu_name();
    result.ram_amount = context.system.ram_amount();
    result.graphics_adapters = context.system.graphics_adapters();

    if context.client_exe.is_file() {
        result.game_installation = CheckResult::passed(result.game_install_directory.clone());
        let identity = context
            .client_release
            .clone()
            .unwrap_or_else(|| "Unknown version".to_owned());
        result.online_client = CheckResult::passed(identity);
    } else {
        result.game_installation =
            CheckResult::failed("Generals Online installation was not found");
        result.online_client = CheckResult::failed("Generals Online game is missing");
    }

    result.updater_settings = match UpdaterSettings::load().and_then(|s| s.validate()) {
        Ok(()) => CheckResult::passed("Valid"),
        Err(error) => CheckResult::failed(error.to_string()),
    };
    result.documents_directory = check_documents_directory(documents);
    result.settings_files = check_settings_files(context, result);

    result.path_compatibility = if result.documents_directory_path.is_ascii() {
        CheckResult::passed("Compatible path")
    } else {
        CheckResult::warning("Documents path contains non-ASCII characters")
    };
    result.compatibility_settings = check_compatibility_settings(&context.game_exes);
    let os = context.system.os_version();
    result.operating_system = if os.at_least_windows_10() {
        CheckResult::passed(os.version_string())
    } else {
        CheckResult::failed(format!("Unsupported {}", os.version_string()))
    };
    let minimum =
        RuntimeVersion::parse(&context.updater.game_runtime.minimum_version).unwrap_or_default();
    result.visual_cpp_runtime = context
        .system
        .client_runtime(minimum, Some(&context.game_dir))
        .map(|reading| visual_cpp_check(&reading, minimum));
}

/// Every runtime file with its version, and the registry version as extra information.
fn runtime_files_text(reading: &RuntimeReading) -> String {
    let mut parts: Vec<String> = reading
        .files
        .iter()
        .map(|file| {
            let origin = if file.app_local { " (game folder)" } else { "" };
            match file.version {
                Some(version) => format!("{} {version}{origin}", file.name),
                None => format!("{} missing", file.name),
            }
        })
        .collect();
    if let Some(version) = reading.registry {
        parts.push(format!("registry {version}"));
    }
    parts.join(", ")
}

/// The files that are missing or below `minimum`.
fn stale_files_text(reading: &RuntimeReading, minimum: RuntimeVersion) -> String {
    reading
        .files
        .iter()
        .filter(|file| file.version.is_none_or(|version| version < minimum))
        .map(|file| match file.version {
            Some(version) => format!("{} {version}", file.name),
            None => format!("{} missing", file.name),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn visual_cpp_check(reading: &RuntimeReading, minimum: RuntimeVersion) -> CheckResult {
    let details = runtime_files_text(reading);
    let suffix = if details.is_empty() {
        String::new()
    } else {
        format!(" [{details}]")
    };
    let registry_ok = reading.registry.is_some_and(|version| version >= minimum);
    match reading.status {
        RuntimeStatus::Present { version } => CheckResult::passed(format!(
            "Visual C++ 2015\u{2013}2022 x86 installed ({version}){suffix}"
        )),
        RuntimeStatus::Outdated { .. } if registry_ok => CheckResult::failed(format!(
            "The Visual C++ runtime files are older than the registry says: {} (required {minimum}){suffix}. \
             Repair or reinstall the Visual C++ 2015\u{2013}2022 x86 redistributable.",
            stale_files_text(reading, minimum)
        )),
        RuntimeStatus::Outdated { version } => CheckResult::warning(format!(
            "Visual C++ 2015\u{2013}2022 x86 {version} is older than the required {minimum}; \
             install it in Options > Troubleshooting{suffix}"
        )),
        RuntimeStatus::Missing if registry_ok => CheckResult::failed(format!(
            "The Visual C++ runtime files are missing although the registry lists the runtime: {}{suffix}. \
             Repair or reinstall the Visual C++ 2015\u{2013}2022 x86 redistributable.",
            stale_files_text(reading, minimum)
        )),
        RuntimeStatus::Missing => CheckResult::failed(format!(
            "Visual C++ 2015\u{2013}2022 x86 is missing{suffix}"
        )),
    }
}

fn check_compatibility_settings(exes: &[PathBuf]) -> CheckResult {
    use crate::game::compat_flags::{SystemStore, find};
    let mut problems = Vec::new();
    let layer = crate::game::compat_flags::launcher_compat_layer();
    if !layer.is_empty() {
        problems.push(format!("The launcher runs with {}", layer.join(", ")));
    }
    for store in [SystemStore::CURRENT_USER, SystemStore::LOCAL_MACHINE] {
        for (exe, tokens) in find(&store, exes).unwrap_or_default() {
            problems.push(format!("{exe}: {}", tokens.join(", ")));
        }
    }
    if problems.is_empty() {
        CheckResult::passed("No harmful settings")
    } else {
        CheckResult::warning(format!(
            "{}. Repair installation in Troubleshooting removes them, with administrator permission for the settings for all users",
            problems.join("; ")
        ))
    }
}

fn check_documents_directory(directory: &Path) -> CheckResult {
    if !directory.is_dir() {
        return CheckResult::failed("Zero Hour Documents folder is missing");
    }
    let probe = directory.join(format!(
        ".generalsonline-diagnostic-{}.tmp",
        fsutil::unique_token()
    ));
    let outcome = std::fs::write(&probe, b"");
    if probe.exists() {
        // Antivirus may delay the cleanup, and the write result is still valid.
        let _ = std::fs::remove_file(&probe);
    }
    match outcome {
        Ok(()) => CheckResult::passed("Writable"),
        Err(error) => CheckResult::failed(format!("Not writable: {error}")),
    }
}

/// Both files must be JSON objects, and the anti-cheat choice is read from settings.client.json.
fn check_settings_files(context: &Context, result: &mut DiagnosticsResult) -> CheckResult {
    let paths = [&context.client_json, &context.launcher_json];
    if paths.iter().all(|p| !p.is_file()) {
        return CheckResult::warning("Settings have not been created yet");
    }
    for path in paths.into_iter().filter(|p| p.is_file()) {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let text = match std::fs::read(path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes)
                .trim_start_matches('\u{feff}')
                .to_owned(),
            Err(error) => return CheckResult::failed(error.to_string()),
        };
        match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(value) if value.is_object() => {}
            Ok(_) => return CheckResult::failed(format!("{name} is invalid")),
            Err(error) => return CheckResult::failed(error.to_string()),
        }
        if name.eq_ignore_ascii_case("settings.client.json") {
            result.selected_anti_cheat = crate::settings::client::read_client_anticheat(path);
        }
    }
    CheckResult::passed("Valid JSON")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        game::{patch::PatchDetector, paths::AppPaths},
        platform::system::{FakeSystem, OsVersion},
    };
    use std::fs;

    fn context(game: &Path, docs: &Path) -> Context {
        let updater = UpdaterSettings::load_validated().unwrap();
        let paths = AppPaths::with_data_dir(docs);
        Context {
            game_dir: game.to_path_buf(),
            client_exe: game.join("genonline_zerohour.exe"),
            game_exes: Vec::new(),
            client_release: None,
            documents_data: paths.documents_data().to_path_buf(),
            launcher_dir: PathBuf::from(r"C:\Launcher"),
            patch: Arc::new(PatchDetector::new(&updater, paths.community_patch_cache())),
            patch_folder: None,
            patch_release: None,
            patch_wanted: true,
            stats: Some(Arc::new(StatsClient::new(Vec::new()).unwrap())),
            system: Arc::new(FakeSystem::default()),
            endpoints: net::Endpoints::default(),
            client_json: paths.client_json(),
            launcher_json: paths.launcher_json(),
            updater,
        }
    }

    fn local(game: &Path, docs: &Path) -> (DiagnosticsResult, Context) {
        let context = context(game, docs);
        let mut result = DiagnosticsResult::default();
        run_local_checks(&context, &mut result);
        (result, context)
    }

    #[test]
    fn defaults_match_the_csharp_model() {
        let r = DiagnosticsResult::default();
        assert_eq!(r.game_installation.status, CheckStatus::Failed);
        assert_eq!(r.settings_files.status, CheckStatus::Warning);
        assert_eq!(r.game_installation.detail, "Not checked");
        assert_eq!(r.selected_anti_cheat, "Not configured");
        assert_eq!(r.protocol, "Unknown");
        assert_eq!(r.update_source_detail, "Not checked");
        assert_eq!(r.nat_type, NatType::Unknown);
    }

    #[test]
    fn empty_installation_fails_the_core_checks() {
        let game = tempfile::tempdir().unwrap();
        let docs = tempfile::tempdir().unwrap();
        let (r, _) = local(game.path(), docs.path());
        assert_eq!(
            r.game_installation,
            CheckResult::failed("Generals Online installation was not found")
        );
        assert_eq!(
            r.online_client,
            CheckResult::failed("Generals Online game is missing")
        );
        assert_eq!(r.updater_settings, CheckResult::passed("Valid"));
        assert_eq!(
            r.documents_directory,
            CheckResult::failed("Zero Hour Documents folder is missing")
        );
        assert_eq!(
            r.settings_files,
            CheckResult::warning("Settings have not been created yet")
        );
        assert_eq!(r.path_compatibility, CheckResult::passed("Compatible path"));
        assert_eq!(r.launcher_directory, "C:\\Launcher\\");
    }

    #[test]
    fn healthy_installation_passes() {
        let game = tempfile::tempdir().unwrap();
        let docs = tempfile::tempdir().unwrap();
        fs::write(game.path().join("genonline_zerohour.exe"), b"MZ").unwrap();
        let paths = AppPaths::with_data_dir(docs.path());
        fs::create_dir_all(paths.game_data_dir()).unwrap();
        fs::create_dir_all(paths.local_root()).unwrap();
        fs::write(paths.client_json(), "\u{feff}{\"plugins\":[]}").unwrap();
        fs::write(paths.launcher_json(), "{}").unwrap();
        let (r, _) = local(game.path(), docs.path());
        assert_eq!(r.game_installation.status, CheckStatus::Passed);
        assert_eq!(r.online_client, CheckResult::passed("Unknown version"));
        assert_eq!(r.documents_directory, CheckResult::passed("Writable"));
        assert_eq!(r.settings_files, CheckResult::passed("Valid JSON"));
        assert_eq!(r.selected_anti_cheat, "genonline_anticheat");
        assert_eq!(
            r.operating_system,
            CheckResult::passed("Microsoft Windows NT 10.0.26200.0")
        );
        assert_eq!(
            r.visual_cpp_runtime,
            Some(CheckResult::passed(
                "Visual C++ 2015\u{2013}2022 x86 installed (14.44.35211)"
            ))
        );
        assert_eq!(r.cpu_name, "Test CPU");
        assert_eq!(r.graphics_adapters.len(), 1);
        let leftovers = fs::read_dir(paths.documents_data())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".generalsonline-diagnostic")
            })
            .count();
        assert_eq!(leftovers, 0);
    }

    /// A new client is checked in its own game folder, with its release from its install record and its anti-cheat from settings.client.json.
    #[test]
    fn the_new_client_is_checked_in_its_game_folder() {
        let folder = tempfile::tempdir().unwrap();
        let docs = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(docs.path());
        let mut context = context(folder.path(), docs.path());
        context.client_exe = folder.path().join("genonline_generals.exe");
        context.client_release = Some("2026.11.3".into());
        let mut result = DiagnosticsResult::default();
        run_local_checks(&context, &mut result);
        assert_eq!(
            result.online_client,
            CheckResult::failed("Generals Online game is missing")
        );
        fs::write(&context.client_exe, "inert").unwrap();
        fs::create_dir_all(paths.client_json().parent().unwrap()).unwrap();
        fs::write(
            paths.client_json(),
            r#"{"plugins":[{"name":"genonline_eos","anticheat":true}]}"#,
        )
        .unwrap();
        let mut result = DiagnosticsResult::default();
        run_local_checks(&context, &mut result);
        assert_eq!(result.game_installation.status, CheckStatus::Passed);
        assert_eq!(result.online_client, CheckResult::passed("2026.11.3"));
        assert_eq!(result.settings_files, CheckResult::passed("Valid JSON"));
        assert_eq!(result.selected_anti_cheat, "genonline_eos");
    }

    #[test]
    fn settings_file_problems_are_reported() {
        let game = tempfile::tempdir().unwrap();
        let docs = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(docs.path());
        fs::create_dir_all(paths.local_root()).unwrap();
        fs::write(paths.client_json(), "[]").unwrap();
        let (r, _) = local(game.path(), docs.path());
        assert_eq!(
            r.settings_files,
            CheckResult::failed("settings.client.json is invalid")
        );
        fs::write(paths.client_json(), "{ nope").unwrap();
        let (r, _) = local(game.path(), docs.path());
        assert_eq!(r.settings_files.status, CheckStatus::Failed);
        fs::remove_file(paths.client_json()).unwrap();
        fs::create_dir_all(paths.local_root()).unwrap();
        fs::write(paths.launcher_json(), "{}").unwrap();
        let (r, _) = local(game.path(), docs.path());
        assert_eq!(r.settings_files, CheckResult::passed("Valid JSON"));
        assert_eq!(r.selected_anti_cheat, "Not configured");
    }

    #[test]
    fn non_ascii_documents_path_and_old_windows_are_flagged() {
        let game = tempfile::tempdir().unwrap();
        let docs = tempfile::tempdir().unwrap();
        let mut context = context(game.path(), docs.path());
        context.documents_data = docs.path().join("Dokumente-\u{dc}");
        context.system = Arc::new(FakeSystem {
            os: OsVersion {
                major: 6,
                minor: 3,
                build: 9600,
            },
            runtime_needed: true,
            vc: false,
            vc_version: None,
        });
        let mut r = DiagnosticsResult::default();
        run_local_checks(&context, &mut r);
        assert_eq!(r.path_compatibility.status, CheckStatus::Warning);
        assert_eq!(
            r.operating_system,
            CheckResult::failed("Unsupported Microsoft Windows NT 6.3.9600.0")
        );
        assert_eq!(
            r.visual_cpp_runtime,
            Some(CheckResult::failed(
                "Visual C++ 2015\u{2013}2022 x86 is missing"
            ))
        );
    }

    #[test]
    fn a_system_without_a_client_runtime_has_no_runtime_check() {
        let game = tempfile::tempdir().unwrap();
        let docs = tempfile::tempdir().unwrap();
        let mut context = context(game.path(), docs.path());
        context.system = Arc::new(FakeSystem {
            runtime_needed: false,
            ..FakeSystem::default()
        });
        let mut r = DiagnosticsResult::default();

        run_local_checks(&context, &mut r);

        assert_eq!(r.visual_cpp_runtime, None);
    }

    #[test]
    fn an_outdated_visual_cpp_runtime_is_a_warning_with_the_versions() {
        let game = tempfile::tempdir().unwrap();
        let docs = tempfile::tempdir().unwrap();
        let mut context = context(game.path(), docs.path());
        context.system = Arc::new(FakeSystem {
            vc: true,
            vc_version: Some(RuntimeVersion::new(14, 30, 30704)),
            ..FakeSystem::default()
        });
        let mut r = DiagnosticsResult::default();
        run_local_checks(&context, &mut r);
        let check = r.visual_cpp_runtime.unwrap();
        assert_eq!(check.status, CheckStatus::Warning);
        let detail = &check.detail;
        assert!(
            detail.contains("14.30.30704") && detail.contains("14.44.35211"),
            "{detail}"
        );
    }

    type FileVersions<'a> = &'a [(&'static str, Option<(u32, u32, u32)>)];

    fn reading(status: RuntimeStatus, files: FileVersions) -> RuntimeReading {
        RuntimeReading {
            status,
            files: files
                .iter()
                .map(|(name, version)| crate::platform::vcruntime::RuntimeFile {
                    name,
                    version: version.map(|(a, b, c)| RuntimeVersion::new(a, b, c)),
                    app_local: false,
                })
                .collect(),
            registry: Some(RuntimeVersion::new(14, 51, 36247)),
        }
    }

    #[test]
    fn old_runtime_files_fail_even_when_the_registry_is_newer() {
        let minimum = RuntimeVersion::new(14, 44, 35211);
        let old = RuntimeVersion::new(14, 0, 24215);
        let check = visual_cpp_check(
            &reading(
                RuntimeStatus::Outdated { version: old },
                &[
                    ("msvcp140.dll", Some((14, 0, 24215))),
                    ("vcruntime140.dll", Some((14, 51, 36247))),
                ],
            ),
            minimum,
        );
        assert_eq!(check.status, CheckStatus::Failed);
        let detail = &check.detail;
        assert!(
            detail.contains("older than the registry says: msvcp140.dll 14.0.24215")
                && detail.contains("vcruntime140.dll 14.51.36247")
                && detail.contains("registry 14.51.36247")
                && detail.contains("Repair or reinstall"),
            "{detail}"
        );
    }

    #[test]
    fn a_missing_runtime_file_fails_with_its_name() {
        let check = visual_cpp_check(
            &reading(
                RuntimeStatus::Missing,
                &[
                    ("msvcp140.dll", Some((14, 51, 36247))),
                    ("vcruntime140.dll", None),
                ],
            ),
            RuntimeVersion::new(14, 44, 35211),
        );
        assert_eq!(check.status, CheckStatus::Failed);
        assert!(
            check.detail.contains("vcruntime140.dll missing"),
            "{}",
            check.detail
        );
    }

    #[test]
    fn current_runtime_files_pass_and_are_listed() {
        let version = RuntimeVersion::new(14, 51, 36247);
        let check = visual_cpp_check(
            &reading(
                RuntimeStatus::Present { version },
                &[
                    ("msvcp140.dll", Some((14, 51, 36247))),
                    ("vcruntime140.dll", Some((14, 51, 36247))),
                ],
            ),
            RuntimeVersion::new(14, 44, 35211),
        );
        assert_eq!(check.status, CheckStatus::Passed);
        assert!(
            check.detail.contains("msvcp140.dll 14.51.36247"),
            "{}",
            check.detail
        );
    }

    #[test]
    fn issue_count_follows_the_csharp_summary() {
        let mut r = DiagnosticsResult::default();
        // All 10 local checks and all 9 network booleans count as issues by default.
        assert_eq!(r.issue_count(), 10 + 9);
        r.game_installation = CheckResult::passed("x");
        r.http_success = true;
        assert_eq!(r.issue_count(), 9 + 8);
    }

    #[test]
    fn the_compatibility_check_passes_when_no_entry_names_our_exes() {
        let exes = [PathBuf::from(r"C:\Nowhere\genonline_zerohour.exe")];
        assert_eq!(
            check_compatibility_settings(&exes),
            CheckResult::passed("No harmful settings")
        );
    }

    #[tokio::test]
    async fn community_patch_messages() {
        let docs = tempfile::tempdir().unwrap();
        let updater = UpdaterSettings::load_validated().unwrap();
        let paths = AppPaths::with_data_dir(docs.path());
        let detector = PatchDetector::new(&updater, paths.community_patch_cache());
        assert_eq!(
            check_community_patch(&detector, None, None).await,
            CheckResult::failed("Missing; repair required")
        );
        let game = docs.path().join("game");
        let file = crate::game::datapacks::pack_archive(
            &game,
            &crate::game::datapacks::PackName {
                name: crate::game::datapacks::COMMUNITY_PATCH.to_owned(),
                version: "1.0.1".to_owned(),
            },
        );
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, b"unknown").unwrap();
        assert_eq!(
            check_community_patch(&detector, Some(&game), None).await,
            CheckResult::failed("Does not match a published release (B23A6A84)")
        );
    }
}
