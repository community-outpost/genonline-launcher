//! The Options page view-model (porting spec section 10.2 and the page behaviours listed at the
//! end of it): every control of the Gameplay, Display, Audio and Social pages as a value, the
//! load from `Options.ini` / `settings.json` / `launcher.json`, per-page dirty tracking, graphics
//! presets, "Defaults" with undo, "Discard" and the "Apply" write-back.
//!
//! Text boxes hold *text* (so "050" differs from "50"), check boxes hold a bool and combo boxes
//! hold the tag of the selected item. Nothing here touches Slint or the real machine: paths and
//! the display lists are passed in, so every behaviour is unit-tested against temp files.
//!
//! Not part of this model (they apply at once in the UI, see `docs/PORT_STATUS.md`): the
//! Content & plugins page (Community Patch, Control Bar Pro, anti-cheat provider).

use super::{
    client,
    ini::{self, IniDocument, IniValues},
    json::{GameSettingsFile, LauncherSettingsFile, SettingsError},
};
use std::{collections::HashSet, fmt, io, path::PathBuf};

/// The four pages this model covers, in the order of `GetChangedPageNames`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Page {
    Gameplay,
    Display,
    Audio,
    Social,
}

impl Page {
    pub const ALL: [Page; 4] = [Page::Gameplay, Page::Display, Page::Audio, Page::Social];

    /// The English page title.
    pub fn title(self) -> &'static str {
        match self {
            Page::Gameplay => "Gameplay",
            Page::Display => "Display",
            Page::Audio => "Audio",
            Page::Social => "Social",
        }
    }

    pub fn from_index(index: i32) -> Option<Page> {
        usize::try_from(index)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
    }
}

/// What a text box accepts while typing (`NumericOnly`, `SignedNumericOnly`, `DecimalOnly`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Digits,
    Signed,
    Decimal,
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    /// Default text and the input rule.
    Text(&'static str, Input),
    Check(bool),
    /// A combo box: the default tag (`Resolution` is special, see [`OptionsModel::default_of`]).
    Choice(&'static str),
}

macro_rules! controls {
    ($( $id:ident, $page:ident, $kind:expr; )*) => {
        /// One control of the page (the C# control names without their `txt`/`chk`/`cmb` prefix).
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Id { $($id),* }

        impl Id {
            pub const ALL: &'static [Id] = &[$(Id::$id),*];

            pub const fn page(self) -> Page {
                match self { $(Id::$id => Page::$page),* }
            }

            const fn kind(self) -> Kind {
                match self { $(Id::$id => $kind),* }
            }

            /// The Rust identifier, used by the UI callbacks.
            pub const fn name(self) -> &'static str {
                match self { $(Id::$id => stringify!($id)),* }
            }
        }
    };
}

const fn digits(default: &'static str) -> Kind {
    Kind::Text(default, Input::Digits)
}

// The order is the order of the reset buttons in the XAML, which is the order the C# page
// stages defaults in.
controls! {
    ArchiveReplays, Gameplay, Kind::Check(false);
    MaxCameraHeight, Gameplay, digits("310");
    MinCameraHeight, Gameplay, digits("100");
    CameraMovement, Gameplay, digits("50");
    CursorLockWindowed, Gameplay, Kind::Check(true);
    CursorLockFullscreen, Gameplay, Kind::Check(true);
    EdgeScrollWindowed, Gameplay, Kind::Check(false);
    EdgeScrollFullscreen, Gameplay, Kind::Check(true);
    PlayerObserver, Gameplay, Kind::Check(true);
    ShowMoneyPerMinute, Gameplay, Kind::Check(false);
    ObserverStatsFontSize, Gameplay, digits("7");
    ObserverNotificationFontSize, Gameplay, digits("10");
    ObserverPowerUsage, Gameplay, Kind::Check(true);
    ObserverPowerPurchase, Gameplay, Kind::Check(true);
    ObserverMilestones, Gameplay, Kind::Check(true);
    TransitionSpeed, Gameplay, Kind::Text("2.5", Input::Decimal);
    Retaliation, Gameplay, Kind::Check(true);
    DoubleClickAttackMove, Gameplay, Kind::Check(false);
    AlternateMouse, Gameplay, Kind::Check(false);
    RightMouseScroll, Gameplay, Kind::Check(true);

    Resolution, Display, Kind::Choice("");
    Windowed, Display, Kind::Check(false);
    LimitFramerate, Display, Kind::Check(true);
    FpsLimit, Display, digits("60");
    DetailProfile, Display, Kind::Choice("Custom");
    AntiAliasing, Display, Kind::Choice("0");
    TextureResolution, Display, Kind::Choice("0");
    MaxParticleCount, Display, digits("1500");
    ShadowVolumes, Display, Kind::Check(false);
    ShadowDecals, Display, Kind::Check(true);
    CloudShadows, Display, Kind::Check(true);
    GroundLighting, Display, Kind::Check(true);
    SoftWaterEdges, Display, Kind::Check(true);
    BuildingOcclusion, Display, Kind::Check(true);
    ShowTrees, Display, Kind::Check(true);
    ExtraAnimations, Display, Kind::Check(true);
    DynamicLod, Display, Kind::Check(true);
    HeatEffects, Display, Kind::Check(false);
    Gamma, Display, digits("50");
    ResolutionFontAdjustment, Display, Kind::Text("-100", Input::Signed);
    JpegQuality, Display, digits("80");
    NetworkLatencyFontSize, Display, digits("8");
    RenderFpsFontSize, Display, digits("8");
    SystemTimeFontSize, Display, digits("8");
    GameTimeFontSize, Display, digits("8");
    PlayerInfoFontSize, Display, digits("8");

    MusicVolume, Audio, digits("55");
    SfxVolume, Audio, digits("80");
    VoiceVolume, Audio, digits("70");
    TransactionVolume, Audio, digits("0");

    ChatDuration, Social, digits("30");
    ChatFilter, Social, Kind::Choice("standard");
    FriendOnlineInGame, Social, Kind::Check(true);
    FriendOnlineInMenus, Social, Kind::Check(true);
    FriendOfflineInGame, Social, Kind::Check(true);
    FriendOfflineInMenus, Social, Kind::Check(true);
    FriendRequestInGame, Social, Kind::Check(true);
    FriendRequestInMenus, Social, Kind::Check(true);
    FriendAcceptedInGame, Social, Kind::Check(true);
    FriendAcceptedInMenus, Social, Kind::Check(true);
}

impl Id {
    pub fn from_name(name: &str) -> Option<Id> {
        Self::ALL.iter().copied().find(|id| id.name() == name)
    }

    /// Editing this control flips the detail profile to Custom (the `GraphicsOption_*` handlers).
    fn is_graphics_option(self) -> bool {
        matches!(
            self,
            Id::TextureResolution
                | Id::MaxParticleCount
                | Id::ShadowVolumes
                | Id::ShadowDecals
                | Id::CloudShadows
                | Id::GroundLighting
                | Id::SoftWaterEdges
                | Id::BuildingOcclusion
                | Id::ShowTrees
                | Id::ExtraAnimations
                | Id::DynamicLod
                | Id::HeatEffects
        )
    }
}

