//! Profiles (PATCH_FORMAT 9.2): one file per profile, `profiles\<id>.json` under
//! `%LOCALAPPDATA%\GeneralsOnline\`, read by the client through `-packs` (6.8). The launcher owns
//! these files; the client reads `schema_version`, `game` and `packs` and ignores every other
//! key. Unknown keys are kept on save, at the top level and in each pack entry.
//!
//! Every function takes the profiles directory as a parameter (`AppPaths::profiles()`).

use crate::detect::Game;
use crate::settings::json::{self, LauncherSettingsFile, SettingsError};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
};

/// The profile file format this launcher writes.
pub const SCHEMA_VERSION: u32 = 1;
/// The built-in profiles' names (9.2).
pub const OFFICIAL_NAME: &str = "Generals Online (official)";
pub const STAGE_NAME: &str = "Stage";
/// The channels the built-in profiles use (S1 machine names).
pub const OFFICIAL_CHANNEL: &str = "live";
pub const STAGE_CHANNEL: &str = "stage";

/// The `game` value of a profile and of `launcher.json` `active_profile` (the Sentry game tag).
pub fn game_tag(game: Game) -> &'static str {
    match game {
        Game::ZeroHour => "generalsmd",
        Game::Generals => "generals",
    }
}

fn game_from_tag(tag: &str) -> Option<Game> {
    match tag {
        "generalsmd" => Some(Game::ZeroHour),
        "generals" => Some(Game::Generals),
        _ => None,
    }
}

mod game_serde {
    use super::*;

    pub fn serialize<S: Serializer>(game: &Game, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(game_tag(*game))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Game, D::Error> {
        let tag = String::deserialize(deserializer)?;
        game_from_tag(&tag)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown game \"{tag}\"")))
    }
}

/// The stack tier of a pack (9.2): retail, then these, lowest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    CommunityPatch,
    GeneralsOnline,
    User,
}

/// One entry of a profile's `packs`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProfilePack {
    /// The pack's component name without `pack/` (5.2); a user pack's carries its source id.
    pub id: String,
    /// The absolute path of the release folder `current.json` points to.
    pub folder: String,
    pub tier: Tier,
    #[serde(default)]
    pub order: u32,
    #[serde(default = "enabled_default")]
    pub enabled: bool,
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn enabled_default() -> bool {
    true
}

/// A profile file, `profiles\<id>.json`. The id is the file name, not a key of the file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub schema_version: u32,
    #[serde(with = "game_serde")]
    pub game: Game,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub builtin: bool,
    pub packs: Vec<ProfilePack>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// An installed official pack: its name, the release folder its `current.json` points to, and
/// its tier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledPack {
    pub name: String,
    pub folder: PathBuf,
    pub tier: Tier,
}

/// The two built-in profiles of each game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Builtin {
    /// "Generals Online (official)", channel `live`.
    Official,
    /// "Stage", channel `stage`.
    Stage,
}

impl Builtin {
    /// The stable id, for example `official-generalsmd` or `stage-generals`.
    pub fn id(self, game: Game) -> String {
        let prefix = match self {
            Builtin::Official => "official",
            Builtin::Stage => "stage",
        };
        format!("{prefix}-{}", game_tag(game))
    }

    pub fn name(self) -> &'static str {
        match self {
            Builtin::Official => OFFICIAL_NAME,
            Builtin::Stage => STAGE_NAME,
        }
    }

    pub fn channel(self) -> &'static str {
        match self {
            Builtin::Official => OFFICIAL_CHANNEL,
            Builtin::Stage => STAGE_CHANNEL,
        }
    }
}

#[derive(Debug)]
pub enum ProfileError {
    Io(io::Error),
    Json(serde_json::Error),
    /// A pack folder the client would refuse: not absolute, a `.` or `..` part, or not UTF-8.
    InvalidFolder(String),
    /// A profile id that is not a plain file name (`[A-Za-z0-9._-]`, not starting with `.`).
    InvalidId(String),
    /// A per-pack override names a pack the profile does not hold.
    UnknownPack(String),
    /// The profile file named by the id does not exist.
    NotFound(String),
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProfileError::Io(e) => write!(f, "profile I/O: {e}"),
            ProfileError::Json(e) => write!(f, "profile JSON: {e}"),
            ProfileError::InvalidFolder(folder) => write!(
                f,
                "pack folder \"{folder}\" must be absolute with no \".\" or \"..\" part"
            ),
            ProfileError::InvalidId(id) => write!(f, "invalid profile id \"{id}\""),
            ProfileError::UnknownPack(id) => write!(f, "the profile has no pack \"{id}\""),
            ProfileError::NotFound(id) => write!(f, "no profile \"{id}\""),
        }
    }
}

