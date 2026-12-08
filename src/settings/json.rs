//! `GeneralsOnlineData\settings.json` (game-owned) and `launcher.json`.
//! Unknown fields are preserved at every level through a flattened map, in the
//! order they were read, after the known fields (the C# `[JsonExtensionData]` behaviour).

use crate::platform::fsutil;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use std::{fmt, fs, io, path::Path};

/// The anti-cheat values of the legacy client's `settings.json`. The launcher keeps writing these.
pub const ANTICHEAT_GENERALS_ONLINE: &str = "goanticheat";
pub const ANTICHEAT_EASY: &str = "easyanticheat";
/// The same providers as the renamed client names them in `client.json`:
/// Easy Anti-Cheat through the EOS plugin, and the built-in anti-cheat.
pub const ANTICHEAT_EOS: &str = "genonline_eos";
pub const ANTICHEAT_BUILT_IN: &str = "genonline_anticheat";

/// `value` names Easy Anti-Cheat, under its legacy or its new name (case-insensitive).
pub fn is_easy_anticheat_value(value: &str) -> bool {
    value.eq_ignore_ascii_case(ANTICHEAT_EASY) || value.eq_ignore_ascii_case(ANTICHEAT_EOS)
}

/// `value` names the built-in Generals Online anti-cheat, under its legacy or its new name.
pub fn is_built_in_anticheat_value(value: &str) -> bool {
    value.eq_ignore_ascii_case(ANTICHEAT_GENERALS_ONLINE)
        || value.eq_ignore_ascii_case(ANTICHEAT_BUILT_IN)
}

#[derive(Debug)]
pub enum SettingsError {
    Io(io::Error),
    Json(serde_json::Error),
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Json(e) => write!(f, "invalid JSON: {e}"),
        }
    }
}

impl std::error::Error for SettingsError {}

impl From<io::Error> for SettingsError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<serde_json::Error> for SettingsError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