/// A control's value: text for text boxes and the tag of a combo box, a bool for check boxes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Text(String),
    Check(bool),
}

/// Detail profile tags in combo order.
pub const PROFILES: [&str; 5] = ["Low", "Medium", "High", "VeryHigh", "Custom"];
/// Anti-aliasing tags in combo order (Off, 2x, 4x, 8x MSAA).
pub const ANTI_ALIASING: [&str; 4] = ["0", "2", "4", "8"];
/// Texture resolution tags in combo order (High, Medium, Low).
pub const TEXTURES: [&str; 3] = ["0", "1", "2"];
/// The `chat.filter_level` values of settings.client.json in combo order (Off, Extreme only,
/// Standard, Strict).
pub const CHAT_FILTERS: [&str; 4] = ["off", "extreme", "standard", "strict"];

/// `GraphicsPreset`: TextureReduction, particle count and the ten effect toggles in the order
/// shadow volumes, shadow decals, cloud map, light map, soft water, building occlusion, trees,
/// extra animations, dynamic LOD, heat effects.
struct Preset {
    name: &'static str,
    texture: &'static str,
    particles: i64,
    toggles: [bool; 10],
}

const EFFECT_IDS: [Id; 10] = [
    Id::ShadowVolumes,
    Id::ShadowDecals,
    Id::CloudShadows,
    Id::GroundLighting,
    Id::SoftWaterEdges,
    Id::BuildingOcclusion,
    Id::ShowTrees,
    Id::ExtraAnimations,
    Id::DynamicLod,
    Id::HeatEffects,
];

const PRESETS: [Preset; 4] = [
    Preset {
        name: "Low",
        texture: "1",
        particles: 500,
        toggles: [
            false, false, false, false, false, true, false, false, true, true,
        ],
    },
    Preset {
        name: "Medium",
        texture: "0",
        particles: 1500,
        toggles: [false, true, true, true, true, true, true, true, true, true],
    },
    Preset {
        name: "High",
        texture: "0",
        particles: 3000,
        toggles: [true; 10],
    },
    Preset {
        name: "VeryHigh",
        texture: "0",
        particles: 5000,
        toggles: [true; 10],
    },
];

fn preset(tag: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.name.eq_ignore_ascii_case(tag))
}

/// The canonical spelling of a profile tag (the combo lookup is case-insensitive).
fn canonical_profile(tag: &str) -> Option<&'static str> {
    PROFILES
        .iter()
        .copied()
        .find(|p| p.eq_ignore_ascii_case(tag))
}

const INT_MAX: i64 = i32::MAX as i64;

fn resolution_tag(width: i32, height: i32) -> String {
    format!("{width} {height}")
}

/// A page's text-box input rule applied to a whole new text: the edit is kept when it is a
/// valid prefix of a value, otherwise the old text stays (the `PreviewTextInput` handlers
/// reject the keystroke). Deleting down to an empty box is always allowed.
pub fn sanitize_input(input: Input, old: &str, new: &str) -> String {
    let valid = match input {
        Input::Digits => new.len() <= 10 && new.chars().all(|c| c.is_ascii_digit()),
        Input::Signed => {
            new.is_empty() || new == "-" || (new.len() <= 11 && new.parse::<i32>().is_ok())
        }
        Input::Decimal => {
            new.is_empty()
                || (new.len() <= 12
                    && new.matches('.').count() <= 1
                    && new.chars().all(|c| c.is_ascii_digit() || c == '.')
                    && new.chars().any(|c| c.is_ascii_digit()))
        }
    };
    if valid {
        new.to_owned()
    } else {
        old.to_owned()
    }
}

/// What "Defaults" applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Page(Page),
    All,
}

impl Scope {
    fn contains(self, id: Id) -> bool {
        match self {
            Scope::All => true,
            Scope::Page(page) => id.page() == page,
        }
    }
}

/// Where the display facts come from. Passed in so tests never enumerate the real display.
#[derive(Clone, Debug)]
pub struct DisplayFacts {
    /// `GetNativeResolution`.
    pub native: (i32, i32),
    /// `GetSupportedResolutions`, already filtered and sorted.
    pub supported: Vec<(i32, i32)>,
}

/// The launch options the page starts from (`LaunchOptions`, which include command-line
/// overrides).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Launch {
    pub windowed: bool,
    pub width: i32,
    pub height: i32,
}

/// The three files the page reads and writes.
#[derive(Clone, Debug)]
pub struct Files {
    /// The legacy client's settings.json (`Documents\<user data>\GeneralsOnlineData`).
    pub settings_json: PathBuf,
    /// The legacy client is installed: Apply writes settings.json. Otherwise Apply neither reads
    /// nor writes it.
    pub write_settings_json: bool,
    /// The settings.client.json of the new clients, one file for both games and both channels,
    /// when one is installed. Apply writes it too, and the page reads it when `read_client` is set.
    pub client_json: Option<PathBuf>,
    /// The page shows the values of the new client file, because Play starts a new client.
    /// Otherwise it shows the values of `settings_json`.
    pub read_client: bool,
    pub launcher_json: PathBuf,
    pub options_ini: PathBuf,
    /// The Options.ini of the other installed game. Apply writes the same keys there.
    pub other_options_ini: Vec<PathBuf>,
}

/// What `Apply` saved that the rest of the launcher needs (`LaunchOptions` after a save).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Applied {
    pub windowed: bool,
    pub width: i32,
    pub height: i32,
}

/// Why a save failed. Nothing is written when the first two fail.
#[derive(Debug)]
pub enum ApplyError {
    Launcher(SettingsError),
    Settings(SettingsError),
    /// settings.client.json.
    Client(io::Error),
    Ini(io::Error),
    /// A game changed these Options.ini keys since the page read the file, and the page would
    /// overwrite them. The next Apply writes them.
    ChangedByGame(Vec<&'static str>),
}

impl fmt::Display for ApplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Launcher(e) => write!(f, "launcher.json: {e}"),
            Self::Settings(e) => write!(f, "settings.json: {e}"),
            Self::Client(e) => write!(f, "settings.client.json: {e}"),
            Self::Ini(e) => write!(f, "Options.ini: {e}"),
            Self::ChangedByGame(keys) => write!(f, "Options.ini changed: {}", keys.join(", ")),
        }
    }
}

impl std::error::Error for ApplyError {}

