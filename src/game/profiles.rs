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
//! `custom\` belongs to the player. Nothing here moves, overwrites or deletes anything in it:
//! [`add_custom`] only copies a new entry in, and refuses a name that is already there.

use crate::{game::detect::Game, settings::json::LauncherSettingsFile};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    fmt, fs,
    path::{Path, PathBuf},
};

/// The id of the built-in profile.
pub const UNMODDED_ID: &str = "unmodded";
/// What the id of a mod's own profile starts with, the one the rail picks for an installed total
/// conversion.
pub const MOD_PREFIX: &str = "mod-";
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
    /// The installed GenLauncher catalog items this profile loads, as `<slug>@<version>` folders
    /// of `mods\`, first listed wins among their kind.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub catalog: Vec<String>,
}

impl Profile {
    pub fn unmodded() -> Self {
        Self {
            id: UNMODDED_ID.to_owned(),
            name: "Standard".to_owned(),
            ..Self::default()
        }
    }

    /// Whether this is a mod's own profile, which the rail picks and the playset picker leaves
    /// out.
    pub fn is_mod_profile(&self) -> bool {
        self.id.starts_with(MOD_PREFIX)
    }

    pub fn is_modded(&self) -> bool {
        !self.entries.is_empty()
            || !self.exclude.is_empty()
            || !self.addons.is_empty()
            || !self.catalog.is_empty()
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
        set_in(&mut self.addons, name, on);
    }

    /// Moves the add-on `name` one place earlier (it wins more) or later.
    pub fn move_addon(&mut self, name: &str, earlier: bool) {
        move_in(&mut self.addons, name, earlier);
    }

    /// Adds the `custom\` entry `name` last, or takes it out.
    pub fn set_entry(&mut self, name: &str, on: bool) {
        set_in(&mut self.entries, name, on);
    }

    /// Moves the `custom\` entry `name` one place earlier (it wins more) or later.
    pub fn move_entry(&mut self, name: &str, earlier: bool) {
        move_in(&mut self.entries, name, earlier);
    }

    /// Adds the catalog item `id` last, or takes it out. Turning on a total conversion (`is_mod`)
    /// leaves out the community patch, which the player can turn back on.
    pub fn set_catalog(&mut self, id: &str, on: bool, is_mod: bool) {
        set_in(&mut self.catalog, id, on);
        if on && is_mod {
            self.community_patch_off = true;
        }
    }

    /// Moves the catalog item `id` one place earlier (it wins more) or later.
    pub fn move_catalog(&mut self, id: &str, earlier: bool) {
        move_in(&mut self.catalog, id, earlier);
    }

    /// Adds an exclude pattern last, checked as [`exclude_pattern`] checks it. A pattern already
    /// listed (in any case or slash direction) is refused.
    pub fn add_exclude(&mut self, text: &str) -> Result<(), ExcludeError> {
        let pattern = exclude_pattern(text)?;
        let key = |text: &str| text.to_lowercase().replace('\\', "/");
        if self
            .exclude
            .iter()
            .any(|listed| key(listed) == key(&pattern))
        {
            return Err(ExcludeError::Listed);
        }
        self.exclude.push(pattern);
        Ok(())
    }

