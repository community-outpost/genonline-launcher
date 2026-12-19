//! `Options.ini` reader and line-preserving writer.
//!
//! Reading: every line with `=` at index > 0 gives `key = trimmed left`, `value = trimmed right`.
//! Keys are case-insensitive and the last occurrence wins. There are no sections.
//!
//! Writing: lines whose trimmed key is being updated are replaced by `"{key} = {value}"`
//! keeping the line's own spelling of the key, and unknown lines (comments, other keys, blank
//! lines) are untouched, and new keys are appended. The result is joined with CRLF and ends with a
//! CRLF, exactly like the C# `Environment.NewLine` join. Reading accepts CRLF, LF and lone CR.

use crate::platform::fsutil;
use std::{fs, io, path::Path};

/// Splits like `File.ReadAllLines`, where a final line terminator does not produce an extra empty line.
pub fn split_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    let mut pending = false;
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                lines.push(std::mem::take(&mut current));
                pending = false;
            }
            '\n' => {
                lines.push(std::mem::take(&mut current));
                pending = false;
            }
            other => {
                current.push(other);
                pending = true;
            }
        }
    }
    if pending {
        lines.push(current);
    }
    lines
}

fn split_key_value(line: &str) -> Option<(&str, &str)> {
    let index = line.find('=')?;
    if index == 0 {
        return None;
    }
    let key = line[..index].trim();
    (!key.is_empty()).then(|| (key, line[index + 1..].trim()))
}

/// Case-insensitive key/value view of an INI file (last occurrence wins).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IniValues {
    entries: Vec<(String, String)>,
}

impl IniValues {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }

    fn insert(&mut self, key: &str, value: &str) {
        match self
            .entries
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
        {
            Some(entry) => entry.1 = value.to_owned(),
            None => self.entries.push((key.to_owned(), value.to_owned())),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Every key with its value, in the order the keys first appear.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// Reads `yes` or `true` case-insensitively as true, and any other value as false.
    pub fn get_bool(&self, key: &str, default: bool) -> bool {
        self.get(key).map_or(default, |v| {
            v.eq_ignore_ascii_case("yes") || v.eq_ignore_ascii_case("true")
        })
    }

    /// Reads an invariant-culture integer clamped to `min..=max`, and a missing or unparsable value gives the default.
    pub fn get_int(&self, key: &str, default: i64, min: i64, max: i64) -> i64 {
        self.get(key)
            .and_then(parse_int)
            .map_or(default, |v| v.clamp(min, max))
    }

    /// Reads an invariant-culture double clamped to the range, where non-finite values count as missing.
    pub fn get_double(&self, key: &str, default: f64, min: f64, max: f64) -> f64 {
        self.get(key)
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .map_or(default, |v| v.clamp(min, max))
    }

    pub fn get_str<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.get(key).unwrap_or(default)
    }

    /// Reads `Resolution = "W H"`, where both parts must be positive integers.
    pub fn resolution(&self) -> Option<(i32, i32)> {
        parse_resolution(self.get("Resolution")?)
    }
}

/// `int.TryParse(NumberStyles.Integer)`: optional surrounding whitespace and a leading sign.
fn parse_int(value: &str) -> Option<i64> {
    value.trim().parse::<i32>().ok().map(i64::from)
}

/// Splits on spaces, and needs at least two parts that parse as positive integers.
pub fn parse_resolution(value: &str) -> Option<(i32, i32)> {
    let mut parts = value.split(' ').filter(|p| !p.is_empty());
    let width = parts.next()?.parse::<i32>().ok()?;
    let height = parts.next()?.parse::<i32>().ok()?;
    (width > 0 && height > 0).then_some((width, height))
}

/// An `Options.ini` held as its lines, so unknown content survives a write.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IniDocument {
    lines: Vec<String>,
}

impl IniDocument {
    pub fn parse(text: &str) -> Self {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        Self {
            lines: split_lines(text),
        }
    }

    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    pub fn values(&self) -> IniValues {
        let mut values = IniValues::default();
        for line in &self.lines {
            if let Some((key, value)) = split_key_value(line) {
                values.insert(key, value);
            }
        }
        values
    }

