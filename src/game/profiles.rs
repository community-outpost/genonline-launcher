//! Profiles of the player's own content.
//!
//! A profile is a name, an ordered list of entries of `<game folder>\custom\`, the patterns it
//! excludes, the Workbench add-ons it loads in their order, the Workbench map packs it turns
//! off and whether it leaves out the community patch. Profiles are per game, shared by live and
//! test, and stored in `settings.launcher.json` under `profiles.<game>`. The built-in profile
//! (shown as Standard, stored as `unmodded`) has none of these: it is the game with the community
//! patch, it always exists and it cannot be changed or removed. Play writes `data.include` and
//! `data.exclude` from the active one: its entries first, then its add-ons, then the default
//! data packs. An older launcher ignores the Workbench lists, so the stored data stays readable.
//!
//! `custom\` belongs to the player. Nothing here writes, moves or deletes anything in it.

use crate::{game::detect::Game, settings::json::LauncherSettingsFile};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    fmt, fs,
    path::{Path, PathBuf},
};

/// The id of the built-in profile.
pub const UNMODDED_ID: &str = "unmodded";
/// The key of `settings.launcher.json` that holds the profiles of every game.
const KEY: &str = "profiles";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    /// Names of entries of `custom\`, first listed wins.
    #[serde(default)]
    pub entries: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    /// The Workbench add-ons this profile loads, first listed wins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addons: Vec<String>,
    /// The Workbench map packs this profile turns off. Every other map pack is on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub maps_off: Vec<String>,
    /// The profile leaves out the community patch, which every profile loads unless it says so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub community_patch_off: bool,
}

impl Profile {
    pub fn unmodded() -> Self {
        Self {
            id: UNMODDED_ID.to_owned(),
            name: "Standard".to_owned(),
            ..Self::default()
        }
    }

    pub fn is_modded(&self) -> bool {
        !self.entries.is_empty() || !self.exclude.is_empty() || !self.addons.is_empty()
    }

    /// Whether this profile loads the community patch, which the built-in one always does.
    pub fn wants_community_patch(&self) -> bool {
        self.id == UNMODDED_ID || !self.community_patch_off
    }

    pub fn set_community_patch(&mut self, on: bool) {
        self.community_patch_off = !on;
    }

    /// Whether the Workbench map pack `name` is on in this profile.
    pub fn wants_map(&self, name: &str) -> bool {
        !self.maps_off.iter().any(|off| off == name)
    }

    /// Adds the add-on `name` last, or takes it out.
    pub fn set_addon(&mut self, name: &str, on: bool) {
        self.addons.retain(|addon| addon != name);
        if on {
            self.addons.push(name.to_owned());
        }
    }

    /// Moves the add-on `name` one place earlier (it wins more) or later.
    pub fn move_addon(&mut self, name: &str, earlier: bool) {
        let Some(at) = self.addons.iter().position(|addon| addon == name) else {
            return;
        };
        let to = if earlier {
            at.checked_sub(1)
        } else {
            Some(at + 1)
        };
        if let Some(to) = to.filter(|to| *to < self.addons.len()) {
            self.addons.swap(at, to);
        }
    }