pub struct OptionsModel {
    current: Vec<Value>,
    /// The last applied (or loaded) values: what dirty tracking compares against.
    loaded: Vec<Value>,
    resolutions: Vec<(i32, i32)>,
    native: (i32, i32),
    /// `_beforeDefaultsControlValues`: the scope staged to defaults last, for "Undo".
    before_defaults: Option<Vec<(Id, Value)>>,
    /// `_editedAfterDefaults`: controls changed since the last "Defaults".
    edited_after_defaults: HashSet<Id>,
    applying_defaults: bool,
    /// `_settingsFileNeedsReplacement`: settings.json was unreadable at load.
    needs_replacement: bool,
    /// Options.ini as the page last read or wrote it: Apply writes only the keys whose value
    /// differs from it.
    ini_at_load: IniValues,
    /// The keys a game changed that the last Apply named: the next Apply overwrites them.
    overwrite: Vec<&'static str>,
}

/// The slot of a control: the enum is fieldless and declared in `Id::ALL` order.
fn index(id: Id) -> usize {
    id as usize
}

impl OptionsModel {
    /// The defaults of the page's controls (`ResetSetting_Click`). The resolution default is
    /// the native one.
    fn default_of(&self, id: Id) -> Value {
        match id.kind() {
            Kind::Text(default, _) => Value::Text(default.to_owned()),
            Kind::Check(default) => Value::Check(default),
            Kind::Choice(_) if id == Id::Resolution => {
                Value::Text(resolution_tag(self.native.0, self.native.1))
            }
            Kind::Choice(default) => Value::Text(default.to_owned()),
        }
    }

    // ------------------------------------------------------------------------------- loading

    /// `LoadGameSettings` + `LoadIniSettings`. `settings` is `None` when settings.json could not
    /// be read: defaults are staged and the page asks to replace the file.
    pub fn load(
        settings: Option<&GameSettingsFile>,
        ini: &IniValues,
        launch: Launch,
        display: &DisplayFacts,
    ) -> Self {
        let needs_replacement = settings.is_none();
        let default_settings;
        let settings = match settings {
            Some(settings) => settings,
            None => {
                default_settings = GameSettingsFile::default();
                &default_settings
            }
        };
        let mut model = Self {
            current: Vec::new(),
            loaded: Vec::new(),
            resolutions: display.supported.clone(),
            native: display.native,
            before_defaults: None,
            edited_after_defaults: HashSet::new(),
            applying_defaults: false,
            needs_replacement,
            ini_at_load: ini.clone(),
            overwrite: Vec::new(),
        };
        model.current = Id::ALL.iter().map(|&id| model.default_of(id)).collect();
        model.read_settings_json(settings, launch);
        model.read_ini(settings, ini, launch);
        model.loaded = model.current.clone();
        model
    }

    /// Adds `resolution` to the list (kept sorted, largest first) when it is missing.
    fn ensure_resolution(&mut self, resolution: (i32, i32)) {
        if !self.resolutions.contains(&resolution) {
            self.resolutions.push(resolution);
            self.resolutions.sort_unstable_by(|a, b| b.cmp(a));
        }
    }

    fn put_text(&mut self, id: Id, value: impl Into<String>) {
        self.current[index(id)] = Value::Text(value.into());
    }

    fn put_check(&mut self, id: Id, value: bool) {
        self.current[index(id)] = Value::Check(value);
    }

    fn read_settings_json(&mut self, settings: &GameSettingsFile, launch: Launch) {
        // `(int)float` truncates toward zero.
        self.put_text(
            Id::MaxCameraHeight,
            (settings.camera.max_height_only_when_lobby_host as i32).to_string(),
        );
        self.put_text(
            Id::MinCameraHeight,
            (settings.camera.min_height as i32).to_string(),
        );
        self.put_text(
            Id::ChatDuration,
            settings.chat.duration_seconds_until_fade_out.to_string(),
        );
        self.put_check(Id::LimitFramerate, settings.render.limit_framerate);
        self.put_text(Id::FpsLimit, settings.render.fps_limit.to_string());
        self.put_check(Id::Windowed, launch.windowed);
        let social = &settings.social;
        for (id, value) in [
            (
                Id::FriendOnlineInGame,
                social.notification_friend_comes_online_gameplay,
            ),
            (
                Id::FriendOnlineInMenus,
                social.notification_friend_comes_online_menus,
            ),
            (
                Id::FriendOfflineInGame,
                social.notification_friend_goes_offline_gameplay,
            ),
            (
                Id::FriendOfflineInMenus,
                social.notification_friend_goes_offline_menus,
            ),
            (
                Id::FriendRequestInGame,
                social.notification_player_sends_request_gameplay,
            ),
            (
                Id::FriendRequestInMenus,
                social.notification_player_sends_request_menus,
            ),
            (
                Id::FriendAcceptedInGame,
                social.notification_player_accepts_request_gameplay,
            ),
            (
                Id::FriendAcceptedInMenus,
                social.notification_player_accepts_request_menus,
            ),
        ] {
            self.put_check(id, value);
        }
    }