impl std::error::Error for ProfileError {}

impl From<io::Error> for ProfileError {
    fn from(value: io::Error) -> Self {
        ProfileError::Io(value)
    }
}

impl From<serde_json::Error> for ProfileError {
    fn from(value: serde_json::Error) -> Self {
        ProfileError::Json(value)
    }
}

impl From<SettingsError> for ProfileError {
    fn from(value: SettingsError) -> Self {
        match value {
            SettingsError::Io(e) => ProfileError::Io(e),
            SettingsError::Json(e) => ProfileError::Json(e),
        }
    }
}

/// `profiles\<id>.json`; the id must be a plain file name.
pub fn profile_path(dir: &Path, id: &str) -> Result<PathBuf, ProfileError> {
    let valid = !id.is_empty()
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if !valid {
        return Err(ProfileError::InvalidId(id.to_owned()));
    }
    Ok(dir.join(format!("{id}.json")))
}

/// Reads `profiles\<id>.json`; `Ok(None)` when it does not exist.
pub fn load(dir: &Path, id: &str) -> Result<Option<Profile>, ProfileError> {
    let path = profile_path(dir, id)?;
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    Ok(Some(serde_json::from_slice(bytes)?))
}

/// Writes `profiles\<id>.json` atomically, after checking every pack folder.
pub fn save(dir: &Path, id: &str, profile: &Profile) -> Result<(), ProfileError> {
    let path = profile_path(dir, id)?;
    for pack in &profile.packs {
        check_folder(&pack.folder)?;
    }
    json::save_pretty(&path, profile)?;
    Ok(())
}

/// The profiles read by [`list`] (id and profile, sorted by id) and the files it could not read.
pub type Listing = (Vec<(String, Profile)>, Vec<PathBuf>);

/// Every profile in the directory, by id, sorted by id; files that cannot be read are listed in
/// the second vector and otherwise skipped.
pub fn list(dir: &Path) -> Result<Listing, ProfileError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), Vec::new())),
        Err(e) => return Err(e.into()),
    };
    let mut profiles = Vec::new();
    let mut unreadable = Vec::new();
    for entry in entries {
        let path = entry?.path();
        let is_json = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
        if !is_json || !path.is_file() {
            continue;
        }
        let Some(id) = path.file_stem().and_then(|s| s.to_str()).map(str::to_owned) else {
            unreadable.push(path);
            continue;
        };
        match load(dir, &id) {
            Ok(Some(profile)) => profiles.push((id, profile)),
            _ => unreadable.push(path),
        }
    }
    profiles.sort_by(|a, b| a.0.cmp(&b.0));
    Ok((profiles, unreadable))
}

/// Writes or refreshes one built-in profile of `game` from the installed official packs: name,
/// channel and `builtin` are set, and `packs` is replaced by `packs` in stack order, every pack
/// enabled. Unknown keys of an existing file are kept. A pack folder the client would refuse is
/// an error and nothing is written.
pub fn write_builtin(
    dir: &Path,
    game: Game,
    builtin: Builtin,
    packs: &[InstalledPack],
) -> Result<Profile, ProfileError> {
    let entries = builtin_packs(packs)?;
    let id = builtin.id(game);
    // A built-in cannot be edited; only its unknown keys are carried over. One that cannot be
    // read is written afresh.
    let extra = load(dir, &id)
        .ok()
        .flatten()
        .map(|old| old.extra)
        .unwrap_or_default();
    let profile = Profile {
        schema_version: SCHEMA_VERSION,
        game,
        name: builtin.name().to_owned(),
        channel: builtin.channel().to_owned(),
        builtin: true,
        packs: entries,
        extra,
    };
    save(dir, &id, &profile)?;
    Ok(profile)
}

/// [`write_builtin`] for both built-in profiles of `game`. The folders are all checked first,
/// so a refused folder writes neither.
pub fn write_builtins(dir: &Path, game: Game, packs: &[InstalledPack]) -> Result<(), ProfileError> {
    builtin_packs(packs)?;
    for builtin in [Builtin::Official, Builtin::Stage] {
        write_builtin(dir, game, builtin, packs)?;
    }
    Ok(())
}

