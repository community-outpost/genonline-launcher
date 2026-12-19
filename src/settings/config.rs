//! Embedded updater configuration: the original
//! `Launcher\Configuration\updater.settings.json`, its serde model, validation and URL helpers.

use crate::platform::fsutil::{self, file_name_of, validate_relative};
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde::Deserialize;
use std::{collections::BTreeMap, fmt};
use url::Url;

const EMBEDDED: &str = include_str!("../../config/updater.settings.json");

/// An invalid or incomplete configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

fn invalid<T>(message: impl Into<String>) -> Result<T, ConfigError> {
    Err(ConfigError(message.into()))
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct UpdaterSettings {
    pub content_sources: ContentSources,
    pub service_endpoints: ServiceEndpoints,
    pub installed_version_file: String,
    #[serde(default)]
    pub path_overrides: Vec<PathOverride>,
    #[serde(default)]
    pub delete_before_update: Vec<DeleteRule>,
    #[serde(default)]
    pub ignore_archive_paths: Vec<String>,
    #[serde(default)]
    pub conditional_groups: Vec<ConditionalGroup>,
    pub release_identity: ReleaseIdentity,
    pub server_version_gate: ServerVersionGate,
    pub installation_discovery: InstallationDiscovery,
    pub easy_anticheat: EasyAntiCheat,
    pub launcher_updates: LauncherUpdates,
    /// The Microsoft Visual C++ runtime the launcher installs for the game.
    pub game_runtime: GameRuntime,
    pub uninstall_cleanup: UninstallCleanup,
    pub community_patch: CommunityPatch,
    /// The legal pages setup links to, served by the account service.
    pub legal_pages: LegalPages,
    /// Who may sign the releases of the new clients.
    #[serde(default)]
    pub delivery: Delivery,
}

/// The base64 minisign public keys of the new clients' releases, the current one and the pinned next one, and with none the launcher installs nothing.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct Delivery {
    #[serde(default)]
    pub content_keys: Vec<String>,
    /// The hosts of the bucket that holds `v1/`, tried in order, kept apart from the legacy content hosts so each list names only its own hosts.
    #[serde(default)]
    pub base_urls: Vec<String>,
    /// The hosts and keys of one platform's client, by its feed folder such as `darwin-aarch64`.
    /// They come before the common ones, and their keys sign no other document.
    #[serde(default)]
    pub platforms: BTreeMap<String, DeliverySource>,
}

/// Content keys and bucket hosts that serve a set of documents.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct DeliverySource {
    #[serde(default)]
    pub content_keys: Vec<String>,
    #[serde(default)]
    pub base_urls: Vec<String>,
}

impl DeliverySource {
    /// The hosts in order: non-blank, trailing `/` appended, deduplicated case-insensitively.
    pub fn base_uris(&self) -> Vec<Url> {
        base_uris(&self.base_urls)
    }
}

impl Delivery {
    /// What the client of `platform` is read with: the keys and hosts of its section first, then
    /// the common ones. `None` reads the original documents with the common ones only.
    pub fn client_source(&self, platform: Option<&str>) -> DeliverySource {
        let none = DeliverySource::default();
        let section = platform
            .and_then(|platform| self.platforms.get(platform))
            .unwrap_or(&none);
        DeliverySource {
            content_keys: [section.content_keys.as_slice(), &self.content_keys].concat(),
            base_urls: [section.base_urls.as_slice(), &self.base_urls].concat(),
        }
    }
}