    /// Applies `updates` (`WriteIniValues`). Later duplicates in `updates` win.
    pub fn apply(&mut self, updates: &[(&str, String)]) {
        let mut wanted: Vec<(&str, &str)> = Vec::new();
        for (key, value) in updates {
            match wanted.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
                Some(entry) => entry.1 = value,
                None => wanted.push((key, value)),
            }
        }
        let mut written = vec![false; wanted.len()];
        for line in &mut self.lines {
            let Some((key, _)) = split_key_value(line) else {
                continue;
            };
            if let Some(index) = wanted.iter().position(|(k, _)| k.eq_ignore_ascii_case(key)) {
                *line = format!("{key} = {}", wanted[index].1);
                written[index] = true;
            }
        }
        for (index, (key, value)) in wanted.iter().enumerate() {
            if !written[index] {
                self.lines.push(format!("{key} = {value}"));
            }
        }
    }

    /// Removes every line that sets one of `keys` and returns whether any line went.
    pub fn remove(&mut self, keys: &[&str]) -> bool {
        let before = self.lines.len();
        self.lines.retain(|line| {
            split_key_value(line)
                .is_none_or(|(key, _)| !keys.iter().any(|k| k.eq_ignore_ascii_case(key)))
        });
        self.lines.len() != before
    }

    /// CRLF-joined text with a trailing CRLF (an empty document renders as a single CRLF, as
    /// `string.Join(...) + Environment.NewLine` does).
    pub fn render(&self) -> String {
        format!("{}\r\n", self.lines.join("\r\n"))
    }

    /// A missing file is an empty document.
    pub fn read(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(bytes) => Ok(Self::parse(&String::from_utf8_lossy(&bytes))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    /// Atomic write, UTF-8 without BOM.
    pub fn write(&self, path: &Path) -> io::Result<()> {
        fsutil::atomic_write(path, self.render().as_bytes())
    }

    pub fn update_file(path: &Path, updates: &[(&str, String)]) -> io::Result<()> {
        let mut document = Self::read(path)?;
        document.apply(updates);
        document.write(path)
    }
}

/// `yes` / `no`, the form the game and the previous launcher write.
pub fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

/// How an Options.ini value is read and clamped.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Bool(bool),
    Int {
        default: i64,
        min: i64,
        max: i64,
    },
    Double {
        default: f64,
        min: f64,
        max: f64,
    },
    Text(&'static str),
    /// `"W H"`.
    Resolution,
}

#[derive(Clone, Copy, Debug)]
pub struct Setting {
    pub key: &'static str,
    pub kind: Kind,
}

const fn b(key: &'static str, default: bool) -> Setting {
    Setting {
        key,
        kind: Kind::Bool(default),
    }
}

const fn i(key: &'static str, default: i64, min: i64, max: i64) -> Setting {
    Setting {
        key,
        kind: Kind::Int { default, min, max },
    }
}

const INT_MAX: i64 = i32::MAX as i64;

/// The lowest `ScrollFactor` the launcher writes, the lower end of the retail slider.
pub const SCROLL_FACTOR_MIN: i64 = 10;
/// The highest typed `ScrollFactor`, while the slider stops at 500 like the in-game slider.
pub const SCROLL_FACTOR_MAX: i64 = 1000;
/// The `camera.move_speed_ratio` the launcher writes, which matches the legacy scroll speed to the new client at the same `ScrollFactor`.
pub const LEGACY_MOVE_SPEED_RATIO: f32 = 1.6;

/// The particle cap of the game's High detail level, read when Options.ini has no value.
pub const DEFAULT_PARTICLE_CAP: i64 = 3000;

/// The Options.ini settings table: read defaults and ranges.
pub const SETTINGS: &[Setting] = &[
    Setting {
        key: "Resolution",
        kind: Kind::Resolution,
    },
    i("ScrollFactor", 50, SCROLL_FACTOR_MIN, SCROLL_FACTOR_MAX),
    Setting {
        key: "GameWindowTransitionSpeedMultiplier",
        kind: Kind::Double {
            default: 2.5,
            min: 1.0,
            max: 1000.0,
        },
    },
    b("ScreenEdgeScrollEnabledInFullscreenApp", true),
    b("ScreenEdgeScrollEnabledInWindowedApp", false),
    b("CursorCaptureEnabledInFullscreenGame", true),
    b("CursorCaptureEnabledInWindowedGame", true),
    b("Retaliation", true),
    b("UseDoubleClickAttackMove", false),
    b("UseAlternateMouse", false),
    b("UseRightMouseScrollWithAlternateMouse", true),
    b("ArchiveReplays", false),
    i("AntiAliasing", 0, 0, 8),
    Setting {
        key: "StaticGameLOD",
        kind: Kind::Text("Custom"),
    },
    i("TextureReduction", 0, 0, 2),
    i("MaxParticleCount", DEFAULT_PARTICLE_CAP, 100, INT_MAX),
    b("UseShadowVolumes", false),
    b("UseShadowDecals", true),
    b("UseCloudMap", true),
    b("UseLightMap", true),
    b("ShowSoftWaterEdge", true),
    b("BuildingOcclusion", true),
    b("ShowTrees", true),
    b("ExtraAnimations", true),
    b("DynamicLOD", true),
    b("HeatEffects", false),
    i("MusicVolume", 55, 0, 100),
    i("SFXVolume", 72, 0, 100),
    i("SFX3DVolume", 80, 0, 100),
    i("VoiceVolume", 70, 0, 100),
    i("MoneyTransactionVolume", 0, 0, 100),
    i("Gamma", 50, 0, 100),
    i("ResolutionFontAdjustment", -100, -100, 300),
    i("JpegQuality", 80, 50, 95),
    i("NetworkLatencyFontSize", 8, 0, 64),
    i("RenderFpsFontSize", 8, 0, 64),
    i("SystemTimeFontSize", 8, 0, 64),
    i("GameTimeFontSize", 8, 0, 64),
    i("PlayerInfoListFontSize", 8, 0, 64),
    b("PlayerObserverEnabled", true),
    b("ShowMoneyPerMinute", false),
    i("ObserverStatsFontSize", 7, 0, 15),
    i("ObserverNotificationFontSize", 10, 0, 15),
    b("ObserverNotificationSpecialPowerUsage", true),
    b("ObserverNotificationSpecialPowerPurchase", true),
    b("ObserverNotificationMilestone", true),
];

impl Setting {
    pub fn read(&self, values: &IniValues) -> String {
        match self.kind {
            Kind::Bool(default) => yes_no(values.get_bool(self.key, default)).to_owned(),
            Kind::Int { default, min, max } => {
                values.get_int(self.key, default, min, max).to_string()
            }
            Kind::Double { default, min, max } => {
                format_double(values.get_double(self.key, default, min, max))
            }
            Kind::Text(default) => values.get_str(self.key, default).to_owned(),
            Kind::Resolution => values
                .resolution()
                .map_or_else(String::new, |(w, h)| format!("{w} {h}")),
        }
    }
}

/// `ToString("0.###", InvariantCulture)`.
pub fn format_double(value: f64) -> String {
    let text = format!("{value:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        "0".to_owned()
    } else {
        text.to_owned()
    }
}

pub fn normalize_anti_aliasing(value: i64) -> i64 {
    match value {
        8.. => 8,
        4..=7 => 4,
        2..=3 => 2,
        _ => 0,
    }
}

/// The Options page's camera movement value, `clamp(round(clamp(move_speed_ratio, 0.05, 25) * ScrollFactor / 1.6), 10, 1000)`, which keeps the legacy feel at [`LEGACY_MOVE_SPEED_RATIO`].
pub fn effective_camera_movement(move_speed_ratio: f32, scroll_factor: i64) -> i64 {
    // C# clamps the `float` (0.05f, 25f) and only then widens it to `double`.
    let ratio = f64::from(move_speed_ratio.clamp(0.05, 25.0));
    // `Math.Round` rounds half to even, and the divisor is the decimal 1.6 because the widened
    // `f32` constant would move an exact half such as 87.5 below it.
    let rounded = round_half_even(ratio * scroll_factor as f64 / 1.6);
    (rounded as i64).clamp(SCROLL_FACTOR_MIN, SCROLL_FACTOR_MAX)
}

/// The Options page's single "sound effects" slider, `max(SFXVolume, SFX3DVolume)` with the read defaults 72 and 80.
pub fn effective_sfx_volume(values: &IniValues) -> i64 {
    values
        .get_int("SFXVolume", 72, 0, 100)
        .max(values.get_int("SFX3DVolume", 80, 0, 100))
}

/// Saving the slider: `SFX3DVolume = v`, `SFXVolume = round(v * 0.9, AwayFromZero)`.
pub fn sfx_volumes_for_save(value: i64) -> (i64, i64) {
    (value, (value as f64 * 0.9).round() as i64)
}

fn round_half_even(value: f64) -> f64 {
    let floor = value.floor();
    let diff = value - floor;
    if (diff - 0.5).abs() < f64::EPSILON {
        if floor % 2.0 == 0.0 {
            floor
        } else {
            floor + 1.0
        }
    } else {
        value.round()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CRLF_FIXTURE: &str = "; Generals options\r\nResolution = 1920 1080\r\nMusicVolume=55\r\n\r\n  scrollfactor = 70  \r\nunknown line without equals\r\nCustomKey = keep me\r\nAntiAliasing = 4";
    const LF_FIXTURE: &str = "; Generals options\nResolution = 1920 1080\nMusicVolume=55\n\n  scrollfactor = 70  \nunknown line without equals\nCustomKey = keep me\nAntiAliasing = 4\n";

    #[test]
    fn split_lines_matches_read_all_lines() {
        assert_eq!(split_lines(""), Vec::<String>::new());
        assert_eq!(split_lines("a\r\nb\nc\rd"), ["a", "b", "c", "d"]);
        assert_eq!(split_lines("a\n"), ["a"]);
        assert_eq!(split_lines("a\n\n"), ["a", ""]);
        assert_eq!(split_lines("\n"), [""]);
        assert_eq!(split_lines("a\r\n\r\nb"), ["a", "", "b"]);
    }

    #[test]
    fn values_are_case_insensitive_trimmed_and_last_wins() {
        let doc = IniDocument::parse("Gamma = 10\r\n gamma =  20 \r\n=bad\r\n  = bad2\r\nx\r\n");
        let v = doc.values();
        assert_eq!(v.get("GAMMA"), Some("20"));
        assert_eq!(v.len(), 1);
        assert_eq!(v.get("x"), None);
    }

    #[test]
    fn values_read_identically_from_crlf_and_lf() {
        let crlf = IniDocument::parse(CRLF_FIXTURE).values();
        let lf = IniDocument::parse(LF_FIXTURE).values();
        assert_eq!(crlf, lf);
        assert_eq!(crlf.get("ScrollFactor"), Some("70"));
        assert_eq!(crlf.resolution(), Some((1920, 1080)));
        assert_eq!(crlf.get_int("AntiAliasing", 0, 0, 8), 4);
    }

    #[test]
    fn bom_is_ignored_on_read() {
        let doc = IniDocument::parse("\u{feff}Resolution = 800 600");
        assert_eq!(doc.values().resolution(), Some((800, 600)));
    }

    #[test]
    fn apply_preserves_unknown_lines_key_casing_and_order() {
        for fixture in [CRLF_FIXTURE, LF_FIXTURE] {
            let mut doc = IniDocument::parse(fixture);
            doc.apply(&[
                ("ScrollFactor", "90".into()),
                ("MUSICVOLUME", "10".into()),
                ("NewKey", "yes".into()),
            ]);
            assert_eq!(
                doc.render(),
                "; Generals options\r\nResolution = 1920 1080\r\nMusicVolume = 10\r\n\r\nscrollfactor = 90\r\nunknown line without equals\r\nCustomKey = keep me\r\nAntiAliasing = 4\r\nNewKey = yes\r\n"
            );
        }
    }

    #[test]
    fn apply_replaces_every_occurrence_and_dedupes_updates() {
        let mut doc = IniDocument::parse("A=1\nB=2\na=3\n");
        doc.apply(&[("A", "x".into()), ("a", "y".into()), ("C", "z".into())]);
        assert_eq!(doc.render(), "A = y\r\nB=2\r\na = y\r\nC = z\r\n");
    }

    #[test]
    fn untouched_content_is_byte_identical_after_apply_with_no_matches() {
        let mut doc = IniDocument::parse(LF_FIXTURE);
        doc.apply(&[]);
        assert_eq!(doc.render(), LF_FIXTURE.replace('\n', "\r\n"));
        assert_eq!(IniDocument::parse(&doc.render()), doc);
    }

    #[test]
    fn empty_document_renders_a_single_newline_and_appends() {
        let mut doc = IniDocument::default();
        assert_eq!(doc.render(), "\r\n");
        doc.apply(&[("Resolution", "640 480".into())]);
        assert_eq!(doc.render(), "Resolution = 640 480\r\n");
    }

    #[test]
    fn file_round_trip_is_atomic_utf8_without_bom() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Options.ini");
        assert!(IniDocument::read(&path).unwrap().lines().is_empty());
        std::fs::write(&path, "\u{feff}Name = Zoë\r\nGamma = 1\r\n").unwrap();
        IniDocument::update_file(&path, &[("Gamma", "75".into())]).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(!bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            "Name = Zoë\r\nGamma = 75\r\n"
        );
    }

    #[test]
    fn typed_getters_clamp_and_default() {
        let v = IniDocument::parse(
            "A=yes\nB=TRUE\nC=1\nI=500\nJ=abc\nK= -5 \nD=2.75\nE=nan\nF=99999999999999",
        )
        .values();
        assert!(v.get_bool("A", false) && v.get_bool("B", false));
        assert!(!v.get_bool("C", true), "only yes/true are true");
        assert!(v.get_bool("missing", true));
        assert_eq!(v.get_int("I", 0, 0, 100), 100);
        assert_eq!(v.get_int("J", 7, 0, 100), 7);
        assert_eq!(v.get_int("K", 0, -100, 100), -5);
        assert_eq!(
            v.get_int("F", 0, 0, 100),
            0,
            "overflowing int.TryParse falls back to the default"
        );
        assert_eq!(v.get_double("D", 1.0, 1.0, 5.0), 2.75);
        assert_eq!(v.get_double("D", 1.0, 1.0, 2.0), 2.0);
        assert_eq!(v.get_double("E", 1.5, 0.0, 9.0), 1.5);
        assert_eq!(v.get_str("missing", "Custom"), "Custom");
    }

    #[test]
    fn resolution_parsing_requires_two_positive_integers() {
        assert_eq!(parse_resolution("1920 1080"), Some((1920, 1080)));
        assert_eq!(parse_resolution("  1280   720  "), Some((1280, 720)));
        assert_eq!(parse_resolution("1920"), None);
        assert_eq!(parse_resolution("0 1080"), None);
        assert_eq!(parse_resolution("a b"), None);
        assert_eq!(parse_resolution("1920 1080 60"), Some((1920, 1080)));
    }

    #[test]
    fn last_resolution_line_wins() {
        let v = IniDocument::parse("Resolution = 800 600\nresolution = 1024 768\n").values();
        assert_eq!(v.resolution(), Some((1024, 768)));
    }

    #[test]
    fn settings_table_defaults_for_an_empty_file() {
        let empty = IniValues::default();
        let read = |key: &str| {
            SETTINGS
                .iter()
                .find(|s| s.key == key)
                .unwrap_or_else(|| panic!("{key}"))
                .read(&empty)
        };
        assert_eq!(SETTINGS.len(), 46);
        assert_eq!(read("ScrollFactor"), "50");
        assert_eq!(read("GameWindowTransitionSpeedMultiplier"), "2.5");
        assert_eq!(read("ScreenEdgeScrollEnabledInFullscreenApp"), "yes");
        assert_eq!(read("ScreenEdgeScrollEnabledInWindowedApp"), "no");
        assert_eq!(read("StaticGameLOD"), "Custom");
        assert_eq!(read("MaxParticleCount"), "3000");
        assert_eq!(read("MusicVolume"), "55");
        assert_eq!(read("SFXVolume"), "72");
        assert_eq!(read("SFX3DVolume"), "80");
        assert_eq!(read("VoiceVolume"), "70");
        assert_eq!(read("ResolutionFontAdjustment"), "-100");
        assert_eq!(read("JpegQuality"), "80");
        assert_eq!(read("ObserverStatsFontSize"), "7");
        assert_eq!(read("ObserverNotificationFontSize"), "10");
        assert_eq!(read("Resolution"), "");
        let mut keys: Vec<_> = SETTINGS.iter().map(|s| s.key.to_lowercase()).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), SETTINGS.len(), "keys are unique");
    }

    #[test]
    fn settings_table_clamps_to_the_documented_ranges() {
        let v = IniDocument::parse(
            "JpegQuality=10\nMusicVolume=500\nResolutionFontAdjustment=-500\nObserverStatsFontSize=99\nGameWindowTransitionSpeedMultiplier=0.2\nScrollFactor=0",
        )
        .values();
        let read = |key: &str| SETTINGS.iter().find(|s| s.key == key).unwrap().read(&v);
        assert_eq!(read("JpegQuality"), "50");
        assert_eq!(read("MusicVolume"), "100");
        assert_eq!(read("ResolutionFontAdjustment"), "-100");
        assert_eq!(read("ObserverStatsFontSize"), "15");
        assert_eq!(read("GameWindowTransitionSpeedMultiplier"), "1");
        assert_eq!(read("ScrollFactor"), "10");
    }

    #[test]
    fn double_format_matches_zero_point_hash_hash_hash() {
        assert_eq!(format_double(2.5), "2.5");
        assert_eq!(format_double(3.0), "3");
        assert_eq!(format_double(1.23456), "1.235");
        assert_eq!(format_double(0.0004), "0");
    }

    #[test]
    fn anti_aliasing_normalisation() {
        let got: Vec<_> = [0, 1, 2, 3, 4, 7, 8, 9]
            .map(normalize_anti_aliasing)
            .to_vec();
        assert_eq!(got, [0, 0, 2, 2, 4, 4, 8, 8]);
    }

    #[test]
    fn camera_movement_and_sfx_quirks() {
        assert_eq!(effective_camera_movement(1.0, 50), 31, "50 / 1.6 is 31.25");
        assert_eq!(
            effective_camera_movement(1.6, 50),
            50,
            "the written ratio keeps the value"
        );
        assert_eq!(
            effective_camera_movement(2.0, 70),
            88,
            "87.5 rounds to the even 88"
        );
        assert_eq!(
            effective_camera_movement(100.0, 70),
            1000,
            "ratio clamps to 25, the result to 1000"
        );
        assert_eq!(
            effective_camera_movement(0.01, 50),
            10,
            "ratio clamps to 0.05, the result to 10"
        );
        assert_eq!(
            effective_camera_movement(1.0, 52),
            32,
            "32.5 rounds to the even 32"
        );
        let v = IniDocument::parse("SFXVolume=90\nSFX3DVolume=60").values();
        assert_eq!(effective_sfx_volume(&v), 90);
        assert_eq!(effective_sfx_volume(&IniValues::default()), 80);
        assert_eq!(sfx_volumes_for_save(80), (80, 72));
        assert_eq!(
            sfx_volumes_for_save(55),
            (55, 50),
            "49.5 rounds away from zero"
        );
    }
}