    fn read_ini(&mut self, settings: &GameSettingsFile, ini: &IniValues, launch: Launch) {
        // Options.ini overrides the launch resolution; nothing saved falls back to native.
        let (mut width, mut height) = ini.resolution().unwrap_or((launch.width, launch.height));
        if width <= 0 || height <= 0 {
            (width, height) = self.native;
        }
        self.ensure_resolution((width, height));
        self.put_text(Id::Resolution, resolution_tag(width, height));

        let scroll_factor = ini.get_int("ScrollFactor", 50, 1, INT_MAX);
        self.put_text(
            Id::CameraMovement,
            ini::effective_camera_movement(settings.camera.move_speed_ratio, scroll_factor)
                .to_string(),
        );
        self.put_text(
            Id::TransitionSpeed,
            ini::format_double(ini.get_double(
                "GameWindowTransitionSpeedMultiplier",
                2.5,
                1.0,
                1000.0,
            )),
        );
        let bools = [
            (
                Id::CursorLockFullscreen,
                "CursorCaptureEnabledInFullscreenGame",
                true,
            ),
            (
                Id::CursorLockWindowed,
                "CursorCaptureEnabledInWindowedGame",
                true,
            ),
            (
                Id::EdgeScrollFullscreen,
                "ScreenEdgeScrollEnabledInFullscreenApp",
                true,
            ),
            (
                Id::EdgeScrollWindowed,
                "ScreenEdgeScrollEnabledInWindowedApp",
                false,
            ),
            (Id::Retaliation, "Retaliation", true),
            (Id::DoubleClickAttackMove, "UseDoubleClickAttackMove", false),
            (Id::AlternateMouse, "UseAlternateMouse", false),
            (
                Id::RightMouseScroll,
                "UseRightMouseScrollWithAlternateMouse",
                true,
            ),
            (Id::ArchiveReplays, "ArchiveReplays", false),
            (Id::ShadowVolumes, "UseShadowVolumes", false),
            (Id::ShadowDecals, "UseShadowDecals", true),
            (Id::CloudShadows, "UseCloudMap", true),
            (Id::GroundLighting, "UseLightMap", true),
            (Id::SoftWaterEdges, "ShowSoftWaterEdge", true),
            (Id::BuildingOcclusion, "BuildingOcclusion", true),
            (Id::ShowTrees, "ShowTrees", true),
            (Id::ExtraAnimations, "ExtraAnimations", true),
            (Id::DynamicLod, "DynamicLOD", true),
            (Id::HeatEffects, "HeatEffects", false),
            (Id::PlayerObserver, "PlayerObserverEnabled", true),
            (Id::ShowMoneyPerMinute, "ShowMoneyPerMinute", false),
            (
                Id::ObserverPowerUsage,
                "ObserverNotificationSpecialPowerUsage",
                true,
            ),
            (
                Id::ObserverPowerPurchase,
                "ObserverNotificationSpecialPowerPurchase",
                true,
            ),
            (
                Id::ObserverMilestones,
                "ObserverNotificationMilestone",
                true,
            ),
        ];
        for (id, key, default) in bools {
            self.put_check(id, ini.get_bool(key, default));
        }

        let aa = ini::normalize_anti_aliasing(ini.get_int("AntiAliasing", 0, 0, 8));
        self.put_text(Id::AntiAliasing, aa.to_string());

        let stored = ini.get_str("StaticGameLOD", "Custom");
        // The legacy "Recommended" is the fixed Custom baseline; an unknown name is Medium.
        let profile = if stored.eq_ignore_ascii_case("Recommended") {
            "Custom"
        } else {
            canonical_profile(stored).unwrap_or("Medium")
        };
        self.put_text(Id::DetailProfile, profile);
        self.put_text(
            Id::TextureResolution,
            ini.get_int("TextureReduction", 0, 0, 2).to_string(),
        );
        self.put_text(
            Id::MaxParticleCount,
            ini.get_int("MaxParticleCount", 1500, 100, INT_MAX)
                .to_string(),
        );
        // A named preset overwrites the individual graphics values that were just read.
        if let Some(preset) = preset(profile) {
            self.write_preset(preset);
        }

        self.put_text(
            Id::MusicVolume,
            ini.get_int("MusicVolume", 55, 0, 100).to_string(),
        );
        self.put_text(Id::SfxVolume, ini::effective_sfx_volume(ini).to_string());
        self.put_text(
            Id::VoiceVolume,
            ini.get_int("VoiceVolume", 70, 0, 100).to_string(),
        );
        self.put_text(
            Id::TransactionVolume,
            ini.get_int("MoneyTransactionVolume", 0, 0, 100).to_string(),
        );
        let ints = [
            (Id::Gamma, "Gamma", 50, 0, 100),
            (
                Id::ResolutionFontAdjustment,
                "ResolutionFontAdjustment",
                -100,
                -100,
                300,
            ),
            (Id::JpegQuality, "JpegQuality", 80, 50, 95),
            (
                Id::NetworkLatencyFontSize,
                "NetworkLatencyFontSize",
                8,
                0,
                64,
            ),
            (Id::RenderFpsFontSize, "RenderFpsFontSize", 8, 0, 64),
            (Id::SystemTimeFontSize, "SystemTimeFontSize", 8, 0, 64),
            (Id::GameTimeFontSize, "GameTimeFontSize", 8, 0, 64),
            (Id::PlayerInfoFontSize, "PlayerInfoListFontSize", 8, 0, 64),
            (Id::ObserverStatsFontSize, "ObserverStatsFontSize", 7, 0, 15),
            (
                Id::ObserverNotificationFontSize,
                "ObserverNotificationFontSize",
                10,
                0,
                15,
            ),
        ];
        for (id, key, default, min, max) in ints {
            self.put_text(id, ini.get_int(key, default, min, max).to_string());
        }
    }

    /// Writes a preset's twelve values without any change tracking (`ApplyGraphicsPreset`
    /// during load).
    fn write_preset(&mut self, preset: &Preset) {
        self.put_text(Id::TextureResolution, preset.texture);
        self.put_text(Id::MaxParticleCount, preset.particles.to_string());
        for (id, value) in EFFECT_IDS.into_iter().zip(preset.toggles) {
            self.put_check(id, value);
        }
    }

    // --------------------------------------------------------------------------------- access

    pub fn value(&self, id: Id) -> &Value {
        &self.current[index(id)]
    }

    pub fn text(&self, id: Id) -> &str {
        match self.value(id) {
            Value::Text(text) => text,
            Value::Check(_) => "",
        }
    }

    pub fn check(&self, id: Id) -> bool {
        matches!(self.value(id), Value::Check(true))
    }

    /// The position of a combo's selected item, or 0 when nothing matches.
    pub fn choice_index(&self, id: Id) -> usize {
        let tag = self.text(id);
        match id {
            Id::Resolution => self
                .resolutions
                .iter()
                .position(|&(w, h)| resolution_tag(w, h) == tag),
            Id::DetailProfile => PROFILES.iter().position(|p| p.eq_ignore_ascii_case(tag)),
            Id::AntiAliasing => ANTI_ALIASING.iter().position(|p| *p == tag),
            Id::TextureResolution => TEXTURES.iter().position(|p| *p == tag),
            Id::ChatFilter => CHAT_FILTERS.iter().position(|p| *p == tag),
            _ => None,
        }
        .unwrap_or(0)
    }

    pub fn resolutions(&self) -> &[(i32, i32)] {
        &self.resolutions
    }

    /// The selected resolution, if the list has one.
    pub fn selected_resolution(&self) -> Option<(i32, i32)> {
        self.resolutions
            .get(self.choice_index(Id::Resolution))
            .copied()
    }

    pub fn settings_unreadable(&self) -> bool {
        self.needs_replacement
    }

    // -------------------------------------------------------------------------------- editing

    /// Sets a control, tracking the edit for "Undo" when the value actually changes.
    fn assign(&mut self, id: Id, value: Value) -> bool {
        let slot = index(id);
        if self.current[slot] == value {
            return false;
        }
        self.current[slot] = value;
        if self.before_defaults.is_some() && !self.applying_defaults {
            self.edited_after_defaults.insert(id);
        }
        true
    }

    /// The user typed into a text box. The keystroke filter of the control applies.
    pub fn set_text(&mut self, id: Id, text: &str) {
        let Kind::Text(_, input) = id.kind() else {
            return;
        };
        let text = sanitize_input(input, self.text(id), text);
        if self.assign(id, Value::Text(text)) && id.is_graphics_option() {
            self.mark_custom();
        }
    }

    pub fn set_check(&mut self, id: Id, value: bool) {
        if !matches!(id.kind(), Kind::Check(_)) {
            return;
        }
        if self.assign(id, Value::Check(value)) && id.is_graphics_option() {
            self.mark_custom();
        }
    }