/// The Agreement step of setup links to the website's Rules and Privacy Policy, while the account service also serves `/legal/terms` and `/legal/privacy`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct LegalPages {
    pub rules_url: String,
    pub privacy_url: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ContentSources {
    /// The legacy content hosts (`manifest.json` and the release zip).
    pub base_urls: Vec<String>,
    pub patch_notes_url_templates: Vec<String>,
    /// The website's patch notes feed shown on the home, or empty for none.
    #[serde(default)]
    pub patch_notes_feed_url: String,
    /// The same feed on the mirror domains, tried in order when the feed does not answer.
    #[serde(default)]
    pub patch_notes_feed_mirrors: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ServiceEndpoints {
    pub stats_urls: Vec<String>,
    /// The statistics of the Test channel. Left out, Test shows the Live statistics.
    #[serde(default)]
    pub test_stats_urls: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct PathOverride {
    pub source: String,
    pub destination_root: String,
    pub destination: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct DeleteRule {
    pub root: String,
    pub path: String,
    #[serde(default)]
    pub recursive: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct PresenceRule {
    pub root: String,
    pub path: String,
}

/// One presence rule, or a list of them (any one present enables the group).
fn one_or_many<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<PresenceRule>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(PresenceRule),
        Many(Vec<PresenceRule>),
    }
    Ok(match OneOrMany::deserialize(deserializer)? {
        OneOrMany::One(rule) => vec![rule],
        OneOrMany::Many(rules) => rules,
    })
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ConditionalGroup {
    pub name: String,
    /// The group is installed when any of these paths exists (a single rule is accepted too).
    #[serde(deserialize_with = "one_or_many")]
    pub enabled_if_present: Vec<PresenceRule>,
    pub archive_paths: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ReleaseIdentity {
    pub installed_file: String,
    pub installed_pattern: String,
    pub download_url_pattern: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ServerVersionGate {
    pub installed_file: String,
    pub crc_property: String,
    #[serde(default)]
    pub manifest_urls: Vec<String>,
}

impl ServerVersionGate {
    pub fn manifest_urls(&self) -> Vec<String> {
        dedupe_ignore_case(self.manifest_urls.iter().filter(|u| !u.trim().is_empty()))
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct InstallationDiscovery {
    pub steam_game_directory: String,
    #[serde(default = "default_validation_file")]
    pub validation_file: String,
}

fn default_validation_file() -> String {
    "W3DZH.big".to_owned()
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct EasyAntiCheat {
    pub installer_archive_path: String,
    pub product_id: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct LauncherUpdates {
    pub enabled: bool,
    pub source_url: String,
}

/// The pinned Visual C++ x86 redistributable, with the same values as `config/vc-redist-x86.pin.json`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct GameRuntime {
    pub display_name: String,
    /// Name of the staged installer, for example `VC_redist.x86.exe`.
    pub file_name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
    pub sha512: String,
    /// The package's own `major.minor.build`, which must reach `minimum_version`.
    pub version: String,
    /// The `major.minor.build` an installed runtime must reach to count as present, and it must not exceed the oldest package because it applies on every Windows version.
    pub minimum_version: String,
    /// The package installed before Windows 10, the newest redistributable that still supports Windows 7, 8 and 8.1, while the fields above serve Windows 10 and later.
    #[serde(default)]
    pub before_windows_10: Option<RuntimeDownload>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct RuntimeDownload {
    pub display_name: String,
    pub file_name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
    pub sha512: String,
    pub version: String,
}

/// The largest redistributable the launcher will download and stage.
pub const MAX_RUNTIME_BYTES: u64 = 64 * 1024 * 1024;

impl GameRuntime {
    /// Returns the package for Windows 10 or later, or for an earlier system, with the shared minimum version.
    pub fn for_windows(&self, windows_10: bool) -> GameRuntime {
        match (&self.before_windows_10, windows_10) {
            (Some(legacy), false) => GameRuntime {
                display_name: legacy.display_name.clone(),
                file_name: legacy.file_name.clone(),
                url: legacy.url.clone(),
                size: legacy.size,
                sha256: legacy.sha256.clone(),
                sha512: legacy.sha512.clone(),
                version: legacy.version.clone(),
                minimum_version: self.minimum_version.clone(),
                before_windows_10: None,
            },
            _ => GameRuntime {
                before_windows_10: None,
                ..self.clone()
            },
        }
    }

    pub fn for_this_system(&self) -> GameRuntime {
        let windows_10 =
            !cfg!(windows) || crate::platform::system::windows_version().at_least_windows_10();
        self.for_windows(windows_10)
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if self.before_windows_10.is_some() {
            self.for_windows(false).validate()?;
        }
        if self.display_name.trim().is_empty() {
            return invalid("The game runtime configuration is incomplete");
        }
        validate_file_name(&self.file_name, "game runtime file name")?;
        if !self.file_name.to_ascii_lowercase().ends_with(".exe") {
            return invalid("The game runtime file name must end with .exe");
        }
        let Ok(url) = Url::parse(&self.url) else {
            return invalid("The game runtime URL is invalid");
        };
        if url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return invalid(
                "The game runtime URL must use HTTPS without credentials, query or fragment",
            );
        }
        if self.size == 0 || self.size > MAX_RUNTIME_BYTES {
            return invalid("The game runtime size is out of range");
        }
        if !fsutil::is_hex(&self.sha256, 64) || !fsutil::is_hex(&self.sha512, 128) {
            return invalid("The game runtime hashes must be SHA-256 and SHA-512 hex values");
        }
        use crate::platform::vcruntime::RuntimeVersion;
        let Some(minimum) = RuntimeVersion::parse(&self.minimum_version) else {
            return invalid("The game runtime minimum version must look like 14.51.36247");
        };
        // An older package would install a runtime that the launcher then reports as outdated.
        match RuntimeVersion::parse(&self.version) {
            Some(version) if version >= minimum => Ok(()),
            Some(_) => invalid("The game runtime package is older than the minimum version"),
            None => invalid("The game runtime version must look like 14.51.36247"),
        }
    }

    /// The package's version, which validation makes sure parses.
    pub fn package_version(&self) -> crate::platform::vcruntime::RuntimeVersion {
        crate::platform::vcruntime::RuntimeVersion::parse(&self.version).unwrap_or_default()
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct UninstallCleanup {
    pub install_files: Vec<String>,
    pub documents_directories: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct CommunityPatch {
    pub display_name: String,
    pub file: String,
    pub release_page_url_template: String,
    pub hash_versions: BTreeMap<String, String>,
}

impl UpdaterSettings {
    /// Parses the configuration embedded at build time (no validation).
    pub fn load() -> Result<Self, ConfigError> {
        Self::from_json(EMBEDDED)
    }

    pub fn load_validated() -> Result<Self, ConfigError> {
        let settings = Self::load()?;
        settings.validate()?;
        Ok(settings)
    }

    pub fn from_json(json: &str) -> Result<Self, ConfigError> {
        serde_json::from_str(json)
            .map_err(|e| ConfigError(format!("The embedded updater settings are invalid: {e}")))
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        let manifest_urls = self.manifest_urls();
        if manifest_urls.is_empty() {
            return invalid("At least one updater manifest URL is required");
        }
        for url in &manifest_urls {
            validate_https_url(url, "updater manifest URL")?;
        }
        for url in &self.content_sources.base_urls {
            validate_https_url(url, "content base URL")?;
        }
        let platform_urls = self
            .delivery
            .platforms
            .values()
            .flat_map(|section| &section.base_urls);
        for url in self.delivery.base_urls.iter().chain(platform_urls) {
            validate_https_url(url, "delivery base URL")?;
        }
        if self.service_endpoints.stats_urls.is_empty() {
            return invalid("At least one statistics service endpoint is required");
        }
        for url in self
            .service_endpoints
            .stats_urls
            .iter()
            .chain(&self.service_endpoints.test_stats_urls)
        {
            validate_https_url(url, "statistics service endpoint")?;
        }
        if !self.content_sources.patch_notes_feed_url.is_empty() {
            validate_https_url(
                &self.content_sources.patch_notes_feed_url,
                "patch notes feed URL",
            )?;
        }
        for url in &self.content_sources.patch_notes_feed_mirrors {
            validate_https_url(url, "patch notes feed mirror")?;
        }
        for template in &self.content_sources.patch_notes_url_templates {
            if !template.contains("{version}") {
                return invalid("Patch notes URL templates must contain {version}");
            }
            validate_https_url(
                &template.replace("{version}", "000000"),
                "patch notes URL template",
            )?;
        }

        validate_file_name(&self.installed_version_file, "InstalledVersionFile")?;
        for rule in &self.path_overrides {
            validate_relative_path(&rule.source, "path override source", false)?;
            validate_root(&rule.destination_root)?;
            validate_relative_path(&rule.destination, "path override destination", true)?;
        }
        for rule in &self.delete_before_update {
            validate_root(&rule.root)?;
            validate_relative_path(&rule.path, "delete path", false)?;
        }
        for path in &self.ignore_archive_paths {
            validate_relative_path(path, "ignored archive path", false)?;
        }
        for group in &self.conditional_groups {
            if group.enabled_if_present.is_empty() {
                return invalid(format!(
                    "conditional group {} has no presence path",
                    group.name
                ));
            }
            for rule in &group.enabled_if_present {
                validate_root(&rule.root)?;
                validate_relative_path(&rule.path, "conditional presence path", false)?;
            }
            for path in &group.archive_paths {
                validate_relative_path(path, "conditional archive path", false)?;
            }
        }

        validate_relative_path(
            &self.release_identity.installed_file,
            "release identity file",
            false,
        )?;
        validate_version_pattern(
            &self.release_identity.installed_pattern,
            "installed release pattern",
        )?;
        validate_version_pattern(
            &self.release_identity.download_url_pattern,
            "download URL release pattern",
        )?;

        for url in self.server_version_gate.manifest_urls() {
            validate_https_url(&url, "server version gate URL")?;
        }
        validate_relative_path(
            &self.server_version_gate.installed_file,
            "server version gate file",
            false,
        )?;
        if self.server_version_gate.crc_property.trim().is_empty() {
            return invalid("The server version gate CRC property is required");
        }

        validate_file_name(
            &self.installation_discovery.steam_game_directory,
            "Steam game directory",
        )?;
        validate_relative_path(
            &self.installation_discovery.validation_file,
            "game installation validation file",
            false,
        )?;

        if self.easy_anticheat.product_id.trim().is_empty() {
            return invalid("The Easy Anti-Cheat configuration is incomplete");
        }
        validate_relative_path(
            &self.easy_anticheat.installer_archive_path,
            "Easy Anti-Cheat installer path",
            false,
        )?;

        self.launcher_updates.validate()?;
        self.game_runtime.validate()?;

        for path in &self.uninstall_cleanup.install_files {
            validate_relative_path(path, "uninstall install path", false)?;
        }
        for path in &self.uninstall_cleanup.documents_directories {
            validate_relative_path(path, "uninstall documents path", false)?;
        }

        validate_https_url(&self.legal_pages.rules_url, "Rules URL")?;
        validate_https_url(&self.legal_pages.privacy_url, "Privacy Policy URL")?;

        let patch = &self.community_patch;
        if patch.display_name.trim().is_empty() {
            return invalid("The Community Patch configuration is incomplete");
        }
        validate_relative_path(&patch.file, "Community Patch file", false)?;
        if patch.release_page_url_template.trim().is_empty()
            || !patch.release_page_url_template.contains("{version}")
        {
            return invalid("The Community Patch release page URL must contain {version}");
        }
        validate_https_url(
            &patch
                .release_page_url_template
                .replace("{version}", "1.0.0"),
            "Community Patch release page URL",
        )?;
        for (hash, version) in &patch.hash_versions {
            if !fsutil::is_hex(hash, 64) || version.trim().is_empty() {
                return invalid(
                    "Community Patch hash mappings must contain SHA-256 hashes and versions",
                );
            }
        }
        Ok(())
    }

    /// The legacy content bases: non-blank, trailing `/` appended, deduplicated
    /// case-insensitively.
    pub fn content_base_uris(&self) -> Vec<Url> {
        base_uris(&self.content_sources.base_urls)
    }

    pub fn manifest_urls(&self) -> Vec<String> {
        self.content_base_uris()
            .iter()
            .filter_map(|base| base.join("manifest.json").ok())
            .map(String::from)
            .collect()
    }

    /// Joins the file name of `download_url` onto each content base, ignoring its host on purpose, with the preferred source first.
    pub fn asset_uris(&self, download_url: &str, preferred: Option<&Url>) -> Vec<Url> {
        let Ok(parsed) = Url::parse(download_url) else {
            return Vec::new();
        };
        let decoded = percent_decode_str(parsed.path())
            .decode_utf8_lossy()
            .into_owned();
        let file_name = file_name_of(&decoded);
        let mut sources = self.content_base_uris();
        // The sort is stable, so the other sources keep their configured order.
        sources.sort_by_key(|source| Some(source) != preferred);
        sources
            .iter()
            .filter_map(|source| source.join(file_name).ok())
            .collect()
    }

    /// Patch-note URLs for an installed release identity, from the templates only, since the manifest's own `release_notes` URL is added by the updater.
    pub fn patch_notes_urls(&self, identity: &str) -> Vec<String> {
        let escaped = escape_data_string(&patch_notes_version(identity));
        self.content_sources
            .patch_notes_url_templates
            .iter()
            .map(|template| template.replace("{version}", &escaped))
            .collect()
    }

    /// The Community Patch release page for a version (`{version}` escaped, https only).
    pub fn community_patch_release_page(&self, version: &str) -> Option<String> {
        let escaped = escape_data_string(version);
        let url = self
            .community_patch
            .release_page_url_template
            .replace("{version}", &escaped);
        Url::parse(&url)
            .ok()
            .filter(|u| u.scheme() == "https")
            .map(String::from)
    }
}

impl LauncherUpdates {
    fn validate(&self) -> Result<(), ConfigError> {
        let Ok(source) = Url::parse(&self.source_url) else {
            return invalid("Invalid installer update source.");
        };
        if source.scheme() != "https"
            || !source.username().is_empty()
            || source.password().is_some()
            || source.fragment().is_some()
            || source.query().is_some()
        {
            return invalid(
                "Installer release URLs must use the configured HTTPS origin without redirects or credentials.",
            );
        }
        Ok(())
    }
}

/// Percent-escapes everything except the RFC 3986 unreserved characters.
fn escape_data_string(value: &str) -> String {
    const UNRESERVED: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~');
    percent_encoding::utf8_percent_encode(value, UNRESERVED).to_string()
}

/// The version used in patch-note URLs is the first `[0-9]{6}` in the identity, or else the whole identity.
pub fn patch_notes_version(identity: &str) -> String {
    static SIX_DIGITS: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let regex = SIX_DIGITS.get_or_init(|| Regex::new("[0-9]{6}").expect("static regex"));
    regex
        .find(identity)
        .map_or_else(|| identity.to_owned(), |m| m.as_str().to_owned())
}

fn dedupe_ignore_case<'a, I, S>(values: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str> + 'a,
{
    let mut seen = Vec::<String>::new();
    let mut out = Vec::new();
    for value in values {
        let value = value.as_ref();
        let key = value.to_lowercase();
        if !seen.contains(&key) {
            seen.push(key);
            out.push(value.to_owned());
        }
    }
    out
}

fn validate_https_url(value: &str, name: &str) -> Result<(), ConfigError> {
    match Url::parse(value) {
        Ok(url) if url.scheme() == "https" => Ok(()),
        _ => invalid(format!("The {name} must use HTTPS")),
    }
}

fn validate_root(root: &str) -> Result<(), ConfigError> {
    if root.eq_ignore_ascii_case("install") || root.eq_ignore_ascii_case("documents") {
        Ok(())
    } else {
        invalid(format!("Unsupported updater root: {root}"))
    }
}

fn validate_file_name(value: &str, name: &str) -> Result<(), ConfigError> {
    if value.trim().is_empty() || file_name_of(value) != value {
        return invalid(format!("{name} must be a file name without a directory"));
    }
    Ok(())
}

fn base_uris(urls: &[String]) -> Vec<Url> {
    let with_slash = urls.iter().filter(|url| !url.trim().is_empty()).map(|url| {
        if url.ends_with('/') {
            url.clone()
        } else {
            format!("{url}/")
        }
    });
    dedupe_ignore_case(with_slash)
        .iter()
        .filter_map(|url| Url::parse(url).ok())
        .collect()
}

fn validate_relative_path(value: &str, name: &str, allow_empty: bool) -> Result<(), ConfigError> {
    if validate_relative(value, allow_empty).is_err() {
        return invalid(format!("Invalid {name}: {value}"));
    }
    Ok(())
}

fn validate_version_pattern(pattern: &str, name: &str) -> Result<(), ConfigError> {
    match Regex::new(pattern) {
        Ok(regex) if regex.capture_names().flatten().any(|n| n == "version") => Ok(()),
        Ok(_) => invalid(format!("The {name} must define a named 'version' group")),
        Err(_) => invalid(format!("The {name} is invalid")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> UpdaterSettings {
        UpdaterSettings::load().unwrap()
    }

    fn mutated(edit: impl FnOnce(&mut serde_json::Value)) -> UpdaterSettings {
        let mut value: serde_json::Value = serde_json::from_str(EMBEDDED).unwrap();
        edit(&mut value);
        UpdaterSettings::from_json(&value.to_string()).unwrap()
    }

    /// An update first removes both names of every client file, so only the names the installed
    /// release ships remain (a rollback to an old release must not leave a renamed exe that the
    /// launcher would start first), and uninstall removes both.
    #[test]
    fn updates_and_uninstall_cover_old_and_new_client_names() {
        let s = settings();
        let deleted: Vec<String> = s
            .delete_before_update
            .iter()
            .filter(|rule| rule.root == "install")
            .map(|rule| rule.path.to_ascii_lowercase())
            .collect();
        let uninstalled: Vec<String> = s
            .uninstall_cleanup
            .install_files
            .iter()
            .map(|file| file.to_ascii_lowercase())
            .collect();
        for name in [
            "GeneralsOnlineZH_60.exe",
            "GeneralsOnlineZH_TestEnvironment.exe",
            "EAC_LaunchGeneralsOnline.exe",
            "genonline_zerohour.exe",
            "genonline_zerohour_test.exe",
            "eac_launch_genonline.exe",
        ] {
            let name = name.to_ascii_lowercase();
            assert!(deleted.contains(&name), "delete_before_update lists {name}");
            assert!(
                uninstalled.contains(&name),
                "uninstall_cleanup lists {name}"
            );
        }
        // The old Inno launcher keeps its own rules: never installed, always removed.
        assert!(deleted.contains(&"generalsonlinezh.exe".to_owned()));
        assert!(
            s.ignore_archive_paths
                .iter()
                .any(|p| p == "GeneralsOnlineZH.exe")
        );
    }

    #[test]
    fn a_conditional_group_takes_one_presence_rule_or_a_list() {
        let s = settings();
        let presence = |index: usize| -> Vec<&str> {
            s.conditional_groups[index]
                .enabled_if_present
                .iter()
                .map(|rule| rule.path.as_str())
                .collect()
        };
        assert_eq!(
            presence(0),
            ["plugins/genonline_eos", "plugins/easyanticheat"]
        );
        assert_eq!(presence(1), ["plugins/easyanticheat", "EasyAntiCheat"]);
        // The earlier single-object form still loads.
        let single = mutated(|v| {
            v["conditional_groups"][0]["enabled_if_present"] =
                serde_json::json!({ "root": "install", "path": "plugins/easyanticheat" });
        });
        assert_eq!(single.conditional_groups[0].enabled_if_present.len(), 1);
        // An empty list would never install the group, so it is refused.
        let mut value: serde_json::Value = serde_json::from_str(EMBEDDED).unwrap();
        value["conditional_groups"][0]["enabled_if_present"] = serde_json::json!([]);
        assert!(
            UpdaterSettings::from_json(&value.to_string())
                .unwrap()
                .validate()
                .is_err()
        );
    }

    #[test]
    fn the_legal_pages_must_be_https() {
        let s = settings();
        assert!(s.legal_pages.rules_url.ends_with("/rules"));
        assert!(s.legal_pages.privacy_url.ends_with("/privacy"));
        for key in ["rules_url", "privacy_url"] {
            let s = mutated(|v| v["legal_pages"][key] = serde_json::json!("http://x/legal"));
            assert!(s.validate().is_err(), "{key}");
        }
    }

    #[test]
    fn embedded_configuration_parses_and_validates() {
        let s = UpdaterSettings::load_validated().unwrap();
        assert_eq!(s.installed_version_file, ".generalsonline-version");
        assert_eq!(s.installation_discovery.validation_file, "W3DZH.big");
        assert_eq!(
            s.installation_discovery.steam_game_directory,
            "Command & Conquer Generals - Zero Hour"
        );
        assert_eq!(s.release_identity.installed_file, "GeneralsOnlineZH_60.exe");
        assert_eq!(s.server_version_gate.crc_property, "execrc_60");
        assert_eq!(
            s.easy_anticheat.product_id,
            "6a6ba716bf3844a5a45346bf68acaf0c"
        );
        // The required launcher self-update ships switched on.
        assert!(s.launcher_updates.enabled);
        assert_eq!(s.community_patch.hash_versions.len(), 3);
        assert_eq!(s.path_overrides.len(), 2);
        assert_eq!(s.delete_before_update.len(), 14);
        assert!(
            s.delete_before_update
                .iter()
                .any(|r| r.path == "GeneralsOnlineGameData" && r.recursive)
        );
        // The old in-folder launcher goes with the next update.
        assert!(
            s.delete_before_update
                .iter()
                .any(|r| r.root == "install" && r.path == "GeneralsOnlineZH.exe" && !r.recursive)
        );
        // The EOS plugin (EOS P2P and Easy Anti-Cheat) and the Easy Anti-Cheat-only files are
        // separate groups.
        let groups: Vec<(&str, Vec<&str>)> = s
            .conditional_groups
            .iter()
            .map(|g| {
                let paths = g.archive_paths.iter().map(String::as_str).collect();
                (g.name.as_str(), paths)
            })
            .collect();
        assert_eq!(
            groups,
            [
                ("eos", vec!["plugins/genonline_eos"]),
                (
                    "easyanticheat",
                    vec![
                        "EAC_LaunchGeneralsOnline.exe",
                        "eac_launch_genonline.exe",
                        "EOSSDK-Win32-Shipping.dll",
                        "xaudio2_9redist.dll",
                        "EasyAntiCheat",
                        "plugins/easyanticheat",
                    ]
                ),
            ]
        );
    }

    #[test]
    fn identity_patterns_extract_versions() {
        let s = settings();
        let bytes = regex::bytes::RegexBuilder::new(&s.release_identity.installed_pattern)
            .unicode(false)
            .case_insensitive(true)
            .build()
            .unwrap();
        let mut blob = vec![0u8, 1, 0xFF];
        blob.extend_from_slice(b"123456_QFE2\x00\x01Version:ProductTitle");
        let caps = bytes.captures(&blob).unwrap();
        assert_eq!(&caps["version"], b"123456_QFE2");
        let url = Regex::new(&format!("(?i){}", s.release_identity.download_url_pattern)).unwrap();
        let caps = url
            .captures("https://x.example/GeneralsOnline_portable_240101.zip")
            .unwrap();
        assert_eq!(&caps["version"], "240101");
    }

    #[test]
    fn content_urls_are_normalised_and_deduplicated() {
        let s = mutated(|v| {
            v["content_sources"]["base_urls"] = serde_json::json!([
                "https://cdn.example.com",
                "https://CDN.example.com/",
                "",
                "https://b.example.com/x/"
            ]);
        });
        let bases: Vec<_> = s.content_base_uris().iter().map(Url::to_string).collect();
        assert_eq!(
            bases,
            ["https://cdn.example.com/", "https://b.example.com/x/"]
        );
        assert_eq!(
            s.manifest_urls(),
            [
                "https://cdn.example.com/manifest.json",
                "https://b.example.com/x/manifest.json"
            ]
        );
    }

    #[test]
    fn asset_urls_use_only_the_file_name_and_prefer_the_serving_source() {
        let s = settings();
        let bases = s.content_base_uris();
        let uris = s.asset_uris(
            "https://elsewhere.example/some/dir/GeneralsOnline_portable_240101.zip?x=1",
            Some(&bases[1]),
        );
        assert_eq!(
            uris.iter().map(Url::to_string).collect::<Vec<_>>(),
            [
                "https://cdn.go.community-outpost.com/GeneralsOnline_portable_240101.zip",
                "https://cdn.playgenerals.online/GeneralsOnline_portable_240101.zip"
            ]
        );
        let default_order = s.asset_uris("https://h/a/b.zip", None);
        assert_eq!(default_order[0].host_str(), Some("cdn.playgenerals.online"));
    }

    #[test]
    fn patch_notes_use_the_six_digit_version() {
        let s = settings();
        assert_eq!(patch_notes_version("240101_QFE2"), "240101");
        assert_eq!(patch_notes_version("custom"), "custom");
        assert_eq!(
            s.patch_notes_urls("240101_QFE2")[0],
            "https://www.generals.online/updates/240101"
        );
        assert_eq!(
            s.community_patch_release_page("1.0.1").unwrap(),
            "https://github.com/TheSuperHackers/GeneralsGamePatch2/releases/tag/1.0.1"
        );
    }

    #[test]
    fn the_delivery_bucket_is_its_own_https_host_list() {
        let s = UpdaterSettings::load().unwrap();
        assert_eq!(
            s.delivery.base_urls,
            [
                "https://cdn.generals.online/",
                "https://cdn.go.oldanal.com/",
                "https://cdn.go.killtoll.dad/",
                "https://cdn.go.youbantoo.club/"
            ]
        );
        assert_eq!(s.delivery.content_keys.len(), 2);
        assert_eq!(
            s.content_sources.base_urls,
            [
                "https://cdn.playgenerals.online/",
                "https://cdn.go.community-outpost.com/"
            ]
        );
        let s = mutated(|v| {
            v["delivery"]["base_urls"] = serde_json::json!(["http://cdn.example.com/"]);
        });
        assert!(s.validate().unwrap_err().0.contains("HTTPS"));
    }

    fn with_platform_section() -> UpdaterSettings {
        mutated(|v| {
            v["delivery"]["base_urls"] = serde_json::json!(["https://common.example/"]);
            v["delivery"]["content_keys"] = serde_json::json!(["common"]);
            v["delivery"]["platforms"] = serde_json::json!({
                "darwin-aarch64": {
                    "base_urls": ["https://platform.example/"],
                    "content_keys": ["platform"]
                }
            });
        })
    }

    #[test]
    fn a_platform_client_is_read_from_its_section_first_and_then_from_the_common_hosts() {
        let s = with_platform_section();

        let source = s.delivery.client_source(Some("darwin-aarch64"));

        assert_eq!(source.content_keys, ["platform", "common"]);
        assert_eq!(
            source.base_urls,
            ["https://platform.example/", "https://common.example/"]
        );
    }

    #[test]
    fn the_keys_of_a_platform_section_serve_no_other_client() {
        let s = with_platform_section();

        for platform in [None, Some("windows-x86_64")] {
            let source = s.delivery.client_source(platform);

            assert_eq!(source.content_keys, ["common"]);
            assert_eq!(source.base_urls, ["https://common.example/"]);
        }
    }

    #[test]
    fn a_platform_section_needs_https_hosts() {
        let s = mutated(|v| {
            v["delivery"]["platforms"] = serde_json::json!({
                "darwin-aarch64": { "base_urls": ["http://platform.example/"] }
            });
        });

        assert!(s.validate().unwrap_err().0.contains("HTTPS"));
    }

    #[test]
    fn validation_rejects_non_https_urls() {
        let s = mutated(|v| {
            v["content_sources"]["base_urls"] = serde_json::json!(["http://cdn.example.com/"]);
        });
        assert!(s.validate().unwrap_err().0.contains("HTTPS"));
        let s = mutated(|v| {
            v["service_endpoints"]["stats_urls"] = serde_json::json!(["ftp://x/"]);
        });
        assert!(s.validate().is_err());
        let s = mutated(|v| {
            v["service_endpoints"]["stats_urls"] = serde_json::json!([]);
        });
        assert!(s.validate().is_err());
    }

    #[test]
    fn validation_requires_version_placeholders() {
        let s = mutated(|v| {
            v["content_sources"]["patch_notes_url_templates"] =
                serde_json::json!(["https://x.example/notes"]);
        });
        assert!(s.validate().unwrap_err().0.contains("{version}"));
        let s = mutated(|v| {
            v["content_sources"]["patch_notes_feed_url"] =
                serde_json::json!("http://x.example/u.json");
        });
        assert!(s.validate().unwrap_err().0.contains("HTTPS"));
        let s = mutated(|v| {
            v["community_patch"]["release_page_url_template"] =
                serde_json::json!("https://x.example/tag");
        });
        assert!(s.validate().is_err());
    }

    #[test]
    fn validation_rejects_bad_file_names_and_paths() {
        let s = mutated(|v| v["installed_version_file"] = serde_json::json!("dir/file"));
        assert!(s.validate().is_err());
        let s = mutated(|v| v["ignore_archive_paths"] = serde_json::json!(["../evil"]));
        assert!(s.validate().is_err());
        let s = mutated(|v| v["ignore_archive_paths"] = serde_json::json!(["C:\\evil"]));
        assert!(s.validate().is_err());
        let s = mutated(|v| v["path_overrides"][0]["destination"] = serde_json::json!(""));
        assert!(s.validate().is_ok(), "an empty destination is allowed");
        let s = mutated(|v| v["community_patch"]["file"] = serde_json::json!("../b.big"));
        assert!(s.validate().is_err());
        let s = mutated(|v| {
            v["installation_discovery"]["steam_game_directory"] = serde_json::json!("a\\b")
        });
        assert!(s.validate().is_err());
    }

    #[test]
    fn validation_rejects_unknown_roots() {
        let s = mutated(|v| v["delete_before_update"][0]["root"] = serde_json::json!("system"));
        assert!(s.validate().unwrap_err().0.contains("root"));
        let s = mutated(|v| v["delete_before_update"][0]["root"] = serde_json::json!("INSTALL"));
        assert!(s.validate().is_ok(), "roots compare case-insensitively");
    }

    #[test]
    fn validation_requires_named_version_group() {
        let s = mutated(|v| {
            v["release_identity"]["installed_pattern"] = serde_json::json!("[0-9]{6}");
        });
        assert!(s.validate().unwrap_err().0.contains("version"));
        let s = mutated(|v| {
            v["release_identity"]["download_url_pattern"] = serde_json::json!("(unclosed");
        });
        assert!(s.validate().unwrap_err().0.contains("invalid"));
    }

    #[test]
    fn launcher_update_source_must_be_a_plain_https_url() {
        // Enabling needs nothing else, because the exe signature is always verified.
        let s = mutated(|v| v["launcher_updates"]["enabled"] = serde_json::json!(true));
        assert!(s.validate().is_ok());
        for bad in [
            "https://user@cdn.example.com/x.json",
            "http://cdn.example.com/x.json",
            "https://cdn.example.com/x.json?a=1",
            "https://cdn.example.com/x.json#a",
            "not a url",
        ] {
            let s = mutated(|v| v["launcher_updates"]["source_url"] = serde_json::json!(bad));
            assert!(s.validate().is_err(), "{bad}");
        }
        // An unknown member (the unreleased pin list) is ignored.
        let s = mutated(|v| {
            v["launcher_updates"]["publisher_certificate_thumbprints"] = serde_json::json!([]);
        });
        assert!(s.validate().is_ok());
    }

    #[test]
    fn hash_versions_must_be_sha256_hex() {
        let s = mutated(|v| {
            v["community_patch"]["hash_versions"] = serde_json::json!({ "ABC": "1.0.0" });
        });
        assert!(s.validate().is_err());
        let s = mutated(|v| {
            let mut map = serde_json::Map::new();
            map.insert("A".repeat(64), serde_json::json!(" "));
            v["community_patch"]["hash_versions"] = serde_json::Value::Object(map);
        });
        assert!(s.validate().is_err());
    }

    #[test]
    fn gate_urls_are_deduplicated() {
        let s = mutated(|v| {
            v["server_version_gate"]["manifest_urls"] =
                serde_json::json!(["https://a.example/v", "https://A.example/v", " "]);
        });
        assert_eq!(
            s.server_version_gate.manifest_urls(),
            ["https://a.example/v"]
        );
    }

    #[test]
    fn game_runtime_matches_the_bundle_pin() {
        let s = settings();
        let runtime = &s.game_runtime;
        // This is the last VC++ 2022 build that Windows 7 can install, and it is required everywhere.
        assert_eq!(runtime.minimum_version, "14.44.35211");
        let pin =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/vc-redist-x86.pin.json");
        {
            let text = std::fs::read_to_string(pin).expect("config/vc-redist-x86.pin.json");
            let pin: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(pin["downloadUrl"], runtime.url.as_str());
            assert_eq!(pin["size"], runtime.size);
            assert_eq!(pin["sha256"], runtime.sha256.as_str());
            assert_eq!(pin["sha512"], runtime.sha512.as_str());
            assert_eq!(pin["fileName"], runtime.file_name.as_str());
            // The Windows 10 package is newer than the minimum and so always satisfies it.
            let version = pin["fileVersion"].as_str().unwrap();
            let parsed = crate::platform::vcruntime::RuntimeVersion::parse(version).unwrap();
            let minimum =
                crate::platform::vcruntime::RuntimeVersion::parse(&runtime.minimum_version);
            assert!(Some(parsed) >= minimum, "{version}");
            assert_eq!(Some(parsed), RuntimeVersion::parse(&runtime.version));
        }
        // Each package reaches the minimum, so no system is offered an older runtime than it needs.
        use crate::platform::vcruntime::RuntimeVersion;
        let minimum = RuntimeVersion::parse(&runtime.minimum_version).unwrap();
        for windows_10 in [false, true] {
            let package = runtime.for_windows(windows_10);
            assert!(package.package_version() >= minimum, "{}", package.version);
        }
    }

    #[test]
    fn game_runtime_validation_is_strict() {
        let bad = |edit: &dyn Fn(&mut serde_json::Value)| {
            let s = mutated(|v| edit(&mut v["game_runtime"]));
            assert!(s.validate().is_err());
        };
        for url in [
            "http://download.example/VC_redist.x86.exe",
            "https://user:pw@download.example/VC_redist.x86.exe",
            "https://download.example/VC_redist.x86.exe?token=1",
            "https://download.example/VC_redist.x86.exe#x",
            "not a url",
        ] {
            bad(&|r| r["url"] = serde_json::json!(url));
        }
        bad(&|r| r["file_name"] = serde_json::json!("sub/VC_redist.x86.exe"));
        bad(&|r| r["file_name"] = serde_json::json!("VC_redist.x86.msi"));
        bad(&|r| r["size"] = serde_json::json!(0));
        bad(&|r| r["size"] = serde_json::json!(MAX_RUNTIME_BYTES + 1));
        bad(&|r| r["sha256"] = serde_json::json!("ABC"));
        bad(&|r| r["sha512"] = serde_json::json!("A".repeat(64)));
        bad(&|r| r["minimum_version"] = serde_json::json!("14.51"));
        bad(&|r| r["minimum_version"] = serde_json::json!("v14.51.x"));
        bad(&|r| r["version"] = serde_json::json!("14.44.35210"));
        bad(&|r| r["version"] = serde_json::json!("latest"));
        bad(&|r| r["before_windows_10"]["version"] = serde_json::json!("14.29.30139"));
        // The Windows 7 package is held to the same rules.
        bad(&|r| r["before_windows_10"]["url"] = serde_json::json!("http://a.example/v.exe"));
        bad(&|r| r["before_windows_10"]["sha512"] = serde_json::json!("ABC"));
        bad(&|r| r["before_windows_10"]["size"] = serde_json::json!(0));
        assert!(settings().validate().is_ok());
    }

    #[test]
    fn windows_before_10_installs_vc_2022_and_everyone_requires_it() {
        let runtime = settings().game_runtime;
        let legacy = runtime.for_windows(false);
        assert_eq!(legacy.size, 13_953_392);
        assert_eq!(
            legacy.sha256,
            "0C09F2611660441084CE0DF425C51C11E147E6447963C3690F97E0B25C55ED64"
        );
        assert!(legacy.url.contains(&legacy.sha256), "{}", legacy.url);
        let modern = runtime.for_windows(true);
        assert_eq!(modern.size, 6_941_536);
        assert_eq!(
            modern.sha256,
            "F0BAB33A302B3CDB2E11113760D016F54FD3D2632C65BA7834FAC4F0ABD7F1A3"
        );
        assert_eq!(legacy.minimum_version, "14.44.35211");
        assert_eq!(modern.minimum_version, "14.44.35211");
        assert!(legacy.before_windows_10.is_none() && modern.before_windows_10.is_none());
        // Without a Windows 7 package every system gets the main one.
        let single = GameRuntime {
            before_windows_10: None,
            ..runtime.clone()
        };
        assert_eq!(single.for_windows(false), modern);
    }
}