/// A JSON `null` section becomes its default.
fn nullable<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Floats that hold whole numbers are written without a fraction (`310`, not `310.0`), like
/// System.Text.Json does for `float`.
mod whole_float {
    use super::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &f32, serializer: S) -> Result<S::Ok, S::Error> {
        if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e15 {
            serializer.serialize_i64(*value as i64)
        } else {
            serializer.serialize_f32(*value)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f32, D::Error> {
        f32::deserialize(deserializer)
    }
}

macro_rules! section {
    ($(#[$meta:meta])* $name:ident { $( $(#[$fmeta:meta])* $field:ident : $ty:ty = $default:expr ),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
        #[serde(default)]
        pub struct $name {
            $( $(#[$fmeta])* pub $field: $ty, )*
            #[serde(flatten)]
            pub extra: Map<String, Value>,
        }

        impl Default for $name {
            fn default() -> Self {
                Self { $( $field: $default, )* extra: Map::new() }
            }
        }
    };
}

section!(Camera {
    #[serde(with = "whole_float")]
    max_height_only_when_lobby_host: f32 = 310.0,
    #[serde(with = "whole_float")]
    min_height: f32 = 100.0,
    #[serde(with = "whole_float")]
    move_speed_ratio: f32 = 1.0,
});

section!(Chat {
    duration_seconds_until_fade_out: i32 = 30,
});

section!(Render {
    /// `None` when the file has no value, so the page offers the monitor's refresh rate.
    #[serde(skip_serializing_if = "Option::is_none")]
    fps_limit: Option<i32> = None,
    limit_framerate: bool = true,
    stats_overlay: bool = true,
});

section!(Social {
    notification_friend_comes_online_menus: bool = true,
    notification_friend_comes_online_gameplay: bool = true,
    notification_friend_goes_offline_menus: bool = true,
    notification_friend_goes_offline_gameplay: bool = true,
    notification_player_accepts_request_menus: bool = true,
    notification_player_accepts_request_gameplay: bool = true,
    notification_player_sends_request_menus: bool = true,
    notification_player_sends_request_gameplay: bool = true,
});

section!(Network {
    http_version: i32 = 0,
    use_alternative_endpoint: bool = false,
});

section!(DataPacks {
    use_community_data_patch: bool = true,
});

section!(Plugins {
    anticheat: String = ANTICHEAT_EASY.to_owned(),
});

/// `settings.json`, owned by the game and edited by the launcher.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameSettingsFile {
    #[serde(deserialize_with = "nullable")]
    pub camera: Camera,
    #[serde(deserialize_with = "nullable")]
    pub chat: Chat,
    #[serde(deserialize_with = "nullable")]
    pub render: Render,
    #[serde(deserialize_with = "nullable")]
    pub social: Social,
    #[serde(deserialize_with = "nullable")]
    pub network: Network,
    #[serde(deserialize_with = "nullable")]
    pub data_packs: DataPacks,
    #[serde(deserialize_with = "nullable")]
    pub plugins: Plugins,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl GameSettingsFile {
    /// Parses file text and tolerates a BOM. JSON `null` yields the defaults.
    pub fn parse(text: &str) -> Result<Self, SettingsError> {
        parse_object(text)
    }

    pub fn to_pretty_json(&self) -> String {
        pretty(self)
    }

    /// `plugins.anticheat` is Easy Anti-Cheat (`"easyanticheat"` or `"genonline_eos"`),
    /// case-insensitive.
    pub fn is_easy_anticheat(&self) -> bool {
        is_easy_anticheat_value(&self.plugins.anticheat)
    }

    /// `None` when the file does not exist.
    pub fn try_load(path: &Path) -> Result<Option<Self>, SettingsError> {
        match fs::read(path) {
            Ok(bytes) => Ok(Some(Self::parse(&String::from_utf8_lossy(&bytes))?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn load_or_default(path: &Path) -> Result<Self, SettingsError> {
        Ok(Self::try_load(path)?.unwrap_or_default())
    }

    /// Atomic, pretty-printed write.
    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        save_pretty(path, self)
    }

    pub fn update(path: &Path, update: impl FnOnce(&mut Self)) -> Result<(), SettingsError> {
        let mut settings = Self::load_or_default(path)?;
        update(&mut settings);
        settings.save(path)
    }
}

/// The client Play starts (`launcher.json` `channel`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Live,
    Test,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LauncherSettingsFile {
    /// The selected client. Use [`Self::channel`]. A file the previous launcher wrote has no
    /// `channel`. [`Self::parse`] takes it from that launcher's key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<Channel>,
    pub windowed: bool,
    pub resolution_width: i32,
    pub resolution_height: i32,
    /// The previous launcher's channel key, misspelt on disk and inverted in meaning (`true`
    /// selects the live client). Read once into `channel` by [`Self::parse`], never written.
    #[serde(rename = "prefer_experiemental_client", skip_serializing)]
    old_prefer_live: Option<bool>,
    /// The previous launcher's resolution keys. Read once into `resolution_*` by [`Self::parse`]
    /// (per axis, when that axis is not set), never written.
    #[serde(rename = "windowed_width", skip_serializing)]
    old_width: i32,
    #[serde(rename = "windowed_height", skip_serializing)]
    old_height: i32,
    /// "Send crash reports" (setup's Ready step, later Options). Use
    /// [`Self::send_crash_reports`]: a file without the key means on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    send_crash_reports: Option<bool>,
    /// "Automatically update the game". Use [`Self::auto_update`]: a file without the key means on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auto_update: Option<bool>,
    /// "Use software rendering": the launcher starts on the software renderer. Left out while off,
    /// so an older launcher keeps the key in `extra`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub software_rendering: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for LauncherSettingsFile {
    fn default() -> Self {
        Self {
            channel: Some(Channel::Live),
            windowed: false,
            resolution_width: 0,
            resolution_height: 0,
            old_prefer_live: None,
            old_width: 0,
            old_height: 0,
            send_crash_reports: None,
            auto_update: None,
            software_rendering: false,
            extra: Map::new(),
        }
    }
}

impl LauncherSettingsFile {
    /// Crash reports are sent unless switched off. A missing key means on.
    pub fn send_crash_reports(&self) -> bool {
        self.send_crash_reports.unwrap_or(true)
    }

    /// Whether the player switched crash reports on, a missing key counts as not chosen.
    pub fn crash_reports_chosen(&self) -> bool {
        self.send_crash_reports == Some(true)
    }

    /// Written as `true` or `false`, never left out once chosen.
    pub fn set_send_crash_reports(&mut self, on: bool) {
        self.send_crash_reports = Some(on);
    }

    /// A found update of the new client installs by itself unless switched off.
    pub fn auto_update(&self) -> bool {
        self.auto_update.unwrap_or(true)
    }

    pub fn set_auto_update(&mut self, on: bool) {
        self.auto_update = Some(on);
    }

    /// Saves "Use software rendering" with the file read again first, and returns what was saved.
    pub fn save_software_rendering(path: &Path, on: bool) -> Result<Self, SettingsError> {
        let mut latest = Self::load_or_create(path)?;
        latest.software_rendering = on;
        latest.save(path)?;
        Ok(latest)
    }

    /// The selected client. Live when nothing was chosen.
    pub fn channel(&self) -> Channel {
        self.channel.unwrap_or(Channel::Live)
    }

    pub fn set_channel(&mut self, channel: Channel) {
        self.channel = Some(channel);
    }

    /// Parses the file and carries the previous launcher's keys over: its channel key into
    /// `channel`, its `windowed_*` resolution into `resolution_*`. Saving then writes only the
    /// current keys.
    pub fn parse(text: &str) -> Result<Self, SettingsError> {
        let mut file: Self = parse_object(text)?;
        // The client names are fixed, so an old `clients` block is dropped and not saved again.
        file.extra.remove("clients");
        if file.channel.is_none() {
            file.channel = file
                .old_prefer_live
                .map(|live| if live { Channel::Live } else { Channel::Test });
        }
        if file.resolution_width <= 0 {
            file.resolution_width = file.old_width;
        }
        if file.resolution_height <= 0 {
            file.resolution_height = file.old_height;
        }
        Ok(file)
    }

    pub fn to_pretty_json(&self) -> String {
        pretty(self)
    }

    /// The saved resolution when both axes are positive. `None` means "use the native
    /// resolution".
    pub fn saved_resolution(&self) -> Option<(i32, i32)> {
        let (width, height) = (self.resolution_width, self.resolution_height);
        (width > 0 && height > 0).then_some((width, height))
    }

    /// Loads the file. When it does not exist, it is created with the defaults. A malformed file
    /// is an error and is never overwritten.
    pub fn load_or_create(path: &Path) -> Result<Self, SettingsError> {
        match fs::read(path) {
            Ok(bytes) => Self::parse(&String::from_utf8_lossy(&bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let defaults = Self::default();
                defaults.save(path)?;
                Ok(defaults)
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Saves the file with the keys other writers own as they are on disk now: the UI state and the
    /// recorded agreement may have changed since this copy was read.
    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        let mut file = self.clone();
        let mut on_disk = fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        for key in OTHER_WRITERS_KEYS {
            match on_disk
                .as_mut()
                .and_then(|value| value.get_mut(key).map(Value::take))
            {
                Some(value) => file.extra.insert(key.to_owned(), value),
                None => file.extra.remove(key),
            };
        }
        save_pretty(path, &file)
    }
}

/// The key of `settings.launcher.json` that holds the launcher's UI state.
pub const UI_KEY: &str = "ui";
/// The key of `settings.launcher.json` that holds where the window was last.
pub const WINDOW_KEY: &str = "window";
/// The keys of `settings.launcher.json` that setup and the window write, not this type.
const OTHER_WRITERS_KEYS: [&str; 3] = [UI_KEY, "agreement", WINDOW_KEY];

fn parse_object<T: serde::de::DeserializeOwned + Default>(text: &str) -> Result<T, SettingsError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let value: Value = serde_json::from_str(text)?;
    if value.is_null() {
        return Ok(T::default());
    }
    Ok(serde_json::from_value(value)?)
}

pub(crate) fn save_pretty<T: Serialize>(path: &Path, value: &T) -> Result<(), SettingsError> {
    fsutil::atomic_write(path, pretty(value).as_bytes())?;
    Ok(())
}

/// Pretty JSON with the platform line ending, as the previous launcher wrote it.
pub(crate) fn pretty<T: Serialize>(value: &T) -> String {
    let text = serde_json::to_string_pretty(value).expect("settings serialise to JSON");
    if cfg!(windows) {
        // System.Text.Json indents with Environment.NewLine.
        text.replace('\n', "\r\n")
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_spec_table() {
        let s = GameSettingsFile::default();
        assert_eq!(s.camera.max_height_only_when_lobby_host, 310.0);
        assert_eq!(s.camera.min_height, 100.0);
        assert_eq!(s.camera.move_speed_ratio, 1.0);
        assert_eq!(s.chat.duration_seconds_until_fade_out, 30);
        assert_eq!(s.render.fps_limit, None);
        assert!(s.render.limit_framerate && s.render.stats_overlay);
        assert!(s.social.notification_friend_comes_online_menus);
        assert!(s.social.notification_player_sends_request_gameplay);
        assert_eq!(s.network.http_version, 0);
        assert!(!s.network.use_alternative_endpoint);
        assert!(s.data_packs.use_community_data_patch);
        assert_eq!(s.plugins.anticheat, "easyanticheat");
        assert!(s.is_easy_anticheat());
    }

    #[test]
    fn missing_fields_and_null_sections_take_defaults() {
        let s = GameSettingsFile::parse(r#"{"camera":null,"render":{"fps_limit":144}}"#).unwrap();
        assert_eq!(s.camera, Camera::default());
        assert_eq!(s.render.fps_limit, Some(144));
        assert!(s.render.limit_framerate);
        assert_eq!(
            GameSettingsFile::parse("null").unwrap(),
            GameSettingsFile::default()
        );
        assert_eq!(
            GameSettingsFile::parse("\u{feff}{}").unwrap(),
            GameSettingsFile::default()
        );
    }

    #[test]
    fn a_stale_copy_never_overwrites_the_ui_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.launcher.json");
        fs::write(&path, r#"{"windowed": true, "ui": {"language": "old"}}"#).unwrap();
        let stale = LauncherSettingsFile::load_or_create(&path).unwrap();
        // The UI state writer changes its key after the copy was read.
        fs::write(&path, r#"{"windowed": true, "ui": {"language": "new"}}"#).unwrap();
        stale.save(&path).unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["ui"]["language"], "new");
        assert_eq!(saved["windowed"], true);
    }

    #[test]
    fn unknown_fields_round_trip_at_every_level() {
        let input = r#"{
  "future_top": {"a": [1, 2, {"b": null}]},
  "camera": { "min_height": 90, "zoom_curve": "ease", "max_height_only_when_lobby_host": 250.5 },
  "plugins": { "anticheat": "goanticheat", "vendor": { "x": 1 } },
  "chat": { "duration_seconds_until_fade_out": 12, "opacity": 0.5 },
  "render": {"extra_flag": true},
  "social": {"muted": ["a"]},
  "network": {"proxy": "none"},
  "data_packs": {"order": [3,1]},
  "trailing": 7
}"#;
        let parsed = GameSettingsFile::parse(input).unwrap();
        assert_eq!(parsed.camera.min_height, 90.0);
        assert_eq!(parsed.camera.extra["zoom_curve"], "ease");
        let again = GameSettingsFile::parse(&parsed.to_pretty_json()).unwrap();
        assert_eq!(parsed, again);
        let before: Value = serde_json::from_str(input).unwrap();
        let after: Value = serde_json::from_str(&parsed.to_pretty_json()).unwrap();
        // Every key of the input survives with its value. Known sections gain their defaults.
        for (key, value) in before.as_object().unwrap() {
            if let (Some(old), Some(new)) = (value.as_object(), after[key].as_object()) {
                for (inner, inner_value) in old {
                    assert_eq!(&new[inner], inner_value, "{key}.{inner}");
                }
            } else {
                assert_eq!(&after[key], value, "{key}");
            }
        }
    }

    #[test]
    fn unknown_fields_follow_known_ones_in_read_order() {
        let parsed = GameSettingsFile::parse(r#"{"zz":1,"camera":{"b":1,"a":2},"aa":3}"#).unwrap();
        let text = parsed.to_pretty_json();
        let top: Vec<_> = serde_json::from_str::<Value>(&text)
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        assert_eq!(
            top,
            [
                "camera",
                "chat",
                "render",
                "social",
                "network",
                "data_packs",
                "plugins",
                "zz",
                "aa"
            ]
        );
        let cam: Vec<_> = serde_json::from_str::<Value>(&text).unwrap()["camera"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        assert_eq!(
            cam,
            [
                "max_height_only_when_lobby_host",
                "min_height",
                "move_speed_ratio",
                "b",
                "a"
            ]
        );
    }

    #[test]
    fn whole_floats_are_written_without_a_fraction() {
        let text = GameSettingsFile::default().to_pretty_json();
        assert!(
            text.contains("\"max_height_only_when_lobby_host\": 310,"),
            "{text}"
        );
        let mut s = GameSettingsFile::default();
        s.camera.move_speed_ratio = 1.5;
        assert!(s.to_pretty_json().contains("\"move_speed_ratio\": 1.5"));
    }

    #[cfg(windows)]
    #[test]
    fn pretty_output_uses_crlf_on_windows() {
        let text = GameSettingsFile::default().to_pretty_json();
        assert!(text.contains("\r\n"));
        assert!(!text.replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn anticheat_comparison_is_case_insensitive() {
        let s = GameSettingsFile::parse(r#"{"plugins":{"anticheat":"EasyAntiCheat"}}"#).unwrap();
        assert!(s.is_easy_anticheat());
        let s = GameSettingsFile::parse(r#"{"plugins":{"anticheat":"goanticheat"}}"#).unwrap();
        assert!(!s.is_easy_anticheat());
        // The new client's names (client.json) mean the same providers.
        let s = GameSettingsFile::parse(r#"{"plugins":{"anticheat":"genonline_eos"}}"#).unwrap();
        assert!(s.is_easy_anticheat());
        let s =
            GameSettingsFile::parse(r#"{"plugins":{"anticheat":"genonline_anticheat"}}"#).unwrap();
        assert!(!s.is_easy_anticheat());
    }

    #[test]
    fn invalid_json_is_an_error() {
        assert!(GameSettingsFile::parse("{").is_err());
        assert!(GameSettingsFile::parse(r#"{"render":{"fps_limit":"fast"}}"#).is_err());
    }

    #[test]
    fn file_round_trip_load_update_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("GeneralsOnlineData").join("settings.json");
        assert!(GameSettingsFile::try_load(&path).unwrap().is_none());
        GameSettingsFile::update(&path, |s| {
            s.plugins.anticheat = "goanticheat".into();
            s.extra.insert("keep".into(), Value::from(1));
        })
        .unwrap();
        GameSettingsFile::update(&path, |s| s.render.fps_limit = Some(30)).unwrap();
        let loaded = GameSettingsFile::load_or_default(&path).unwrap();
        assert_eq!(loaded.plugins.anticheat, "goanticheat");
        assert_eq!(loaded.render.fps_limit, Some(30));
        assert_eq!(loaded.extra["keep"], 1);
    }

    #[test]
    fn software_rendering_is_off_when_missing_and_written_only_when_on() {
        let mut file = LauncherSettingsFile::parse(r#"{"future_top":1}"#).unwrap();
        assert!(!file.software_rendering);
        assert!(!file.to_pretty_json().contains("software_rendering"));
        file.software_rendering = true;
        let again = LauncherSettingsFile::parse(&file.to_pretty_json()).unwrap();
        assert!(again.software_rendering);
        assert_eq!(again.extra["future_top"], 1);
    }

    #[test]
    fn auto_update_is_on_when_missing_and_saved_at_the_top_level() {
        assert!(LauncherSettingsFile::parse("{}").unwrap().auto_update());
        assert!(LauncherSettingsFile::default().auto_update());
        let mut file = LauncherSettingsFile::parse(r#"{"future_top":1}"#).unwrap();
        file.set_auto_update(false);
        let saved: Value = serde_json::from_str(&file.to_pretty_json()).unwrap();
        assert_eq!(saved["auto_update"], false);
        assert_eq!(saved["future_top"], 1);
        assert!(
            !LauncherSettingsFile::parse(&file.to_pretty_json())
                .unwrap()
                .auto_update()
        );
    }

    #[test]
    fn send_crash_reports_is_on_when_missing_and_saved_at_the_top_level() {
        // A file without the key (every file before setup v2) means on.
        assert!(
            LauncherSettingsFile::parse("{}")
                .unwrap()
                .send_crash_reports()
        );
        assert!(LauncherSettingsFile::default().send_crash_reports());
        assert!(
            !LauncherSettingsFile::parse(r#"{"send_crash_reports":false}"#)
                .unwrap()
                .send_crash_reports()
        );
        // Switched off: written as `false` at the top level, every other key kept.
        let mut file =
            LauncherSettingsFile::parse(r#"{"channel":"test","future_top":{"a":[1,2]}}"#).unwrap();
        file.set_send_crash_reports(false);
        let saved: Value = serde_json::from_str(&file.to_pretty_json()).unwrap();
        assert_eq!(saved["send_crash_reports"], Value::Bool(false));
        assert_eq!(saved["channel"], "test");
        assert_eq!(saved["future_top"], serde_json::json!({"a": [1, 2]}));
        // Switched on: written as `true`, not left out.
        file.set_send_crash_reports(true);
        let saved: Value = serde_json::from_str(&file.to_pretty_json()).unwrap();
        assert_eq!(saved["send_crash_reports"], Value::Bool(true));
        assert!(
            LauncherSettingsFile::parse(&file.to_pretty_json())
                .unwrap()
                .send_crash_reports()
        );
    }

    #[test]
    fn channel_key_wins_and_the_old_launcher_key_is_read_once() {
        // New files carry only `channel`.
        let text = LauncherSettingsFile::default().to_pretty_json();
        assert!(text.contains("\"channel\": \"live\""));
        assert!(!text.contains("prefer_experiemental_client"));
        // Old launcher files have only its misspelt key (true means live). It becomes `channel`.
        let legacy =
            LauncherSettingsFile::parse(r#"{"prefer_experiemental_client":false}"#).unwrap();
        assert_eq!(legacy.channel, Some(Channel::Test));
        assert_eq!(legacy.channel(), Channel::Test);
        let live = LauncherSettingsFile::parse(r#"{"prefer_experiemental_client":true}"#).unwrap();
        assert_eq!(live.channel(), Channel::Live);
        assert_eq!(
            LauncherSettingsFile::parse("{}").unwrap().channel(),
            Channel::Live
        );
        // `channel` decides when present.
        let both = LauncherSettingsFile::parse(
            r#"{"channel":"live","prefer_experiemental_client":false}"#,
        )
        .unwrap();
        assert_eq!(both.channel(), Channel::Live);
        // Saving writes the choice as `channel` and drops the old key.
        let mut file = legacy;
        let saved = file.to_pretty_json();
        assert!(saved.contains("\"channel\": \"test\""));
        assert!(!saved.contains("prefer_experiemental_client"));
        file.set_channel(Channel::Live);
        assert_eq!(file.channel, Some(Channel::Live));
        assert!(
            !file
                .to_pretty_json()
                .contains("prefer_experiemental_client")
        );
        // An unknown channel value is an error, like any other malformed field.
        assert!(LauncherSettingsFile::parse(r#"{"channel":"beta"}"#).is_err());
    }

    #[test]
    fn old_launcher_resolution_keys_are_read_once_and_never_written() {
        // Old launcher files kept the resolution in `windowed_*`. It moves to `resolution_*`.
        let old = LauncherSettingsFile::parse(
            r#"{"windowed":true,"windowed_width":1280,"windowed_height":720,"future":{"x":1}}"#,
        )
        .unwrap();
        assert_eq!((old.resolution_width, old.resolution_height), (1280, 720));
        assert_eq!(old.saved_resolution(), Some((1280, 720)));
        assert!(old.windowed);
        let text = old.to_pretty_json();
        assert!(!text.contains("windowed_width"));
        assert!(!text.contains("windowed_height"));
        assert!(text.contains("\"resolution_width\": 1280"));
        assert!(text.contains("\"future\""));
        // `resolution_*` wins, per axis, as before.
        let mixed = LauncherSettingsFile::parse(
            r#"{"resolution_width":1920,"windowed_width":1280,"windowed_height":720}"#,
        )
        .unwrap();
        assert_eq!(mixed.saved_resolution(), Some((1920, 720)));
    }

    #[test]
    fn the_clients_block_is_dropped_when_a_file_is_read_and_saved() {
        let file = LauncherSettingsFile::parse(
            r#"{"windowed":true,"clients":{"live":{"exe":"L.exe"},"beta":{"exe":"B.exe"}},"future":true}"#,
        )
        .unwrap();
        assert!(!file.extra.contains_key("clients"));
        let saved: Value = serde_json::from_str(&file.to_pretty_json()).unwrap();
        assert!(saved.get("clients").is_none());
        assert_eq!(saved["future"], true);
        let null = LauncherSettingsFile::parse(r#"{"clients":null}"#).unwrap();
        assert!(null.extra.is_empty());
        assert!(
            !LauncherSettingsFile::default()
                .to_pretty_json()
                .contains("clients")
        );
    }

    #[test]
    fn launcher_json_existing_fields_serialize_as_before() {
        let expected = r#"{
  "channel": "live",
  "windowed": false,
  "resolution_width": 0,
  "resolution_height": 0
}"#;
        let text = LauncherSettingsFile::default()
            .to_pretty_json()
            .replace("\r\n", "\n");
        assert_eq!(text, expected);
        // A file with every current key keeps them, and gains no key, when saved again.
        let full = r#"{"channel":"test","windowed":true,"resolution_width":1280,"resolution_height":720,"send_crash_reports":false,"future":[1]}"#;
        let saved: Value =
            serde_json::from_str(&LauncherSettingsFile::parse(full).unwrap().to_pretty_json())
                .unwrap();
        assert_eq!(saved, serde_json::from_str::<Value>(full).unwrap());
    }

    #[test]
    fn launcher_json_is_created_with_defaults_and_not_overwritten_when_malformed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("GeneralsOnlineData").join("launcher.json");
        let created = LauncherSettingsFile::load_or_create(&path).unwrap();
        assert_eq!(created, LauncherSettingsFile::default());
        assert!(path.is_file());
        fs::write(&path, "{ not json").unwrap();
        assert!(LauncherSettingsFile::load_or_create(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ not json");
    }
}
