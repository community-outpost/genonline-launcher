//! First-run settings import (PATCH_FORMAT 13.1 step 4, 6.8): carries every legacy
//! `settings.json` value into `client.json`. Sections and unknown keys keep their names,
//! `plugins.anticheat` becomes the 6.8 list form, and `data_packs` stays out (packs come from the
//! profile's `-packs` file). Keys `client.json` already has are kept. `settings.json` is only
//! read.

use super::client::{Existing, new_root, read_for_edit, write_root};
use super::json::{ANTICHEAT_BUILT_IN, ANTICHEAT_EOS, is_easy_anticheat_value};
use serde_json::{Map, Value};
use std::{fs, io, path::Path};

/// What [`import_settings`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportOutcome {
    /// No `settings.json`: nothing to import.
    NoSettings,
    /// `client.json` was written with the imported keys.
    Written,
    /// Every key was already in `client.json`: nothing was written.
    Unchanged,
    /// `client.json` has a newer `schema_version`: left untouched.
    ClientNewer,
}

/// The result of [`import_settings`]. Key names are dotted paths (`camera.min_height`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub outcome: ImportOutcome,
    /// Keys written into `client.json`.
    pub imported: Vec<String>,
    /// Keys left out because `client.json` already had them.
    pub skipped: Vec<String>,
    /// `data_packs.use_community_data_patch` is `false` in `settings.json`: the caller creates
    /// the imported profile with the community patch off.
    pub community_patch_off: bool,
}

/// Imports `settings` (the legacy `settings.json`) into `client` (`client.json`) under the
/// `client.json` rules of 6.8: a newer `schema_version` is left untouched
/// ([`ImportOutcome::ClientNewer`]); an unusable file is an `InvalidData` error and stays
/// byte-identical; keys it already has are kept (a nested object is merged key by key); unknown
/// keys round-trip; the write is atomic and happens only when something was imported.
/// `plugins.anticheat` becomes `["genonline_eos"]` (Easy Anti-Cheat, which also adds
/// `genonline_eos` to `plugins.transport`) or `["genonline_anticheat"]`. `data_packs` and
/// `schema_version` are not imported. A missing `settings.json` is
/// [`ImportOutcome::NoSettings`]; `settings.json` is never written.
pub fn import_settings(settings: &Path, client: &Path) -> io::Result<ImportReport> {
    let mut report = ImportReport {
        outcome: ImportOutcome::NoSettings,
        imported: Vec::new(),
        skipped: Vec::new(),
        community_patch_off: false,
    };
    let source = match fs::read(settings) {
        Ok(bytes) => parse_settings(settings, &bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(report),
        Err(error) => return Err(error),
    };
    report.community_patch_off = source
        .get("data_packs")
        .and_then(|packs| packs.get("use_community_data_patch"))
        == Some(&Value::Bool(false));

    let (mut root, existed) = match read_for_edit(client)? {
        Existing::Editable(root) => (root, true),
        Existing::Missing => (new_root(), false),
        Existing::Newer => {
            report.outcome = ImportOutcome::ClientNewer;
            return Ok(report);
        }
    };
    let before = root.clone();
    let target = root
        .as_object_mut()
        .expect("an editable client.json is an object");
    for (key, value) in &source {
        match (key.as_str(), value) {
            ("data_packs" | "schema_version", _) | (_, Value::Null) => {}
            ("plugins", Value::Object(plugins)) => import_plugins(target, plugins, &mut report),
            _ => merge_key(target, key, value, "", &mut report),
        }
    }

    let changed = if existed {
        root != before
    } else {
        !report.imported.is_empty()
    };
    if changed {
        write_root(client, &root)?;
        report.outcome = ImportOutcome::Written;
    } else {
        report.outcome = ImportOutcome::Unchanged;
    }
    Ok(report)
}

/// `settings.json` as a JSON object (BOM-tolerant, like `GameSettingsFile::parse`); `null` is
/// empty.
fn parse_settings(path: &Path, bytes: &[u8]) -> io::Result<Map<String, Value>> {
    let text = String::from_utf8_lossy(bytes);
    let invalid = |why: String| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} was not imported: {why}", path.display()),
        )
    };
    match serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)) {
        Ok(Value::Object(object)) => Ok(object),
        Ok(Value::Null) => Ok(Map::new()),
        Ok(_) => Err(invalid("its top level is not an object".to_owned())),
        Err(error) => Err(invalid(format!("invalid JSON: {error}"))),
    }
}

fn dotted(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_owned()
    } else {
        format!("{prefix}.{key}")
    }
}