    /// The user picked item `item` of a combo box.
    pub fn set_choice(&mut self, id: Id, item: usize) {
        let tag = match id {
            Id::Resolution => self
                .resolutions
                .get(item)
                .map(|&(w, h)| resolution_tag(w, h)),
            Id::DetailProfile => PROFILES.get(item).map(|t| (*t).to_owned()),
            Id::AntiAliasing => ANTI_ALIASING.get(item).map(|t| (*t).to_owned()),
            Id::TextureResolution => TEXTURES.get(item).map(|t| (*t).to_owned()),
            Id::ChatFilter => CHAT_FILTERS.get(item).map(|t| (*t).to_owned()),
            _ => None,
        };
        let Some(tag) = tag else { return };
        if !self.assign(id, Value::Text(tag.clone())) {
            return;
        }
        match id {
            // Selecting a preset populates the controls (without turning the profile Custom).
            Id::DetailProfile => {
                if let Some(preset) = preset(&tag) {
                    self.assign_preset(preset);
                }
            }
            Id::TextureResolution => self.mark_custom(),
            _ => {}
        }
    }

    fn assign_preset(&mut self, preset: &Preset) {
        self.assign(
            Id::TextureResolution,
            Value::Text(preset.texture.to_owned()),
        );
        self.assign(
            Id::MaxParticleCount,
            Value::Text(preset.particles.to_string()),
        );
        for (id, value) in EFFECT_IDS.into_iter().zip(preset.toggles) {
            self.assign(id, Value::Check(value));
        }
    }

    /// `MarkGraphicsProfileCustom`: editing an individual graphics option leaves the preset.
    fn mark_custom(&mut self) {
        self.assign(Id::DetailProfile, Value::Text("Custom".to_owned()));
    }

    /// A text box lost focus: an empty one takes its default back (`RequiredTextBox_LostFocus`).
    pub fn commit(&mut self, id: Id) {
        if let Kind::Text(default, _) = id.kind()
            && self.text(id).trim().is_empty()
        {
            self.assign(id, Value::Text(default.to_owned()));
            if id.is_graphics_option() {
                self.mark_custom();
            }
        }
    }

    /// Some text box is empty (it would take its default back on `commit_all`).
    pub fn has_blank_text(&self) -> bool {
        Id::ALL
            .iter()
            .any(|&id| matches!(id.kind(), Kind::Text(..)) && self.text(id).trim().is_empty())
    }

    /// Every empty text box takes its default back (leaving a page counts as leaving its boxes).
    pub fn commit_all(&mut self) {
        for &id in Id::ALL {
            self.commit(id);
        }
    }

    // --------------------------------------------------------------------------------- dirty

    pub fn has_unsaved_changes(&self) -> bool {
        self.needs_replacement || self.current != self.loaded
    }

    pub fn page_changed(&self, page: Page) -> bool {
        Id::ALL
            .iter()
            .any(|&id| id.page() == page && self.current[index(id)] != self.loaded[index(id)])
    }

    /// `GetChangedPageNames`, in page order.
    pub fn changed_pages(&self) -> Vec<Page> {
        Page::ALL
            .into_iter()
            .filter(|&page| self.page_changed(page))
            .collect()
    }

    // ----------------------------------------------------------- defaults, undo, discard

    pub fn can_undo(&self) -> bool {
        self.before_defaults.is_some()
    }

    /// "Reset this page" / "Reset all pages": stages the defaults of every control in the scope
    /// and remembers what they were, replacing any earlier undo snapshot.
    pub fn stage_defaults(&mut self, scope: Scope) {
        self.before_defaults = Some(
            Id::ALL
                .iter()
                .filter(|&&id| scope.contains(id))
                .map(|&id| (id, self.value(id).clone()))
                .collect(),
        );
        self.edited_after_defaults.clear();
        self.applying_defaults = true;
        for &id in Id::ALL.iter().filter(|&&id| scope.contains(id)) {
            let default = self.default_of(id);
            self.assign(id, default);
        }
        self.applying_defaults = false;
        // The default resolution is always selectable.
        self.ensure_resolution(self.native);
    }

    /// "Undo last reset": restores the controls of the last reset scope, except the ones edited
    /// since.
    pub fn undo_defaults(&mut self) {
        let Some(snapshot) = self.before_defaults.take() else {
            return;
        };
        for (id, value) in snapshot {
            if !self.edited_after_defaults.contains(&id) {
                self.current[index(id)] = value;
            }
        }
        self.edited_after_defaults.clear();
    }

    /// "Discard": every control returns to the last applied value, the undo snapshot is dropped
    /// and a pending settings.json replacement is cancelled.
    pub fn discard_all(&mut self) {
        self.current = self.loaded.clone();
        self.before_defaults = None;
        self.edited_after_defaults.clear();
        self.needs_replacement = false;
        self.overwrite.clear();
    }

    // ----------------------------------------------------------------------------------- save

    /// `RestoreRequiredDefaults`: every empty text box takes its default.
    fn restore_required_defaults(&mut self) {
        for &id in Id::ALL {
            if let Kind::Text(default, _) = id.kind()
                && self.text(id).trim().is_empty()
            {
                self.put_text(id, default);
            }
        }
    }

    /// `ParseInt`: the text as an `int`, or the fallback.
    fn parse_int(&self, id: Id, fallback: i32) -> i32 {
        self.text(id).trim().parse().unwrap_or(fallback)
    }

    /// `ClampTextBox`.
    fn clamp_int(&self, id: Id, fallback: i32, min: i64, max: i64) -> i64 {
        i64::from(self.parse_int(id, fallback)).clamp(min, max)
    }