    /// Takes the exclude pattern at `index` out, when there is one.
    pub fn remove_exclude(&mut self, index: usize) {
        if index < self.exclude.len() {
            self.exclude.remove(index);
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

/// Puts `name` last in `list`, or takes it out.
fn set_in(list: &mut Vec<String>, name: &str, on: bool) {
    list.retain(|known| known != name);
    if on {
        list.push(name.to_owned());
    }
}

/// Moves `name` one place earlier or later in `list`.
fn move_in(list: &mut [String], name: &str, earlier: bool) {
    let Some(at) = list.iter().position(|known| known == name) else {
        return;
    };
    let to = if earlier {
        at.checked_sub(1)
    } else {
        Some(at + 1)
    };
    if let Some(to) = to.filter(|to| *to < list.len()) {
        list.swap(at, to);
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
    /// The id of the profile in use before a mod's own one, which leaving the mod brings back.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub before_mod: String,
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
        if let Some(bad) = profile
            .entries
            .iter()
            .chain(&profile.catalog)
            .find(|entry| !is_entry_name(entry))
        {
            return Err(ProfileError::BadEntry(bad.clone()));
        }
        match self.list.iter_mut().find(|known| known.id == profile.id) {
            Some(known) => *known = profile,
            None => self.list.push(profile),
        }
        Ok(())
    }

    /// The profiles the playset picker offers: the built-in one and the player's, without the
    /// mods' own.
    pub fn playsets(&self) -> Vec<Profile> {
        self.all()
            .into_iter()
            .filter(|profile| !profile.is_mod_profile())
            .collect()
    }

    /// Makes the own profile of the total conversion `id` (`<slug>@<version>`, called `name`)
    /// active. A new one loads the mod without the community patch. An existing one swaps in this
    /// version first and keeps its add-ons. The profile it replaces is kept for
    /// [`Self::leave_mod`], unless that is another mod's.
    pub fn play_mod(&mut self, id: &str, name: &str) -> Result<(), ProfileError> {
        let slug = id.split_once('@').map_or(id, |(slug, _)| slug);
        let own = format!("{MOD_PREFIX}{slug}");
        let mut profile = self.get(&own).unwrap_or_else(|| Profile {
            id: own.clone(),
            name: name.to_owned(),
            community_patch_off: true,
            ..Profile::default()
        });
        let versions = format!("{slug}@");
        profile
            .catalog
            .retain(|entry| !entry.starts_with(&versions));
        profile.catalog.insert(0, id.to_owned());
        self.upsert(profile)?;
        let before = self.active_profile();
        if !before.is_mod_profile() {
            self.before_mod = before.id;
        }
        self.active = own;
        Ok(())
    }

    /// Leaves a mod's own profile for the one in use before it, the unmodded one when none was
    /// kept or it is gone.
    pub fn leave_mod(&mut self) -> Result<(), ProfileError> {
        let back = std::mem::take(&mut self.before_mod);
        self.set_active(&back)
            .or_else(|_| self.set_active(UNMODDED_ID))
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

    /// Swaps the catalog item `old` for `new` (its next version) in every profile that loads it,
    /// in the same place, so a subscribed item stays on through an update.
    pub fn replace_catalog(&mut self, old: &str, new: &str) {
        for profile in &mut self.list {
            for entry in profile.catalog.iter_mut().filter(|entry| *entry == old) {
                *entry = new.to_owned();
            }
        }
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

/// Whether the game can load `name` from `custom\`: a folder, or a `.gpk` or `.big` archive.
fn is_mod_kind(name: &str, folder: bool) -> Option<EntryKind> {
    let lower = name.to_ascii_lowercase();
    if folder {
        Some(EntryKind::Loose)
    } else {
        (lower.ends_with(".gpk") || lower.ends_with(".big")).then_some(EntryKind::Pack)
    }
}

/// Hidden and system entries, and names that start with `.` or `~` (temporary files of editors and
/// copies in progress), are not the player's mods.
fn is_hidden(name: &str, meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM
        if meta.file_attributes() & 0x6 != 0 {
            return true;
        }
    }
    #[cfg(not(windows))]
    let _ = meta;
    name.starts_with(['.', '~'])
}

/// The entries of `<game folder>\custom\`, sorted by name: folders and `.gpk` and `.big` archives,
/// without hidden, system or temporary ones. Only the top level is listed, and nothing is created
/// or changed.
pub fn list_custom(game_folder: &Path) -> Vec<CustomEntry> {
    let mut found: Vec<CustomEntry> = fs::read_dir(crate::game::layout::custom_dir(game_folder))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let meta = entry.metadata().ok()?;
            if meta.file_type().is_symlink() || !is_entry_name(&name) || is_hidden(&name, &meta) {
                return None;
            }
            let kind = is_mod_kind(&name, meta.is_dir())?;
            Some(CustomEntry { name, kind })
        })
        .collect();
    found.sort_by_key(|entry| entry.name.to_ascii_lowercase());
    found
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub profile: Profile,
    /// The paths of the entries that exist, in `data.include` order.
    pub include: Vec<String>,
    /// The entries that are gone from `custom\` or `mods\`: skipped, and shown to the player as a
    /// note.
    pub missing: Vec<String>,
}

/// The paths of the profile's entries in `custom\`, then of its catalog add-ons and patches, then
/// of its catalog mods, each in the profile's order. An entry that is no longer there is skipped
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
    let (catalog, gone) =
        crate::content::catalog::installed::resolve(game_folder, &profile.catalog);
    include.extend(catalog);
    missing.extend(gone);
    Resolved {
        profile: profile.clone(),
        include,
        missing,
    }
}

/// Whether the active playset loads at least one entry of `custom\` or installed catalog item that
/// is there, so the game data differs from other players'.
pub fn loads_custom(game_folder: &Path, profile: &Profile) -> bool {
    !resolve(game_folder, profile).include.is_empty()
}

/// Why a mod was not added to `custom\`. Each names the mod by its file or folder name.
#[derive(Debug, PartialEq, Eq)]
pub enum AddError {
    /// Not a `.big` or `.gpk` file or a folder, or a folder that holds `custom\` itself.
    NotAMod(String),
    /// `custom\` already has an entry with this name, which stays as it is.
    Taken(String),
    /// The mod is, or holds, a link or junction, which is never followed.
    Link(String),
    /// Reading or copying failed. Nothing of the copy is left behind.
    Io(String, String),
}

impl fmt::Display for AddError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAMod(name) => write!(f, "{name} is not a .big file or a folder"),
            Self::Taken(name) => write!(f, "{name} is already in the custom folder"),
            Self::Link(name) => write!(f, "{name} is or holds a link"),
            Self::Io(name, why) => write!(f, "{name} could not be copied: {why}"),
        }
    }
}