/// Adds `key` to `target` when it is absent; an object present on both sides is merged key by
/// key. Every leaf is reported as imported or skipped.
fn merge_key(
    target: &mut Map<String, Value>,
    key: &str,
    value: &Value,
    prefix: &str,
    report: &mut ImportReport,
) {
    let path = dotted(prefix, key);
    match (target.get_mut(key), value) {
        (None, Value::Object(source)) if !source.is_empty() => {
            let mut object = Map::new();
            merge_all(&mut object, source, &path, report);
            target.insert(key.to_owned(), Value::Object(object));
        }
        (None, value) => {
            target.insert(key.to_owned(), value.clone());
            report.imported.push(path);
        }
        (Some(Value::Object(existing)), Value::Object(source)) => {
            merge_all(existing, source, &path, report);
        }
        (Some(_), _) => report.skipped.push(path),
    }
}

fn merge_all(
    target: &mut Map<String, Value>,
    source: &Map<String, Value>,
    prefix: &str,
    report: &mut ImportReport,
) {
    for (key, value) in source {
        merge_key(target, key, value, prefix, report);
    }
}

/// `plugins`: `anticheat` in the 6.8 list form, then every other key as it is.
fn import_plugins(
    root: &mut Map<String, Value>,
    source: &Map<String, Value>,
    report: &mut ImportReport,
) {
    let mut plugins = match root.remove("plugins") {
        Some(Value::Object(plugins)) => plugins,
        // `null` counts as absent (6.8); `editable` allows nothing else here.
        _ => Map::new(),
    };
    if let Some(Value::String(provider)) = source.get("anticheat") {
        if plugins
            .get("anticheat")
            .is_some_and(|value| !value.is_null())
        {
            report.skipped.push("plugins.anticheat".to_owned());
        } else {
            let eos = is_easy_anticheat_value(provider);
            let name = if eos {
                ANTICHEAT_EOS
            } else {
                ANTICHEAT_BUILT_IN
            };
            plugins.insert("anticheat".to_owned(), Value::Array(vec![name.into()]));
            report.imported.push("plugins.anticheat".to_owned());
            if eos {
                add_eos_transport(&mut plugins, report);
            }
        }
    }
    for (key, value) in source {
        if key != "anticheat" && !value.is_null() {
            merge_key(&mut plugins, key, value, "plugins", report);
        }
    }
    if !plugins.is_empty() {
        root.insert("plugins".to_owned(), Value::Object(plugins));
    }
}