    /// The `Options.ini` values `SaveIniSettings` writes, in its order.
    fn ini_updates(&self, resolution: (i32, i32)) -> Vec<(&'static str, String)> {
        let yes = |id: Id| ini::yes_no(self.check(id)).to_owned();
        let int = |id: Id, fallback: i32, min: i64, max: i64| {
            self.clamp_int(id, fallback, min, max).to_string()
        };
        let (sfx_3d, sfx_2d) = ini::sfx_volumes_for_save(self.clamp_int(Id::SfxVolume, 80, 0, 100));
        let transition = self
            .text(Id::TransitionSpeed)
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map_or(2.5, |v| v.clamp(1.0, 1000.0));
        vec![
            ("Resolution", resolution_tag(resolution.0, resolution.1)),
            (
                "ScrollFactor",
                int(
                    Id::CameraMovement,
                    50,
                    ini::SCROLL_FACTOR_MIN,
                    ini::SCROLL_FACTOR_MAX,
                ),
            ),
            (
                "GameWindowTransitionSpeedMultiplier",
                ini::format_double(transition),
            ),
            (
                "ScreenEdgeScrollEnabledInFullscreenApp",
                yes(Id::EdgeScrollFullscreen),
            ),
            (
                "ScreenEdgeScrollEnabledInWindowedApp",
                yes(Id::EdgeScrollWindowed),
            ),
            (
                "CursorCaptureEnabledInFullscreenGame",
                yes(Id::CursorLockFullscreen),
            ),
            (
                "CursorCaptureEnabledInWindowedGame",
                yes(Id::CursorLockWindowed),
            ),
            ("Retaliation", yes(Id::Retaliation)),
            ("UseDoubleClickAttackMove", yes(Id::DoubleClickAttackMove)),
            ("UseAlternateMouse", yes(Id::AlternateMouse)),
            (
                "UseRightMouseScrollWithAlternateMouse",
                yes(Id::RightMouseScroll),
            ),
            ("ArchiveReplays", yes(Id::ArchiveReplays)),
            ("AntiAliasing", self.text(Id::AntiAliasing).to_owned()),
            ("StaticGameLOD", self.text(Id::DetailProfile).to_owned()),
            (
                "TextureReduction",
                self.text(Id::TextureResolution).to_owned(),
            ),
            (
                "MaxParticleCount",
                int(Id::MaxParticleCount, 1500, 100, INT_MAX),
            ),
            ("UseShadowVolumes", yes(Id::ShadowVolumes)),
            ("UseShadowDecals", yes(Id::ShadowDecals)),
            ("UseCloudMap", yes(Id::CloudShadows)),
            ("UseLightMap", yes(Id::GroundLighting)),
            ("ShowSoftWaterEdge", yes(Id::SoftWaterEdges)),
            ("BuildingOcclusion", yes(Id::BuildingOcclusion)),
            ("ShowTrees", yes(Id::ShowTrees)),
            ("ExtraAnimations", yes(Id::ExtraAnimations)),
            ("DynamicLOD", yes(Id::DynamicLod)),
            ("HeatEffects", yes(Id::HeatEffects)),
            ("MusicVolume", int(Id::MusicVolume, 55, 0, 100)),
            ("SFXVolume", sfx_2d.to_string()),
            ("SFX3DVolume", sfx_3d.to_string()),
            ("VoiceVolume", int(Id::VoiceVolume, 70, 0, 100)),
            (
                "MoneyTransactionVolume",
                int(Id::TransactionVolume, 0, 0, 100),
            ),
            ("Gamma", int(Id::Gamma, 50, 0, 100)),
            (
                "ResolutionFontAdjustment",
                int(Id::ResolutionFontAdjustment, -100, -100, 300),
            ),
            ("JpegQuality", int(Id::JpegQuality, 80, 50, 95)),
            (
                "NetworkLatencyFontSize",
                int(Id::NetworkLatencyFontSize, 8, 0, 64),
            ),
            ("RenderFpsFontSize", int(Id::RenderFpsFontSize, 8, 0, 64)),
            ("SystemTimeFontSize", int(Id::SystemTimeFontSize, 8, 0, 64)),
            ("GameTimeFontSize", int(Id::GameTimeFontSize, 8, 0, 64)),
            (
                "PlayerInfoListFontSize",
                int(Id::PlayerInfoFontSize, 8, 0, 64),
            ),
            ("PlayerObserverEnabled", yes(Id::PlayerObserver)),
            ("ShowMoneyPerMinute", yes(Id::ShowMoneyPerMinute)),
            (
                "ObserverStatsFontSize",
                int(Id::ObserverStatsFontSize, 7, 0, 15),
            ),
            (
                "ObserverNotificationFontSize",
                int(Id::ObserverNotificationFontSize, 10, 0, 15),
            ),
            (
                "ObserverNotificationSpecialPowerUsage",
                yes(Id::ObserverPowerUsage),
            ),
            (
                "ObserverNotificationSpecialPowerPurchase",
                yes(Id::ObserverPowerPurchase),
            ),
            ("ObserverNotificationMilestone", yes(Id::ObserverMilestones)),
        ]
    }

    /// Merges the page's fields into settings.json (`PersistGameSettingsFile`). Fields the page
    /// does not show, the Content & plugins fields and unknown fields are left as they are.
    fn merge_settings(&self, settings: &mut GameSettingsFile, network: Option<(i32, bool)>) {
        settings.camera.max_height_only_when_lobby_host =
            self.parse_int(Id::MaxCameraHeight, 310) as f32;
        settings.camera.min_height = self.parse_int(Id::MinCameraHeight, 100) as f32;
        // The legacy camera multiplier is folded into `ScrollFactor`.
        settings.camera.move_speed_ratio = ini::LEGACY_MOVE_SPEED_RATIO;
        settings.chat.duration_seconds_until_fade_out = self.parse_int(Id::ChatDuration, 30);
        settings.render.limit_framerate = self.check(Id::LimitFramerate);
        settings.render.fps_limit = self.parse_int(Id::FpsLimit, 60);
        let social = &mut settings.social;
        social.notification_friend_comes_online_gameplay = self.check(Id::FriendOnlineInGame);
        social.notification_friend_comes_online_menus = self.check(Id::FriendOnlineInMenus);
        social.notification_friend_goes_offline_gameplay = self.check(Id::FriendOfflineInGame);
        social.notification_friend_goes_offline_menus = self.check(Id::FriendOfflineInMenus);
        social.notification_player_sends_request_gameplay = self.check(Id::FriendRequestInGame);
        social.notification_player_sends_request_menus = self.check(Id::FriendRequestInMenus);
        social.notification_player_accepts_request_gameplay = self.check(Id::FriendAcceptedInGame);
        social.notification_player_accepts_request_menus = self.check(Id::FriendAcceptedInMenus);
        // `ApplyCachedSelection`: the connection the stats probe found wins over the file.
        if let Some((http_version, alternative)) = network {
            settings.network.http_version = http_version;
            settings.network.use_alternative_endpoint = alternative;
        }
    }