/// 6.4 step 4: points every profile's entry for pack `pack_id` (built-in and player profiles) at
/// `folder`, the pack's new current release folder. Returns the ids of the profiles rewritten;
/// other packs and profiles that do not hold the pack are untouched, and files that cannot be
/// read are skipped.
pub fn rewrite_pack_folder(
    dir: &Path,
    pack_id: &str,
    folder: &Path,
) -> Result<Vec<String>, ProfileError> {
    let folder = folder_text(folder)?;
    let (profiles, _unreadable) = list(dir)?;
    let mut changed = Vec::new();
    for (id, mut profile) in profiles {
        let mut touched = false;
        for pack in profile.packs.iter_mut().filter(|p| p.id == pack_id) {
            if pack.folder != folder {
                pack.folder = folder.clone();
                touched = true;
            }
        }
        if touched {
            save(dir, &id, &profile)?;
            changed.push(id);
        }
    }
    Ok(changed)
}

/// Writes a player profile (`builtin: false`) named `name`, a copy of profile `source_id` with
/// each `(pack id, enabled)` of `enabled` applied. Its id is `player-<game>-<n>`, the lowest
/// `n` from 1 that no file uses. Returns the new id and profile.
pub fn duplicate(
    dir: &Path,
    source_id: &str,
    name: &str,
    enabled: &[(&str, bool)],
) -> Result<(String, Profile), ProfileError> {
    let mut profile =
        load(dir, source_id)?.ok_or_else(|| ProfileError::NotFound(source_id.to_owned()))?;
    for (pack_id, on) in enabled {
        let mut found = false;
        for pack in profile.packs.iter_mut().filter(|p| p.id == *pack_id) {
            pack.enabled = *on;
            found = true;
        }
        if !found {
            return Err(ProfileError::UnknownPack((*pack_id).to_owned()));
        }
    }
    profile.builtin = false;
    profile.name = name.to_owned();
    let tag = game_tag(profile.game);
    let mut n = 1u32;
    let id = loop {
        let id = format!("player-{tag}-{n}");
        if !profile_path(dir, &id)?.exists() {
            break id;
        }
        n += 1;
    };
    save(dir, &id, &profile)?;
    Ok((id, profile))
}

/// The id of `game`'s active profile: `launcher.json` `active_profile`, or the official
/// built-in profile when it has no entry.
pub fn active_profile_id(settings: &LauncherSettingsFile, game: Game) -> String {
    settings
        .active_profile(game_tag(game))
        .map(str::to_owned)
        .unwrap_or_else(|| Builtin::Official.id(game))
}

/// The text of an absolute pack folder the client accepts (9.2), else an error.
fn folder_text(folder: &Path) -> Result<String, ProfileError> {
    let text = folder
        .to_str()
        .ok_or_else(|| ProfileError::InvalidFolder(folder.to_string_lossy().into_owned()))?;
    check_folder(text)?;
    Ok(text.to_owned())
}

/// The client refuses a `folder` that is missing, relative, or has a `.` or `..` part.
fn check_folder(folder: &str) -> Result<(), ProfileError> {
    let dot_part = folder
        .split(['/', '\\'])
        .any(|part| part == "." || part == "..");
    if folder.is_empty() || !Path::new(folder).is_absolute() || dot_part {
        return Err(ProfileError::InvalidFolder(folder.to_owned()));
    }
    Ok(())
}