/// `genonline_eos` in `anticheat` always puts it in `transport` too (6.8).
fn add_eos_transport(plugins: &mut Map<String, Value>, report: &mut ImportReport) {
    let transport = plugins
        .entry("transport")
        .or_insert_with(|| Value::Array(Vec::new()));
    if transport.is_null() {
        *transport = Value::Array(Vec::new());
    }
    if let Value::Array(list) = transport {
        let has_eos = list.iter().any(|entry| {
            entry
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(ANTICHEAT_EOS))
        });
        if !has_eos {
            list.push(ANTICHEAT_EOS.into());
            report.imported.push("plugins.transport".to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::client::{save_client_anticheat, save_eos_p2p};
    use serde_json::json;

    const SETTINGS: &str = r#"{
  "camera": { "max_height_only_when_lobby_host": 310, "min_height": 100.5, "move_speed_ratio": 1, "cam_extra": 7 },
  "chat": { "duration_seconds_until_fade_out": 45 },
  "render": { "fps_limit": 144, "limit_framerate": false, "stats_overlay": true },
  "social": { "notification_friend_comes_online_menus": false },
  "network": { "http_version": 2, "use_alternative_endpoint": true },
  "data_packs": { "use_community_data_patch": false },
  "plugins": { "anticheat": "easyanticheat", "plugin_extra": "x" },
  "maps": { "favourites": ["a", "b"] },
  "top_level_flag": true
}"#;

    struct Files {
        _dir: tempfile::TempDir,
        settings: std::path::PathBuf,
        client: std::path::PathBuf,
    }

    fn files(settings: Option<&str>, client: Option<&str>) -> Files {
        let dir = tempfile::tempdir().unwrap();
        let settings_path = dir.path().join("settings.json");
        let client_path = dir.path().join("client.json");
        if let Some(text) = settings {
            fs::write(&settings_path, text).unwrap();
        }
        if let Some(text) = client {
            fs::write(&client_path, text).unwrap();
        }
        Files {
            _dir: dir,
            settings: settings_path,
            client: client_path,
        }
    }

    fn read(path: &Path) -> Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn every_section_and_unknown_key_is_carried_over() {
        let f = files(Some(SETTINGS), None);
        let report = import_settings(&f.settings, &f.client).unwrap();
        assert_eq!(report.outcome, ImportOutcome::Written);
        assert_eq!(
            read(&f.client),
            json!({
                "schema_version": 1,
                "camera": { "max_height_only_when_lobby_host": 310, "min_height": 100.5,
                            "move_speed_ratio": 1, "cam_extra": 7 },
                "chat": { "duration_seconds_until_fade_out": 45 },
                "render": { "fps_limit": 144, "limit_framerate": false, "stats_overlay": true },
                "social": { "notification_friend_comes_online_menus": false },
                "network": { "http_version": 2, "use_alternative_endpoint": true },
                "plugins": { "anticheat": ["genonline_eos"], "transport": ["genonline_eos"],
                             "plugin_extra": "x" },
                "maps": { "favourites": ["a", "b"] },
                "top_level_flag": true
            })
        );
        assert_eq!(
            report.imported,
            strings(&[
                "camera.max_height_only_when_lobby_host",
                "camera.min_height",
                "camera.move_speed_ratio",
                "camera.cam_extra",
                "chat.duration_seconds_until_fade_out",
                "render.fps_limit",
                "render.limit_framerate",
                "render.stats_overlay",
                "social.notification_friend_comes_online_menus",
                "network.http_version",
                "network.use_alternative_endpoint",
                "plugins.anticheat",
                "plugins.transport",
                "plugins.plugin_extra",
                "maps.favourites",
                "top_level_flag",
            ])
        );
        assert!(report.skipped.is_empty());
    }

    #[test]
    fn anticheat_maps_both_legacy_names() {
        let f = files(Some(r#"{"plugins":{"anticheat":"EasyAntiCheat"}}"#), None);
        import_settings(&f.settings, &f.client).unwrap();
        assert_eq!(
            read(&f.client),
            json!({"schema_version": 1, "plugins": {
                "anticheat": ["genonline_eos"], "transport": ["genonline_eos"]}})
        );

        let f = files(Some(r#"{"plugins":{"anticheat":"goanticheat"}}"#), None);
        let report = import_settings(&f.settings, &f.client).unwrap();
        assert_eq!(
            read(&f.client),
            json!({"schema_version": 1, "plugins": {"anticheat": ["genonline_anticheat"]}})
        );
        assert_eq!(report.imported, strings(&["plugins.anticheat"]));

        // Easy Anti-Cheat adds genonline_eos to an existing transport list, keeping the others.
        let f = files(
            Some(r#"{"plugins":{"anticheat":"easyanticheat"}}"#),
            Some(r#"{"schema_version":1,"plugins":{"transport":["x"]}}"#),
        );
        let report = import_settings(&f.settings, &f.client).unwrap();
        assert_eq!(
            read(&f.client),
            json!({"schema_version": 1, "plugins": {
                "transport": ["x", "genonline_eos"], "anticheat": ["genonline_eos"]}})
        );
        assert_eq!(
            report.imported,
            strings(&["plugins.anticheat", "plugins.transport"])
        );
    }

    #[test]
    fn keys_client_json_already_has_are_kept() {
        let client = r#"{"schema_version":1,"camera":{"min_height":50},"render":{"fps_limit":30},"plugins":{"anticheat":["genonline_anticheat"],"transport":[]},"top_level_flag":false,"own":1}"#;
        let f = files(Some(SETTINGS), Some(client));
        let report = import_settings(&f.settings, &f.client).unwrap();
        assert_eq!(report.outcome, ImportOutcome::Written);
        let out = read(&f.client);
        assert_eq!(out["camera"]["min_height"], json!(50));
        assert_eq!(out["camera"]["cam_extra"], json!(7));
        assert_eq!(out["render"]["fps_limit"], json!(30));
        assert_eq!(out["render"]["limit_framerate"], json!(false));
        assert_eq!(
            out["plugins"],
            json!({"anticheat": ["genonline_anticheat"], "transport": [], "plugin_extra": "x"})
        );
        assert_eq!(out["top_level_flag"], json!(false));
        assert_eq!(out["own"], json!(1));
        assert_eq!(
            report.skipped,
            strings(&[
                "camera.min_height",
                "render.fps_limit",
                "plugins.anticheat",
                "top_level_flag"
            ])
        );
        assert!(!report.imported.contains(&"plugins.transport".to_string()));

        // A second run finds everything already there and writes nothing.
        let before = fs::read(&f.client).unwrap();
        let again = import_settings(&f.settings, &f.client).unwrap();
        assert_eq!(again.outcome, ImportOutcome::Unchanged);
        assert!(again.imported.is_empty());
        assert_eq!(fs::read(&f.client).unwrap(), before);
    }

    #[test]
    fn a_newer_client_json_is_not_written() {
        let client = r#"{"schema_version":2,"plugins":{}}"#;
        let f = files(Some(SETTINGS), Some(client));
        let report = import_settings(&f.settings, &f.client).unwrap();
        assert_eq!(report.outcome, ImportOutcome::ClientNewer);
        assert!(report.imported.is_empty());
        assert!(report.community_patch_off);
        assert_eq!(fs::read_to_string(&f.client).unwrap(), client);
    }

    #[test]
    fn an_unusable_client_json_stays_byte_identical() {
        for client in [
            "{not json",
            "[1]",
            r#"{"plugins":"x"}"#,
            r#"{"plugins":{"transport":"x"}}"#,
            r#"{"schema_version":"1"}"#,
        ] {
            let f = files(Some(SETTINGS), Some(client));
            assert!(import_settings(&f.settings, &f.client).is_err(), "{client}");
            assert_eq!(fs::read_to_string(&f.client).unwrap(), client);
            assert!(!f.client.with_extension("json.bak").exists());
        }
        // A settings value that would make client.json unusable is refused too.
        let client = r#"{"schema_version":1,"plugins":{}}"#;
        let f = files(Some(r#"{"plugins":{"transport":"bad"}}"#), Some(client));
        assert!(import_settings(&f.settings, &f.client).is_err());
        assert_eq!(fs::read_to_string(&f.client).unwrap(), client);
    }

    #[test]
    fn data_packs_is_not_written_and_community_patch_off_is_reported() {
        let f = files(Some(SETTINGS), None);
        let report = import_settings(&f.settings, &f.client).unwrap();
        assert!(report.community_patch_off);
        assert!(read(&f.client).get("data_packs").is_none());
        assert!(!report.imported.iter().any(|k| k.starts_with("data_packs")));

        for (text, off) in [
            (r#"{"data_packs":{"use_community_data_patch":true}}"#, false),
            (r#"{"data_packs":{}}"#, false),
            (r#"{"chat":{}}"#, false),
            (r#"{"data_packs":{"use_community_data_patch":false}}"#, true),
        ] {
            let f = files(Some(text), None);
            let report = import_settings(&f.settings, &f.client).unwrap();
            assert_eq!(report.community_patch_off, off, "{text}");
            if f.client.exists() {
                assert!(read(&f.client).get("data_packs").is_none(), "{text}");
            }
        }
    }

    #[test]
    fn settings_json_is_unchanged() {
        let f = files(Some(SETTINGS), Some(r#"{"schema_version":1}"#));
        import_settings(&f.settings, &f.client).unwrap();
        assert_eq!(fs::read_to_string(&f.settings).unwrap(), SETTINGS);
        // Also when the import is refused.
        fs::write(&f.client, "{broken").unwrap();
        assert!(import_settings(&f.settings, &f.client).is_err());
        assert_eq!(fs::read_to_string(&f.settings).unwrap(), SETTINGS);
    }

    #[test]
    fn a_missing_settings_json_is_a_no_op() {
        let f = files(None, None);
        let report = import_settings(&f.settings, &f.client).unwrap();
        assert_eq!(
            report,
            ImportReport {
                outcome: ImportOutcome::NoSettings,
                imported: Vec::new(),
                skipped: Vec::new(),
                community_patch_off: false,
            }
        );
        assert!(!f.client.exists());
        assert!(!f.settings.exists());

        let client = r#"{"schema_version":1,"k":2}"#;
        let f = files(None, Some(client));
        let report = import_settings(&f.settings, &f.client).unwrap();
        assert_eq!(report.outcome, ImportOutcome::NoSettings);
        assert_eq!(fs::read_to_string(&f.client).unwrap(), client);
    }

    /// The saves still follow their rules after the shared read/guard/write helpers moved.
    #[test]
    fn existing_saves_still_hold() {
        let f = files(None, Some(r#"{"zz":1,"plugins":{"transport":["a"]}}"#));
        save_eos_p2p(&f.client, true).unwrap();
        save_client_anticheat(&f.client, "goanticheat").unwrap();
        assert_eq!(
            serde_json::to_string(&read(&f.client)).unwrap(),
            r#"{"zz":1,"plugins":{"transport":["a","genonline_eos"],"anticheat":["genonline_anticheat"]}}"#
        );
        let newer = r#"{"schema_version":2}"#;
        fs::write(&f.client, newer).unwrap();
        assert!(save_eos_p2p(&f.client, false).is_err());
        assert!(save_client_anticheat(&f.client, "easyanticheat").is_err());
        assert_eq!(fs::read_to_string(&f.client).unwrap(), newer);
    }
}