    /// The keys of settings.client.json the page manages, with the values of the page. The new
    /// client reads the observer settings from this file and not from Options.ini. Everything the
    /// page does not show, such as the camera factors, the UI style and the network section, is
    /// not in the list, so a write leaves it as it is.
    fn client_updates(&self) -> Vec<(&'static [&'static str], serde_json::Value)> {
        use serde_json::Value as Json;
        let number = |id: Id, fallback: i32| Json::from(self.parse_int(id, fallback));
        let observer_size = |id: Id, fallback: i32| Json::from(self.clamp_int(id, fallback, 0, 15));
        let flag = |id: Id| Json::from(self.check(id));
        vec![
            (
                &["camera", "max_height_only_when_lobby_host"],
                number(Id::MaxCameraHeight, 310),
            ),
            (&["camera", "min_height"], number(Id::MinCameraHeight, 100)),
            (
                &["chat", "duration_seconds_until_fade_out"],
                number(Id::ChatDuration, 30),
            ),
            (
                &["chat", "filter_level"],
                Json::from(self.text(Id::ChatFilter)),
            ),
            (&["render", "limit_framerate"], flag(Id::LimitFramerate)),
            (&["render", "fps_limit"], number(Id::FpsLimit, 60)),
            (
                &["observer", "stats_font_size"],
                observer_size(Id::ObserverStatsFontSize, 7),
            ),
            (
                &["observer", "notification_font_size"],
                observer_size(Id::ObserverNotificationFontSize, 10),
            ),
            (
                &["observer", "notification_special_power_usage"],
                flag(Id::ObserverPowerUsage),
            ),
            (
                &["observer", "notification_special_power_purchase"],
                flag(Id::ObserverPowerPurchase),
            ),
            (
                &["observer", "notification_milestone"],
                flag(Id::ObserverMilestones),
            ),
            (
                &["social", "notification_friend_comes_online_gameplay"],
                flag(Id::FriendOnlineInGame),
            ),
            (
                &["social", "notification_friend_comes_online_menus"],
                flag(Id::FriendOnlineInMenus),
            ),
            (
                &["social", "notification_friend_goes_offline_gameplay"],
                flag(Id::FriendOfflineInGame),
            ),
            (
                &["social", "notification_friend_goes_offline_menus"],
                flag(Id::FriendOfflineInMenus),
            ),
            (
                &["social", "notification_player_sends_request_gameplay"],
                flag(Id::FriendRequestInGame),
            ),
            (
                &["social", "notification_player_sends_request_menus"],
                flag(Id::FriendRequestInMenus),
            ),
            (
                &["social", "notification_player_accepts_request_gameplay"],
                flag(Id::FriendAcceptedInGame),
            ),
            (
                &["social", "notification_player_accepts_request_menus"],
                flag(Id::FriendAcceptedInMenus),
            ),
        ]
    }

    /// Takes the observer settings from the `observer` section of settings.client.json, where
    /// the new client keeps them. A key that is missing or of another type keeps the value read
    /// from Options.ini, and the page counts the result as loaded.
    fn read_client_observer(&mut self, root: &serde_json::Value) {
        let Some(observer) = root.get("observer") else {
            return;
        };
        for (id, key) in [
            (Id::ObserverStatsFontSize, "stats_font_size"),
            (Id::ObserverNotificationFontSize, "notification_font_size"),
        ] {
            if let Some(size) = observer.get(key).and_then(serde_json::Value::as_f64) {
                self.put_text(id, (size.clamp(0.0, 15.0) as i32).to_string());
            }
        }
        for (id, key) in [
            (Id::ObserverPowerUsage, "notification_special_power_usage"),
            (
                Id::ObserverPowerPurchase,
                "notification_special_power_purchase",
            ),
            (Id::ObserverMilestones, "notification_milestone"),
        ] {
            if let Some(on) = observer.get(key).and_then(serde_json::Value::as_bool) {
                self.put_check(id, on);
            }
        }
        self.loaded = self.current.clone();
    }

    /// Takes `chat.filter_level` from settings.client.json. A missing or unknown level shows
    /// Standard, the level the game uses then.
    fn read_client_chat_filter(&mut self, root: &serde_json::Value) {
        let level = root
            .pointer("/chat/filter_level")
            .and_then(serde_json::Value::as_str)
            .and_then(|level| CHAT_FILTERS.iter().find(|tag| **tag == level))
            .copied()
            .unwrap_or("standard");
        self.put_text(Id::ChatFilter, level.to_owned());
        self.loaded = self.current.clone();
    }

    /// "Apply":`RestoreRequiredDefaults`, then launcher.json, settings.json and Options.ini, each
    /// atomically. Both JSON files are read before anything is written, so an unreadable one
    /// stops the save with nothing changed. On success the page becomes the new baseline.
    pub fn apply(
        &mut self,
        files: &Files,
        network: Option<(i32, bool)>,
    ) -> Result<Applied, ApplyError> {
        self.restore_required_defaults();
        let (width, height) = self.selected_resolution().unwrap_or(self.native);
        let windowed = self.check(Id::Windowed);
        let ini_updates: Vec<_> = self
            .ini_updates((width, height))
            .into_iter()
            .filter(|(key, value)| self.ini_at_load.get(key) != Some(value.as_str()))
            .collect();
        let mut options_ini = IniDocument::read(&files.options_ini).map_err(ApplyError::Ini)?;
        let on_disk = options_ini.values();
        let changed_by_game: Vec<&'static str> = ini_updates
            .iter()
            .filter(|(key, value)| {
                on_disk.get(key) != self.ini_at_load.get(key)
                    && on_disk.get(key) != Some(value.as_str())
            })
            .map(|(key, _)| *key)
            .collect();
        if !changed_by_game
            .iter()
            .all(|key| self.overwrite.contains(key))
        {
            self.overwrite = changed_by_game.clone();
            return Err(ApplyError::ChangedByGame(changed_by_game));
        }

        let mut launcher = LauncherSettingsFile::load_or_create(&files.launcher_json)
            .map_err(ApplyError::Launcher)?;
        // An unreadable legacy file is replaced when the page shows the new client file, as it
        // is when the page staged its defaults. Without the legacy client it is not touched.
        let legacy = if !files.write_settings_json {
            None
        } else if self.needs_replacement {
            Some((GameSettingsFile::default(), None))
        } else {
            match GameSettingsFile::load_or_default(&files.settings_json) {
                Ok(settings) => Some((settings.clone(), Some(settings))),
                Err(_) if files.read_client => Some((GameSettingsFile::default(), None)),
                Err(error) => return Err(ApplyError::Settings(error)),
            }
        };

        launcher.windowed = windowed;
        launcher.resolution_width = width;
        launcher.resolution_height = height;
        launcher
            .save(&files.launcher_json)
            .map_err(ApplyError::Launcher)?;
        if let Some((mut settings, on_disk)) = legacy {
            self.merge_settings(&mut settings, network);
            // Only a change is written: the same values leave the file as it is.
            if on_disk.as_ref() != Some(&settings) || !files.settings_json.exists() {
                settings
                    .save(&files.settings_json)
                    .map_err(ApplyError::Settings)?;
            }
        }
        if !ini_updates.is_empty() {
            options_ini.apply(&ini_updates);
            options_ini
                .write(&files.options_ini)
                .map_err(ApplyError::Ini)?;
            for other in &files.other_options_ini {
                IniDocument::update_file(other, &ini_updates).map_err(ApplyError::Ini)?;
            }
        }
        if let Some(client) = &files.client_json {
            // A damaged file is set aside and a newer one refuses the write, as for the other
            // keys the launcher writes there. Only the keys whose value changed are written.
            client::prepare_for_edit(client).map_err(ApplyError::Client)?;
            let changed = client::changed_values(client, self.client_updates());
            if !changed.is_empty() {
                client::save_values(client, &changed, false).map_err(ApplyError::Client)?;
            }
        }

        self.loaded = self.current.clone();
        self.before_defaults = None;
        self.edited_after_defaults.clear();
        self.needs_replacement = false;
        self.ini_at_load = options_ini.values();
        self.overwrite.clear();
        Ok(Applied {
            windowed,
            width,
            height,
        })
    }
}