impl std::error::Error for AddError {}

/// Copies the `.big` or `.gpk` file or the folder `source` into `custom\` under its own name and
/// returns that name. The source is never moved or changed. A name `custom\` already has is
/// refused, and the copy is created new (never over anything), so nothing of the player's is
/// overwritten. Links and junctions are refused, not followed. A copy that fails is removed: it is
/// the only thing this made.
pub fn add_custom(game_folder: &Path, source: &Path) -> Result<String, AddError> {
    let name = source
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| source.display().to_string());
    let io = |error: std::io::Error| AddError::Io(name.clone(), error.to_string());
    let meta = fs::symlink_metadata(source).map_err(io)?;
    if meta.file_type().is_symlink() {
        return Err(AddError::Link(name));
    }
    let custom = crate::game::layout::custom_dir(game_folder);
    if !is_entry_name(&name)
        || is_mod_kind(&name, meta.is_dir()).is_none()
        || crate::platform::fsutil::is_within_or_equal(source, &custom)
    {
        return Err(AddError::NotAMod(name));
    }
    fs::create_dir_all(&custom).map_err(io)?;
    let target = custom.join(&name);
    if fs::symlink_metadata(&target).is_ok() {
        return Err(AddError::Taken(name));
    }
    if !meta.is_dir() {
        copy_new(source, &target, &name)?;
        return Ok(name);
    }
    fs::create_dir(&target).map_err(|error| taken_or(error, &name))?;
    if let Err(error) = copy_tree(source, &target, 0, &name) {
        // The folder is new: this call made it and everything in it.
        let _ = fs::remove_dir_all(&target);
        return Err(error);
    }
    Ok(name)
}

fn taken_or(error: std::io::Error, name: &str) -> AddError {
    if error.kind() == std::io::ErrorKind::AlreadyExists {
        AddError::Taken(name.to_owned())
    } else {
        AddError::Io(name.to_owned(), error.to_string())
    }
}

/// Copies the file `from` to `to`, which must not exist yet. A failed copy removes the file it
/// created.
fn copy_new(from: &Path, to: &Path, name: &str) -> Result<(), AddError> {
    let io = |error: std::io::Error| AddError::Io(name.to_owned(), error.to_string());
    let mut source = fs::File::open(from).map_err(io)?;
    let mut target = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)
        .map_err(|error| taken_or(error, name))?;
    let copied = std::io::copy(&mut source, &mut target).and_then(|_| target.sync_all());
    if let Err(error) = copied {
        drop(target);
        let _ = fs::remove_file(to);
        return Err(io(error));
    }
    Ok(())
}