/// The `packs` of a built-in profile: every pack enabled, `order` its position within its tier,
/// `exclude` empty (official packs exclude nothing; a `community_patch` pack never may).
fn builtin_packs(packs: &[InstalledPack]) -> Result<Vec<ProfilePack>, ProfileError> {
    let mut entries = Vec::with_capacity(packs.len());
    for pack in packs {
        let order = entries
            .iter()
            .filter(|e: &&ProfilePack| e.tier == pack.tier)
            .count() as u32;
        entries.push(ProfilePack {
            id: pack.name.clone(),
            folder: folder_text(&pack.folder)?,
            tier: pack.tier,
            order,
            enabled: true,
            exclude: Vec::new(),
            extra: Map::new(),
        });
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packs(root: &Path) -> Vec<InstalledPack> {
        vec![
            InstalledPack {
                name: "community_patch".into(),
                folder: root.join("packs").join("community_patch").join("1.0.2"),
                tier: Tier::CommunityPatch,
            },
            InstalledPack {
                name: "generals_online".into(),
                folder: root.join("packs").join("generals_online").join("250103"),
                tier: Tier::GeneralsOnline,
            },
        ]
    }

    fn read_value(path: &Path) -> Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn builtins_are_written_in_the_9_2_format() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("profiles");
        let packs = packs(root.path());
        write_builtins(&dir, Game::ZeroHour, &packs).unwrap();
        let folder = |i: usize| packs[i].folder.to_str().unwrap().to_owned();
        let official = read_value(&dir.join("official-generalsmd.json"));
        assert_eq!(
            official,
            serde_json::json!({
                "schema_version": 1,
                "game": "generalsmd",
                "name": "Generals Online (official)",
                "channel": "live",
                "builtin": true,
                "packs": [
                    { "id": "community_patch", "folder": folder(0), "tier": "community_patch",
                      "order": 0, "enabled": true, "exclude": [] },
                    { "id": "generals_online", "folder": folder(1), "tier": "generals_online",
                      "order": 0, "enabled": true, "exclude": [] }
                ]
            })
        );
        let stage = read_value(&dir.join("stage-generalsmd.json"));
        assert_eq!(stage["name"], "Stage");
        assert_eq!(stage["channel"], "stage");
        assert_eq!(stage["builtin"], true);
        assert_eq!(stage["packs"], official["packs"]);
        // Per game: Generals gets its own ids and `game`.
        write_builtins(&dir, Game::Generals, &[]).unwrap();
        let generals = read_value(&dir.join("official-generals.json"));
        assert_eq!(generals["game"], "generals");
        assert_eq!(generals["packs"], serde_json::json!([]));
        assert_eq!(Builtin::Official.id(Game::ZeroHour), "official-generalsmd");
        assert_eq!(Builtin::Stage.id(Game::Generals), "stage-generals");
        // The file reads back as the same profile.
        let loaded = load(&dir, "official-generalsmd").unwrap().unwrap();
        assert!(loaded.builtin);
        assert_eq!(loaded.packs.len(), 2);
        assert_eq!(loaded.packs[0].tier, Tier::CommunityPatch);
    }

    #[test]
    fn a_relative_or_dot_dot_folder_is_refused_and_nothing_is_written() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("profiles");
        let good = packs(root.path());
        let bad_folders = [
            PathBuf::from("packs").join("community_patch").join("1.0.2"),
            root.path().join("packs").join("..").join("x"),
            root.path().join("packs").join(".").join("x"),
        ];
        for bad in bad_folders {
            let mut list = good.clone();
            list[1].folder = bad.clone();
            let err = write_builtins(&dir, Game::ZeroHour, &list).unwrap_err();
            assert!(
                matches!(err, ProfileError::InvalidFolder(_)),
                "{bad:?}: {err}"
            );
            assert!(!dir.join("official-generalsmd.json").exists());
            assert!(!dir.join("stage-generalsmd.json").exists());
        }
        // The folder rewrite refuses one too, and leaves the files as they were.
        write_builtins(&dir, Game::ZeroHour, &good).unwrap();
        let before = fs::read(dir.join("official-generalsmd.json")).unwrap();
        let err =
            rewrite_pack_folder(&dir, "generals_online", Path::new("rel\\250104")).unwrap_err();
        assert!(matches!(err, ProfileError::InvalidFolder(_)));
        assert_eq!(
            fs::read(dir.join("official-generalsmd.json")).unwrap(),
            before
        );
    }

    #[test]
    fn the_folder_rewrite_touches_only_the_named_pack() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("profiles");
        let packs = packs(root.path());
        write_builtins(&dir, Game::ZeroHour, &packs).unwrap();
        let (player, _) = duplicate(
            &dir,
            "official-generalsmd",
            "Mine",
            &[("community_patch", false)],
        )
        .unwrap();
        // A profile without the pack.
        write_builtins(&dir, Game::Generals, &packs[..1]).unwrap();
        let generals_before = fs::read(dir.join("official-generals.json")).unwrap();
        let new_folder = root
            .path()
            .join("packs")
            .join("generals_online")
            .join("250104");
        let mut changed = rewrite_pack_folder(&dir, "generals_online", &new_folder).unwrap();
        changed.sort();
        let mut expected = vec![
            "official-generalsmd".to_owned(),
            player.clone(),
            "stage-generalsmd".to_owned(),
        ];
        expected.sort();
        assert_eq!(changed, expected);
        for id in ["official-generalsmd", "stage-generalsmd", player.as_str()] {
            let p = load(&dir, id).unwrap().unwrap();
            assert_eq!(p.packs[1].folder, new_folder.to_str().unwrap(), "{id}");
            assert_eq!(p.packs[0].folder, packs[0].folder.to_str().unwrap(), "{id}");
        }
        // The player's own choices stay.
        let p = load(&dir, &player).unwrap().unwrap();
        assert!(!p.packs[0].enabled);
        assert!(!p.builtin);
        assert_eq!(p.name, "Mine");
        assert_eq!(
            fs::read(dir.join("official-generals.json")).unwrap(),
            generals_before
        );
    }

    #[test]
    fn a_duplicate_is_a_player_profile_with_the_override() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("profiles");
        write_builtins(&dir, Game::ZeroHour, &packs(root.path())).unwrap();
        let (id, profile) = duplicate(
            &dir,
            "official-generalsmd",
            "Imported",
            &[("community_patch", false)],
        )
        .unwrap();
        assert_eq!(id, "player-generalsmd-1");
        assert!(!profile.builtin);
        let saved = read_value(&dir.join("player-generalsmd-1.json"));
        assert_eq!(saved["builtin"], false);
        assert_eq!(saved["name"], "Imported");
        assert_eq!(saved["channel"], "live");
        assert_eq!(saved["game"], "generalsmd");
        assert_eq!(saved["packs"][0]["id"], "community_patch");
        assert_eq!(saved["packs"][0]["enabled"], false);
        assert_eq!(saved["packs"][1]["enabled"], true);
        // The source is unchanged; a second duplicate takes the next id.
        assert!(load(&dir, "official-generalsmd").unwrap().unwrap().packs[0].enabled);
        let (second, _) = duplicate(&dir, "player-generalsmd-1", "Again", &[]).unwrap();
        assert_eq!(second, "player-generalsmd-2");
        // An override for a pack the profile does not hold, or a missing source, is an error.
        assert!(matches!(
            duplicate(&dir, "official-generalsmd", "X", &[("nope", false)]),
            Err(ProfileError::UnknownPack(_))
        ));
        assert!(matches!(
            duplicate(&dir, "missing", "X", &[]),
            Err(ProfileError::NotFound(_))
        ));
        assert!(!dir.join("player-generalsmd-3.json").exists());
    }

    #[test]
    fn unknown_keys_round_trip() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("profiles");
        fs::create_dir_all(&dir).unwrap();
        let folder = root.path().join("packs").join("generals_online").join("1");
        let text = serde_json::json!({
            "schema_version": 1,
            "game": "generalsmd",
            "name": "Mine",
            "channel": "live",
            "builtin": false,
            "color": "red",
            "packs": [
                { "id": "generals_online", "folder": folder.to_str().unwrap(),
                  "tier": "generals_online", "order": 3, "enabled": true,
                  "exclude": ["Data/INI/**"], "note": {"a": 1} }
            ],
            "later": [1, 2]
        });
        fs::write(dir.join("mine.json"), text.to_string()).unwrap();
        let mut profile = load(&dir, "mine").unwrap().unwrap();
        assert_eq!(profile.extra["color"], "red");
        assert_eq!(profile.packs[0].extra["note"]["a"], 1);
        save(&dir, "mine", &profile).unwrap();
        assert_eq!(read_value(&dir.join("mine.json")), text);
        // Through the folder rewrite as well.
        let new_folder = root.path().join("packs").join("generals_online").join("2");
        rewrite_pack_folder(&dir, "generals_online", &new_folder).unwrap();
        let rewritten = read_value(&dir.join("mine.json"));
        assert_eq!(rewritten["later"], serde_json::json!([1, 2]));
        assert_eq!(rewritten["packs"][0]["note"]["a"], 1);
        assert_eq!(rewritten["packs"][0]["order"], 3);
        assert_eq!(
            rewritten["packs"][0]["folder"],
            new_folder.to_str().unwrap()
        );
        // And through a refresh of a built-in.
        profile.extra.insert("kept".into(), Value::Bool(true));
        save(&dir, "official-generalsmd", &profile).unwrap();
        write_builtin(&dir, Game::ZeroHour, Builtin::Official, &[]).unwrap();
        let refreshed = read_value(&dir.join("official-generalsmd.json"));
        assert_eq!(refreshed["kept"], true);
        assert_eq!(refreshed["builtin"], true);
        assert_eq!(refreshed["name"], "Generals Online (official)");
    }

    #[test]
    fn active_profile_falls_back_to_the_official_profile() {
        let mut settings = LauncherSettingsFile::default();
        assert_eq!(
            active_profile_id(&settings, Game::ZeroHour),
            "official-generalsmd"
        );
        settings.set_active_profile("generals", Some("stage-generals"));
        assert_eq!(
            active_profile_id(&settings, Game::Generals),
            "stage-generals"
        );
        assert_eq!(
            active_profile_id(&settings, Game::ZeroHour),
            "official-generalsmd"
        );
    }

    #[test]
    fn ids_must_be_plain_file_names() {
        let dir = Path::new("profiles");
        assert!(profile_path(dir, "player-generalsmd-1").is_ok());
        for bad in ["", "..", ".hidden", "a/b", "a\\b", "c:x"] {
            assert!(
                matches!(profile_path(dir, bad), Err(ProfileError::InvalidId(_))),
                "{bad}"
            );
        }
    }
}