    /// Turns the map pack `name` on or off.
    pub fn set_map(&mut self, name: &str, on: bool) {
        self.maps_off.retain(|off| off != name);
        if !on {
            self.maps_off.push(name.to_owned());
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ProfileError {
    /// The built-in profile cannot be changed or removed.
    Builtin,
    /// The id or the name is empty.
    Empty,
    /// An entry is not one plain name of `custom\`.
    BadEntry(String),
    /// No profile has this id.
    Unknown(String),
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Builtin => write!(f, "The standard profile cannot be changed"),
            Self::Empty => write!(f, "A profile needs an id and a name"),
            Self::BadEntry(entry) => write!(f, "\"{entry}\" is not a name in the custom folder"),
            Self::Unknown(id) => write!(f, "There is no profile \"{id}\""),
        }
    }
}

impl std::error::Error for ProfileError {}

/// Whether `entry` is one plain name: no folders, no drive, no stream, nothing that leaves
/// `custom\`.
pub fn is_entry_name(entry: &str) -> bool {
    !entry.is_empty()
        && entry != "."
        && entry != ".."
        && !entry.ends_with(['.', ' '])
        && !entry.contains(['\\', '/', ':', '<', '>', '"', '|', '?', '*'])
        && !entry.chars().any(char::is_control)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameProfiles {
    /// The id of the active profile. Empty or unknown means the unmodded one.
    #[serde(default)]
    pub active: String,
    /// The profiles of the player, without the built-in one.
    #[serde(default)]
    pub list: Vec<Profile>,
}

impl GameProfiles {
    /// The built-in profile first, then the player's.
    pub fn all(&self) -> Vec<Profile> {
        std::iter::once(Profile::unmodded())
            .chain(self.list.iter().cloned())
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<Profile> {
        self.all().into_iter().find(|profile| profile.id == id)
    }

    /// The profile in use, which is the unmodded one when none is chosen or the chosen one is
    /// gone.
    pub fn active_profile(&self) -> Profile {
        self.get(&self.active).unwrap_or_else(Profile::unmodded)
    }

    /// Adds a profile or replaces the one with its id. The built-in id is refused.
    pub fn upsert(&mut self, profile: Profile) -> Result<(), ProfileError> {
        if profile.id == UNMODDED_ID {
            return Err(ProfileError::Builtin);
        }
        if profile.id.trim().is_empty() || profile.name.trim().is_empty() {
            return Err(ProfileError::Empty);
        }
        if let Some(bad) = profile.entries.iter().find(|entry| !is_entry_name(entry)) {
            return Err(ProfileError::BadEntry(bad.clone()));
        }
        match self.list.iter_mut().find(|known| known.id == profile.id) {
            Some(known) => *known = profile,
            None => self.list.push(profile),
        }
        Ok(())
    }

    /// Removes a profile. The active one falls back to the unmodded profile.
    pub fn remove(&mut self, id: &str) -> Result<(), ProfileError> {
        if id == UNMODDED_ID {
            return Err(ProfileError::Builtin);
        }
        let before = self.list.len();
        self.list.retain(|profile| profile.id != id);
        if self.list.len() == before {
            return Err(ProfileError::Unknown(id.to_owned()));
        }
        if self.active == id {
            self.active = UNMODDED_ID.to_owned();
        }
        Ok(())
    }

    pub fn set_active(&mut self, id: &str) -> Result<(), ProfileError> {
        if self.get(id).is_none() {
            return Err(ProfileError::Unknown(id.to_owned()));
        }
        self.active = id.to_owned();
        Ok(())
    }

    /// Changes the active profile. The built-in one is refused, so the unmodded game stays
    /// unmodded.
    pub fn edit_active(&mut self, change: impl FnOnce(&mut Profile)) -> Result<(), ProfileError> {
        let id = self.active_profile().id;
        if id == UNMODDED_ID {
            return Err(ProfileError::Builtin);
        }
        let profile = self
            .list
            .iter_mut()
            .find(|profile| profile.id == id)
            .ok_or(ProfileError::Unknown(id))?;
        change(profile);
        Ok(())
    }

    /// Renames the active profile. The built-in one and an empty name are refused.
    pub fn rename_active(&mut self, name: &str) -> Result<(), ProfileError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(ProfileError::Empty);
        }
        self.edit_active(|profile| profile.name = name.to_owned())
    }

    /// The number of the first free `profile-<number>` id.
    fn free_number(&self) -> usize {
        (1..)
            .find(|number| self.get(&format!("profile-{number}")).is_none())
            .expect("a free id")
    }

    /// A new profile called `name` with the content of the active one, which becomes the active
    /// profile. Returns its id.
    pub fn create_from_active(&mut self, name: &str) -> String {
        let id = format!("profile-{}", self.free_number());
        let profile = Profile {
            id: id.clone(),
            name: name.to_owned(),
            ..self.active_profile()
        };
        self.list.push(profile);
        self.active = id.clone();
        id
    }

    /// The number the next new profile is named after: the built-in one is 1, and the number
    /// follows the id the profile gets, so a deleted profile's number comes back.
    pub fn next_number(&self) -> usize {
        self.free_number() + 1
    }

    /// The add-ons any profile loads, each once, so a download serves every profile.
    pub fn addons_in_use(&self) -> Vec<String> {
        let mut used: Vec<String> = Vec::new();
        for addon in self.list.iter().flat_map(|profile| &profile.addons) {
            if !used.contains(addon) {
                used.push(addon.clone());
            }
        }
        used
    }
}

/// The profiles of `game` in the launcher settings. A missing or damaged block is the empty one.
pub fn read(file: &LauncherSettingsFile, game: Game) -> GameProfiles {
    file.extra
        .get(KEY)
        .and_then(|all| all.get(game.machine_name()))
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

/// Puts the profiles of `game` into the launcher settings. The other games' profiles and any
/// other key of the block stay.
pub fn write(file: &mut LauncherSettingsFile, game: Game, profiles: &GameProfiles) {
    let all = file
        .extra
        .entry(KEY.to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if !all.is_object() {
        *all = Value::Object(Map::new());
    }
    if let (Some(all), Ok(value)) = (all.as_object_mut(), serde_json::to_value(profiles)) {
        all.insert(game.machine_name().to_owned(), value);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    /// A data pack: an archive file, `.gpk` or `.big`.
    Pack,
    /// A folder of loose files.
    Loose,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomEntry {
    pub name: String,
    pub kind: EntryKind,
}

/// The entries of `<game folder>\custom\`, sorted by name. Only the top level is listed, and
/// nothing is created or changed.
pub fn list_custom(game_folder: &Path) -> Vec<CustomEntry> {
    let mut found: Vec<CustomEntry> = fs::read_dir(crate::game::layout::custom_dir(game_folder))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let kind = entry.file_type().ok()?;
            if kind.is_symlink() || !is_entry_name(&name) {
                return None;
            }
            if kind.is_dir() {
                return Some(CustomEntry {
                    name,
                    kind: EntryKind::Loose,
                });
            }
            let lower = name.to_ascii_lowercase();
            (lower.ends_with(".gpk") || lower.ends_with(".big")).then_some(CustomEntry {
                name,
                kind: EntryKind::Pack,
            })
        })
        .collect();
    found.sort_by_key(|entry| entry.name.to_ascii_lowercase());
    found
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub profile: Profile,
    /// The paths of the entries that exist, in the profile's order.
    pub include: Vec<String>,
    /// The entries that are gone from `custom\`: skipped, and shown to the player as a note.
    pub missing: Vec<String>,
}

/// The paths of the profile's entries in `custom\`. An entry that is no longer there is skipped
/// and named in `missing`.
pub fn resolve(game_folder: &Path, profile: &Profile) -> Resolved {
    let custom = crate::game::layout::custom_dir(game_folder);
    let mut include = Vec::new();
    let mut missing = Vec::new();
    for entry in &profile.entries {
        let path = custom.join(entry);
        let there = is_entry_name(entry)
            && fs::symlink_metadata(&path).is_ok_and(|meta| !meta.file_type().is_symlink());
        if there {
            include.push(path.to_string_lossy().into_owned());
        } else {
            missing.push(entry.clone());
        }
    }
    Resolved {
        profile: profile.clone(),
        include,
        missing,
    }
}

/// The `.big` files at the top of `custom\` and below its folders. Inside a retail folder the game
/// loads any `.big` it finds, so each is reported and `.gpk` is offered as its name
/// ([`gpk_name`]). Nothing is renamed here: that is the player's decision.
pub fn big_files(game_folder: &Path) -> Vec<PathBuf> {
    fn walk(folder: &Path, out: &mut Vec<PathBuf>, depth: usize) {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() {
                if depth < 8 {
                    walk(&path, out, depth + 1);
                }
            } else if path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("big"))
            {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(&crate::game::layout::custom_dir(game_folder), &mut out, 0);
    out.sort();
    out
}

pub fn gpk_name(big: &Path) -> Option<PathBuf> {
    big.extension()?
        .eq_ignore_ascii_case("big")
        .then(|| big.with_extension(crate::game::datapacks::EXTENSION))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(id: &str, entries: &[&str]) -> Profile {
        Profile {
            id: id.to_owned(),
            name: id.to_uppercase(),
            entries: entries.iter().map(|entry| (*entry).to_owned()).collect(),
            ..Profile::default()
        }
    }

    /// A profile an older launcher wrote reads without Workbench lists, and a profile without
    /// them writes no new keys, so older launchers keep reading the file.
    #[test]
    fn profiles_without_workbench_lists_stay_compatible() {
        let old: GameProfiles = serde_json::from_str(
            r#"{"active":"mine","list":[{"id":"mine","name":"Mine","entries":["a.gpk"],"exclude":[]}]}"#,
        )
        .unwrap();
        let mine = old.active_profile();
        assert!(mine.addons.is_empty() && mine.maps_off.is_empty());
        let text = serde_json::to_string(&old).unwrap();
        assert!(
            !text.contains("addons") && !text.contains("maps_off"),
            "{text}"
        );
        let mut with = old.clone();
        with.edit_active(|profile| {
            profile.set_addon("control_bar_pro", true);
            profile.set_map("ladder", false);
        })
        .unwrap();
        let back: GameProfiles =
            serde_json::from_str(&serde_json::to_string(&with).unwrap()).unwrap();
        assert_eq!(back, with);
    }

    #[test]
    fn the_community_patch_is_on_unless_a_player_profile_leaves_it_out() {
        let mut all = GameProfiles::default();
        assert!(all.active_profile().wants_community_patch());
        assert_eq!(
            all.edit_active(|profile| profile.set_community_patch(false)),
            Err(ProfileError::Builtin)
        );
        all.create_from_active("Vanilla");
        assert!(all.active_profile().wants_community_patch());
        all.edit_active(|profile| profile.set_community_patch(false))
            .unwrap();
        assert!(!all.active_profile().wants_community_patch());
        let stored = serde_json::to_value(&all).unwrap();
        assert_eq!(stored["list"][0]["community_patch_off"], true);
        all.edit_active(|profile| profile.set_community_patch(true))
            .unwrap();
        // A profile saved before the switch existed loads the patch, and on is not written.
        let stored = serde_json::to_value(all.active_profile()).unwrap();
        assert!(stored.get("community_patch_off").is_none());
    }

    /// The unmodded game stays unmodded: no Workbench change reaches it, and a new profile made
    /// from it starts empty and becomes the active one.
    #[test]
    fn the_unmodded_profile_refuses_workbench_changes() {
        let mut all = GameProfiles::default();
        assert_eq!(
            all.edit_active(|profile| profile.set_addon("control_bar_pro", true)),
            Err(ProfileError::Builtin)
        );
        assert_eq!(all.active_profile(), Profile::unmodded());
        assert_eq!(all.next_number(), 2);
        let id = all.create_from_active("Profile 2");
        assert_eq!(all.active, id);
        all.edit_active(|profile| profile.set_addon("control_bar_pro", true))
            .unwrap();
        assert_eq!(all.active_profile().addons, ["control_bar_pro"]);
        assert!(all.active_profile().is_modded());
        assert_eq!(all.get(UNMODDED_ID), Some(Profile::unmodded()));
        // A copy of a player profile keeps its content and gets its own id.
        let copy = all.create_from_active("Profile 3");
        assert_ne!(copy, id);
        assert_eq!(all.active_profile().addons, ["control_bar_pro"]);
        assert_eq!(all.active_profile().name, "Profile 3");
    }

    /// Add-ons load in the profile's order and move one place at a time, map packs are on until
    /// turned off, and the downloads follow every profile.
    #[test]
    fn workbench_items_keep_their_order_per_profile() {
        let mut mine = profile("mine", &[]);
        for addon in ["a", "b", "c"] {
            mine.set_addon(addon, true);
        }
        mine.move_addon("c", true);
        assert_eq!(mine.addons, ["a", "c", "b"]);
        mine.move_addon("a", true);
        mine.move_addon("b", false);
        assert_eq!(mine.addons, ["a", "c", "b"], "the ends stay");
        mine.set_addon("c", false);
        mine.set_addon("a", true);
        assert_eq!(mine.addons, ["b", "a"], "added again, it goes last");
        assert!(mine.wants_map("ladder"));
        mine.set_map("ladder", false);
        assert!(!mine.wants_map("ladder"));
        mine.set_map("ladder", true);
        assert!(mine.wants_map("ladder"));
        let mut other = profile("other", &[]);
        other.set_addon("d", true);
        other.set_addon("a", true);
        let all = GameProfiles {
            active: "mine".into(),
            list: vec![mine, other],
        };
        assert_eq!(all.addons_in_use(), ["b", "a", "d"]);
    }

    #[test]
    fn the_unmodded_profile_always_exists_and_is_never_changed() {
        let mut profiles = GameProfiles::default();
        assert_eq!(profiles.active_profile(), Profile::unmodded());
        assert!(!profiles.active_profile().is_modded());
        assert_eq!(profiles.all(), [Profile::unmodded()]);
        assert_eq!(
            profiles.upsert(profile(UNMODDED_ID, &["a"])),
            Err(ProfileError::Builtin)
        );
        assert_eq!(profiles.remove(UNMODDED_ID), Err(ProfileError::Builtin));
        assert!(profiles.set_active(UNMODDED_ID).is_ok());
        assert_eq!(profiles.list, []);
    }

    #[test]
    fn a_profile_is_added_chosen_changed_and_removed() {
        let mut profiles = GameProfiles::default();
        profiles.upsert(profile("a", &["one.gpk"])).unwrap();
        profiles.upsert(profile("b", &["two", "one.gpk"])).unwrap();
        assert_eq!(
            profiles.set_active("zzz"),
            Err(ProfileError::Unknown("zzz".to_owned()))
        );
        profiles.set_active("b").unwrap();
        assert_eq!(profiles.active_profile().entries, ["two", "one.gpk"]);
        assert!(profiles.active_profile().is_modded());
        profiles.upsert(profile("b", &["three"])).unwrap();
        assert_eq!(profiles.list.len(), 2);
        assert_eq!(profiles.active_profile().entries, ["three"]);
        // Removing the active profile is the unmodded game again.
        profiles.remove("b").unwrap();
        assert_eq!(profiles.active_profile(), Profile::unmodded());
        assert_eq!(profiles.remove("b"), Err(ProfileError::Unknown("b".into())));
        // A profile hiding files is modded without entries.
        let mut hiding = profile("h", &[]);
        hiding.exclude = vec!["*.ini".to_owned()];
        assert!(hiding.is_modded());
    }

    #[test]
    fn an_entry_is_one_plain_name() {
        let mut profiles = GameProfiles::default();
        for bad in ["", "..", "a/b", "a\\b", "C:x", "x.", "a:stream", "..\\evil"] {
            assert_eq!(
                profiles.upsert(profile("p", &[bad])),
                Err(ProfileError::BadEntry(bad.to_owned())),
                "{bad}"
            );
        }
        assert_eq!(
            profiles.upsert(Profile {
                name: " ".into(),
                ..profile("p", &[])
            }),
            Err(ProfileError::Empty)
        );
        assert!(profiles.list.is_empty());
    }

    #[test]
    fn profiles_are_stored_per_game_in_the_launcher_settings_and_keep_other_keys() {
        let mut file = LauncherSettingsFile::parse(
            r#"{"channel":"test","profiles":{"generals":{"active":"g","list":[{"id":"g","name":"G","entries":["x"]}]},"future":1},"other":true}"#,
        )
        .unwrap();
        assert_eq!(read(&file, Game::Generals).active_profile().entries, ["x"]);
        assert_eq!(read(&file, Game::ZeroHour), GameProfiles::default());
        let mut zero_hour = GameProfiles::default();
        zero_hour.upsert(profile("z", &["pack.gpk"])).unwrap();
        zero_hour.set_active("z").unwrap();
        write(&mut file, Game::ZeroHour, &zero_hour);
        let again = LauncherSettingsFile::parse(&file.to_pretty_json()).unwrap();
        assert_eq!(read(&again, Game::ZeroHour), zero_hour);
        assert_eq!(read(&again, Game::Generals).active, "g");
        let saved: Value = serde_json::from_str(&file.to_pretty_json()).unwrap();
        assert_eq!(saved["profiles"]["future"], 1);
        assert_eq!(saved["other"], true);
        // A damaged block is the empty one and is replaced on the next write.
        let damaged = LauncherSettingsFile::parse(r#"{"profiles":5}"#).unwrap();
        assert_eq!(read(&damaged, Game::ZeroHour), GameProfiles::default());
        let mut damaged = damaged;
        write(&mut damaged, Game::ZeroHour, &zero_hour);
        assert_eq!(read(&damaged, Game::ZeroHour), zero_hour);
    }

    #[test]
    fn the_custom_folder_is_listed_and_resolved_without_changing_it() {
        let dir = tempfile::tempdir().unwrap();
        let custom = dir.path().join("custom");
        fs::create_dir_all(custom.join("loose~maps")).unwrap();
        fs::write(custom.join("b.gpk"), "b").unwrap();
        fs::write(custom.join("A.BIG"), "a").unwrap();
        fs::write(custom.join("notes.txt"), "n").unwrap();
        assert_eq!(
            list_custom(dir.path()),
            [
                CustomEntry {
                    name: "A.BIG".into(),
                    kind: EntryKind::Pack
                },
                CustomEntry {
                    name: "b.gpk".into(),
                    kind: EntryKind::Pack
                },
                CustomEntry {
                    name: "loose~maps".into(),
                    kind: EntryKind::Loose
                },
            ]
        );
        let resolved = resolve(
            dir.path(),
            &profile("p", &["b.gpk", "gone.gpk", "loose~maps"]),
        );
        let custom_path = |name: &str| custom.join(name).to_string_lossy().into_owned();
        assert_eq!(
            resolved.include,
            [custom_path("b.gpk"), custom_path("loose~maps")]
        );
        assert_eq!(resolved.missing, ["gone.gpk"]);
        // A folder that was never made lists nothing and is not made.
        let none = tempfile::tempdir().unwrap();
        assert!(list_custom(none.path()).is_empty());
        assert!(!none.path().join("custom").exists());
    }

    #[test]
    fn a_big_in_custom_is_reported_with_the_name_it_would_have_as_a_pack() {
        let dir = tempfile::tempdir().unwrap();
        let custom = dir.path().join("custom");
        fs::create_dir_all(custom.join("deep")).unwrap();
        fs::write(custom.join("one.big"), "x").unwrap();
        fs::write(custom.join("deep").join("Two.BIG"), "x").unwrap();
        fs::write(custom.join("fine.gpk"), "x").unwrap();
        let found = big_files(dir.path());
        assert_eq!(
            found,
            [custom.join("deep").join("Two.BIG"), custom.join("one.big")]
        );
        assert_eq!(gpk_name(&found[1]), Some(custom.join("one.gpk")));
        assert_eq!(gpk_name(&custom.join("fine.gpk")), None);
        // Reporting changed nothing.
        assert!(custom.join("one.big").is_file() && !custom.join("one.gpk").exists());
    }

    #[test]
    fn the_active_profile_is_renamed_and_new_names_follow_their_ids() {
        let mut profiles = GameProfiles::default();
        assert_eq!(profiles.rename_active("Mine"), Err(ProfileError::Builtin));
        let first = profiles.create_from_active("Profile 2");
        assert_eq!(profiles.next_number(), 3);
        profiles.create_from_active("Profile 3");
        profiles.set_active(&first).unwrap();
        assert_eq!(profiles.rename_active("  "), Err(ProfileError::Empty));
        profiles.rename_active("  Ladder ").unwrap();
        assert_eq!(profiles.active_profile().name, "Ladder");
        profiles.remove(&first).unwrap();
        // The freed id comes back with its number, so the next name never repeats "Profile 3".
        assert_eq!(profiles.next_number(), 2);
    }
}