/// Copies the contents of the folder `from` into the new, empty folder `to`. A link anywhere in it
/// refuses the whole mod.
fn copy_tree(from: &Path, to: &Path, depth: usize, name: &str) -> Result<(), AddError> {
    let io = |error: std::io::Error| AddError::Io(name.to_owned(), error.to_string());
    if depth > 32 {
        return Err(AddError::Io(
            name.to_owned(),
            "the folder is too deep".into(),
        ));
    }
    for entry in fs::read_dir(from).map_err(io)? {
        let entry = entry.map_err(io)?;
        let kind = entry.file_type().map_err(io)?;
        let target = to.join(entry.file_name());
        if kind.is_symlink() {
            return Err(AddError::Link(name.to_owned()));
        } else if kind.is_dir() {
            fs::create_dir(&target).map_err(io)?;
            copy_tree(&entry.path(), &target, depth + 1, name)?;
        } else {
            copy_new(&entry.path(), &target, name)?;
        }
    }
    Ok(())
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

/// Why an exclude pattern was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExcludeError {
    Empty,
    /// A control character or `< > " |`, which no path holds.
    Character,
    /// `game:` or `user:` followed by nothing, a backslash or another `:`.
    Path,
    Listed,
}

/// Checks an exclude pattern as the client's `PathExcludeList::parse` does, which drops an entry it
/// refuses: a path relative to the game folder, `user:` for the user data folder, or an absolute
/// path, where `*` matches any text and a trailing slash is a whole folder. Returns it trimmed.
pub fn exclude_pattern(text: &str) -> Result<String, ExcludeError> {
    let pattern = text.trim();
    if pattern.is_empty() {
        return Err(ExcludeError::Empty);
    }
    if pattern
        .chars()
        .any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|'))
    {
        return Err(ExcludeError::Character);
    }
    let lower = pattern.to_lowercase();
    if let Some(rest) = lower
        .strip_prefix("game:")
        .or_else(|| lower.strip_prefix("user:"))
    {
        let rest = rest.trim_start_matches("./").trim_start_matches(".\\");
        if rest.is_empty() || rest.starts_with('\\') || rest.contains(':') {
            return Err(ExcludeError::Path);
        }
    }
    Ok(pattern.to_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn exclude_patterns_follow_the_client_rules() {
        use super::{ExcludeError, Profile, exclude_pattern};
        assert_eq!(
            exclude_pattern("  Data/INI/*.ini "),
            Ok("Data/INI/*.ini".into())
        );
        assert_eq!(
            exclude_pattern("user:Maps/Old/"),
            Ok("user:Maps/Old/".into())
        );
        assert_eq!(
            exclude_pattern(r"C:\Mods\*.big"),
            Ok(r"C:\Mods\*.big".into())
        );
        assert_eq!(exclude_pattern("   "), Err(ExcludeError::Empty));
        assert_eq!(exclude_pattern("a|b"), Err(ExcludeError::Character));
        assert_eq!(exclude_pattern("game:"), Err(ExcludeError::Path));
        assert_eq!(exclude_pattern(r"user:\x"), Err(ExcludeError::Path));
        let mut profile = Profile::default();
        assert_eq!(profile.add_exclude("Data/INI/*.ini"), Ok(()));
        assert_eq!(
            profile.add_exclude(r"data\ini\*.INI"),
            Err(ExcludeError::Listed),
            "the client ignores case and slash direction"
        );
        profile.add_exclude("Window/").unwrap();
        profile.remove_exclude(0);
        profile.remove_exclude(9);
        assert_eq!(profile.exclude, ["Window/"]);
    }

    use super::*;

    fn profile(id: &str, entries: &[&str]) -> Profile {
        Profile {
            id: id.to_owned(),
            name: id.to_uppercase(),
            entries: entries.iter().map(|entry| (*entry).to_owned()).collect(),
            ..Profile::default()
        }
    }

    /// A mod's own playset loads it without the community patch, keeps its add-ons when the
    /// mod is updated, and stays out of the playset picker.
    #[test]
    fn a_mod_gets_its_own_playset_that_follows_its_version() {
        let mut all = GameProfiles::default();
        all.upsert(profile("profile-1", &[])).unwrap();
        all.play_mod("rotr@1-86", "Rise of the Reds").unwrap();
        let own = all.active_profile();
        assert_eq!(own.id, "mod-rotr");
        assert_eq!(own.name, "Rise of the Reds");
        assert_eq!(own.catalog, ["rotr@1-86"]);
        assert!(!own.wants_community_patch() && own.is_mod_profile());
        all.edit_active(|p| p.set_catalog("rotr-hud@2", true, false))
            .unwrap();
        all.set_active("profile-1").unwrap();
        all.play_mod("rotr@1-87", "Rise of the Reds").unwrap();
        assert_eq!(all.active_profile().catalog, ["rotr@1-87", "rotr-hud@2"]);
        assert_eq!(all.list.len(), 2, "the same playset again");
        let picker: Vec<String> = all.playsets().into_iter().map(|p| p.id).collect();
        assert_eq!(picker, [UNMODDED_ID, "profile-1"]);
    }

    /// A restart, and going from one mod to another, keep the playset that leaving the mod
    /// brings back.
    #[test]
    fn leaving_a_mod_after_a_restart_brings_back_the_playset_before_it() {
        let mut all = GameProfiles::default();
        all.upsert(profile("profile-1", &[])).unwrap();
        all.set_active("profile-1").unwrap();
        all.play_mod("rotr@1-86", "Rise of the Reds").unwrap();
        all.play_mod("shockwave@1-2", "ShockWave").unwrap();
        let mut file = LauncherSettingsFile::parse("{}").unwrap();
        write(&mut file, Game::ZeroHour, &all);
        let saved = LauncherSettingsFile::parse(&file.to_pretty_json()).unwrap();
        let mut restarted = read(&saved, Game::ZeroHour);
        restarted.leave_mod().unwrap();
        assert_eq!(restarted.active, "profile-1");
    }

    /// An updated catalog item takes the place of its older version in every playset.
    #[test]
    fn an_update_keeps_its_place_in_every_playset() {
        let mut all = GameProfiles::default();
        let mut one = profile("profile-1", &[]);
        one.catalog = vec!["hud@1".into(), "maps@2".into()];
        let mut two = profile("profile-2", &[]);
        two.catalog = vec!["maps@2".into()];
        all.upsert(one).unwrap();
        all.upsert(two).unwrap();
        all.replace_catalog("hud@1", "hud@2");
        assert_eq!(all.get("profile-1").unwrap().catalog, ["hud@2", "maps@2"]);
        assert_eq!(all.get("profile-2").unwrap().catalog, ["maps@2"]);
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

    /// Catalog items keep their order, are written only when there are some, read back the same,
    /// and turning on a total conversion leaves out the community patch.
    #[test]
    fn catalog_items_round_trip_and_a_mod_turns_the_patch_off() {
        let mut all = GameProfiles::default();
        all.create_from_active("Mods");
        let text = serde_json::to_string(&all).unwrap();
        assert!(!text.contains("catalog"), "{text}");
        all.edit_active(|profile| {
            profile.set_catalog("hud@1", true, false);
            profile.set_catalog("fix@2", true, false);
        })
        .unwrap();
        assert!(
            all.active_profile().wants_community_patch(),
            "add-ons keep it"
        );
        all.edit_active(|profile| {
            profile.set_catalog("rise-of-the-reds@1.87", true, true);
            profile.move_catalog("fix@2", true);
        })
        .unwrap();
        let mods = all.active_profile();
        assert_eq!(mods.catalog, ["fix@2", "hud@1", "rise-of-the-reds@1.87"]);
        assert!(mods.is_modded() && !mods.wants_community_patch());
        let back: GameProfiles =
            serde_json::from_str(&serde_json::to_string(&all).unwrap()).unwrap();
        assert_eq!(back, all);
        all.edit_active(|profile| {
            profile.set_catalog("hud@1", false, false);
            profile.set_community_patch(true);
        })
        .unwrap();
        assert_eq!(
            all.active_profile().catalog,
            ["fix@2", "rise-of-the-reds@1.87"]
        );
        assert!(
            all.active_profile().wants_community_patch(),
            "the player may turn it back on"
        );
        let mut bad = all.active_profile();
        bad.catalog.push("..\\custom".into());
        assert!(matches!(all.upsert(bad), Err(ProfileError::BadEntry(_))));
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
            ..GameProfiles::default()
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

    #[test]
    fn custom_entries_turn_on_last_and_move_in_the_load_order() {
        let mut all = GameProfiles::default();
        assert_eq!(
            all.edit_active(|profile| profile.set_entry("a.big", true)),
            Err(ProfileError::Builtin)
        );
        all.create_from_active("Mine");
        all.edit_active(|profile| {
            profile.set_entry("a.big", true);
            profile.set_entry("folder", true);
            profile.set_entry("b.gpk", true);
            profile.move_entry("b.gpk", true);
            // The first can go no earlier and the last no later.
            profile.move_entry("a.big", true);
            profile.move_entry("folder", false);
            profile.move_entry("unknown", true);
        })
        .unwrap();
        assert_eq!(all.active_profile().entries, ["a.big", "b.gpk", "folder"]);
        all.edit_active(|profile| profile.set_entry("b.gpk", false))
            .unwrap();
        assert_eq!(all.active_profile().entries, ["a.big", "folder"]);
        assert!(all.active_profile().is_modded());
        // The standard playset never loads any.
        assert!(Profile::unmodded().entries.is_empty());
    }

    #[test]
    fn hidden_system_and_temporary_entries_are_not_listed() {
        let dir = tempfile::tempdir().unwrap();
        let custom = dir.path().join("custom");
        fs::create_dir_all(custom.join(".git")).unwrap();
        fs::create_dir_all(custom.join("Shockwave")).unwrap();
        fs::write(custom.join("~copy.big"), "t").unwrap();
        fs::write(custom.join("mod.big"), "m").unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_ATTRIBUTE_HIDDEN
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .attributes(0x2)
                .open(custom.join("hidden.big"))
                .unwrap();
        }
        let names: Vec<String> = list_custom(dir.path())
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        assert_eq!(names, ["mod.big", "Shockwave"]);
    }

    #[test]
    fn loads_custom_is_true_only_for_an_entry_that_is_there() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("custom")).unwrap();
        fs::write(dir.path().join("custom").join("on.big"), "x").unwrap();
        assert!(!loads_custom(dir.path(), &Profile::unmodded()));
        assert!(!loads_custom(dir.path(), &profile("p", &["gone.big"])));
        assert!(loads_custom(
            dir.path(),
            &profile("p", &["gone.big", "on.big"])
        ));
    }

    /// Everything below `root`, with the contents of the files.
    fn tree(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        for entry in fs::read_dir(root).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                out.push((path.clone(), Vec::new()));
                out.extend(tree(&path));
            } else {
                out.push((path.clone(), fs::read(&path).unwrap()));
            }
        }
        out.sort();
        out
    }

    #[test]
    fn a_mod_is_copied_in_and_a_name_clash_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let big = outside.path().join("Units.big");
        fs::write(&big, "new units").unwrap();
        let folder = outside.path().join("Shockwave");
        fs::create_dir_all(folder.join("Data").join("INI")).unwrap();
        fs::write(folder.join("Data").join("INI").join("a.ini"), "a").unwrap();
        let sources = tree(outside.path());
        // The custom folder is made when it is missing.
        assert_eq!(add_custom(dir.path(), &big), Ok("Units.big".into()));
        assert_eq!(add_custom(dir.path(), &folder), Ok("Shockwave".into()));
        let custom = dir.path().join("custom");
        assert_eq!(fs::read(custom.join("Units.big")).unwrap(), b"new units");
        assert_eq!(
            fs::read(
                custom
                    .join("Shockwave")
                    .join("Data")
                    .join("INI")
                    .join("a.ini")
            )
            .unwrap(),
            b"a"
        );
        assert_eq!(
            tree(outside.path()),
            sources,
            "the sources stay as they were"
        );
        // A clash, also in another case, is refused and leaves the player's entry alone.
        fs::write(custom.join("Units.big"), "the player's").unwrap();
        let before = tree(&custom);
        let upper = outside.path().join("UNITS.BIG");
        fs::rename(&big, &upper).unwrap();
        assert_eq!(
            add_custom(dir.path(), &upper),
            Err(AddError::Taken("UNITS.BIG".into()))
        );
        assert_eq!(
            add_custom(dir.path(), &folder),
            Err(AddError::Taken("Shockwave".into()))
        );
        assert_eq!(tree(&custom), before, "nothing in custom changed");
        // Not a mod: another file, a missing path, a folder that holds custom itself.
        let text = outside.path().join("readme.txt");
        fs::write(&text, "r").unwrap();
        assert_eq!(
            add_custom(dir.path(), &text),
            Err(AddError::NotAMod("readme.txt".into()))
        );
        assert!(matches!(
            add_custom(dir.path(), &outside.path().join("gone.big")),
            Err(AddError::Io(..))
        ));
        assert!(matches!(
            add_custom(dir.path(), dir.path()),
            Err(AddError::NotAMod(_))
        ));
        assert_eq!(tree(&custom), before, "nothing in custom changed");
    }
}