/// The shared sections of settings.client.json as settings, or the defaults when it does not
/// exist. Its `plugins` section is left out, because the new client keeps lists there where the
/// legacy file has a string, and the page does not manage it.
fn load_client_settings(path: &std::path::Path) -> Result<GameSettingsFile, SettingsError> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(GameSettingsFile::default());
        }
        Err(error) => return Err(error.into()),
    };
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    let mut root: serde_json::Value = serde_json::from_slice(bytes).map_err(SettingsError::Json)?;
    if let Some(object) = root.as_object_mut() {
        object.remove("plugins");
    }
    GameSettingsFile::parse(&root.to_string())
}

/// Loads the model from the three files. An unreadable settings.json stages defaults and asks
/// for a replacement; an unreadable Options.ini reads as empty. Problems are returned as log
/// lines so callers decide how to report them.
pub fn load_from_files(
    files: &Files,
    launch: Launch,
    display: &DisplayFacts,
) -> (OptionsModel, Vec<String>) {
    let mut problems = Vec::new();
    // The page shows the values of the client that Play starts and writes them to every client.
    let (path, name) = match (&files.client_json, files.read_client) {
        (Some(client), true) => (client, "settings.client.json"),
        _ => (&files.settings_json, "settings.json"),
    };
    let loaded = if files.read_client && files.client_json.is_some() {
        load_client_settings(path)
    } else {
        GameSettingsFile::load_or_default(path)
    };
    let settings = match loaded {
        Ok(mut settings) => {
            // Only the legacy client multiplies `ScrollFactor`, so only its saved ratio is folded.
            // A missing settings.json holds no saved legacy feel, so nothing is folded.
            settings.camera.move_speed_ratio =
                if !files.write_settings_json || !files.settings_json.exists() {
                    ini::LEGACY_MOVE_SPEED_RATIO
                } else if path == &files.settings_json {
                    settings.camera.move_speed_ratio
                } else {
                    GameSettingsFile::load_or_default(&files.settings_json)
                        .map_or(ini::LEGACY_MOVE_SPEED_RATIO, |legacy| {
                            legacy.camera.move_speed_ratio
                        })
                };
            Some(settings)
        }
        Err(error) => {
            problems.push(format!("{name} could not be read: {error}"));
            None
        }
    };
    let ini = match IniDocument::read(&files.options_ini) {
        Ok(document) => document.values(),
        Err(error) => {
            problems.push(format!("Options.ini is unreadable: {error}"));
            IniValues::default()
        }
    };
    let mut model = OptionsModel::load(settings.as_ref(), &ini, launch, display);
    if let Some(root) = files
        .client_json
        .as_ref()
        .and_then(|client| std::fs::read(client).ok())
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
    {
        if files.read_client {
            model.read_client_observer(&root);
        }
        // Only the new client has a chat filter, so the legacy page shows its level too and an
        // apply keeps it.
        model.read_client_chat_filter(&root);
    }
    (model, problems)
}

/// The select entry of a resolution (`1920 x 1080` with a multiplication sign).
pub fn resolution_label(width: i32, height: i32) -> String {
    format!("{width} \u{d7} {height}")
}

/// Builds the Slint `PrefValues` struct from a model. A macro because the struct type is
/// generated separately in the app and in the screenshot example.
#[macro_export]
macro_rules! pref_values {
    ($ty:ident, $model:expr) => {{
        use $crate::settings::options::Id;
        let m: &$crate::settings::options::OptionsModel = $model;
        let t = |id: Id| ::slint::SharedString::from(m.text(id));
        let c = |id: Id| m.check(id);
        let i = |id: Id| i32::try_from(m.choice_index(id)).unwrap_or(0);
        $ty {
            archive_replays: c(Id::ArchiveReplays),
            max_camera_height: t(Id::MaxCameraHeight),
            min_camera_height: t(Id::MinCameraHeight),
            camera_movement: t(Id::CameraMovement),
            cursor_lock_windowed: c(Id::CursorLockWindowed),
            cursor_lock_fullscreen: c(Id::CursorLockFullscreen),
            edge_scroll_windowed: c(Id::EdgeScrollWindowed),
            edge_scroll_fullscreen: c(Id::EdgeScrollFullscreen),
            observer_overlay: c(Id::PlayerObserver),
            observer_income: c(Id::ShowMoneyPerMinute),
            observer_stats_font: t(Id::ObserverStatsFontSize),
            observer_notification_font: t(Id::ObserverNotificationFontSize),
            observer_power_usage: c(Id::ObserverPowerUsage),
            observer_power_purchase: c(Id::ObserverPowerPurchase),
            observer_milestones: c(Id::ObserverMilestones),
            transition_speed: t(Id::TransitionSpeed),
            retaliation: c(Id::Retaliation),
            double_click_guard: c(Id::DoubleClickAttackMove),
            alternate_mouse: c(Id::AlternateMouse),
            right_mouse_scroll: c(Id::RightMouseScroll),
            resolution: i(Id::Resolution),
            windowed: c(Id::Windowed),
            limit_framerate: c(Id::LimitFramerate),
            fps_limit: t(Id::FpsLimit),
            detail_profile: i(Id::DetailProfile),
            anti_aliasing: i(Id::AntiAliasing),
            texture_resolution: i(Id::TextureResolution),
            particle_cap: t(Id::MaxParticleCount),
            shadows_3d: c(Id::ShadowVolumes),
            shadows_2d: c(Id::ShadowDecals),
            cloud_shadows: c(Id::CloudShadows),
            ground_lighting: c(Id::GroundLighting),
            soft_water: c(Id::SoftWaterEdges),
            building_occlusion: c(Id::BuildingOcclusion),
            trees: c(Id::ShowTrees),
            extra_animations: c(Id::ExtraAnimations),
            dynamic_lod: c(Id::DynamicLod),
            heat_effects: c(Id::HeatEffects),
            gamma: t(Id::Gamma),
            font_adjustment: t(Id::ResolutionFontAdjustment),
            jpeg_quality: t(Id::JpegQuality),
            latency_font: t(Id::NetworkLatencyFontSize),
            fps_font: t(Id::RenderFpsFontSize),
            system_time_font: t(Id::SystemTimeFontSize),
            game_time_font: t(Id::GameTimeFontSize),
            player_list_font: t(Id::PlayerInfoFontSize),
            music: t(Id::MusicVolume),
            sfx: t(Id::SfxVolume),
            voice: t(Id::VoiceVolume),
            transaction: t(Id::TransactionVolume),
            chat_duration: t(Id::ChatDuration),
            chat_filter: i(Id::ChatFilter),
            friend_online_game: c(Id::FriendOnlineInGame),
            friend_online_menus: c(Id::FriendOnlineInMenus),
            friend_offline_game: c(Id::FriendOfflineInGame),
            friend_offline_menus: c(Id::FriendOfflineInMenus),
            friend_request_game: c(Id::FriendRequestInGame),
            friend_request_menus: c(Id::FriendRequestInMenus),
            friend_accepted_game: c(Id::FriendAcceptedInGame),
            friend_accepted_menus: c(Id::FriendAcceptedInMenus),
        }
    }};
}

#[cfg(test)]
mod client_tests;
#[cfg(test)]
mod tests;
