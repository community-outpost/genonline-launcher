//! The Workbench: the official store packs a player can install or remove, and the sync that
//! makes the game folders match them.
//!
//! Which add-ons and map packs are on, and the order of the add-ons, belongs to the active
//! profile of the game (`profiles`). An add-on is downloaded once for the game while any profile
//! loads it, so switching profiles needs no download. Map packs are on until a profile turns them
//! off, a required one always, and the Maps folder holds the active profile's. Plugins are installed into the client's
//! version folder, which every profile shares, so they follow `packs\store.json` instead.
//! The EOS plugin follows the client settings that need it, and Easy Anti-Cheat locks it on. A
//! plugin installs only into the version folder of the client release its manifest names, whose
//! anti-cheat catalog lists its files.

use crate::{
    delivery::{
        Bucket, ContentKeys, DeliveryError,
        packs::{self, PackKind, PackRef},
    },
    game::{datapacks, detect::Game, layout, profiles::Profile, versions},
    platform::fsutil,
    settings::json::Channel,
    updater::Cancel,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

/// The plugin that carries the anti-cheat and the EOS P2P transport.
pub const EOS_PLUGIN: &str = "genonline_eos";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub kind: PackKind,
    pub installed: bool,
}

/// What the player chose in the Workbench, by `<game>/<pack>`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choices {
    #[serde(default)]
    pub items: BTreeMap<String, Choice>,
}

fn key(game: Game, name: &str) -> String {
    format!("{}/{name}", game.machine_name())
}

impl Choices {
    pub fn read(path: &Path) -> Self {
        fsutil::read_limited(path, 1 << 20)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn write(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fsutil::atomic_write(
            path,
            &serde_json::to_vec_pretty(self).map_err(io::Error::other)?,
        )
    }

    pub fn set(&mut self, game: Game, name: &str, kind: PackKind, installed: bool) {
        self.items
            .insert(key(game, name), Choice { kind, installed });
    }

    /// The add-ons of `game` the store ever offered the player, which the launcher owns in
    /// `data.include`, installed or not.
    pub fn addons(&self, game: Game) -> Vec<String> {
        let prefix = key(game, "");
        self.items
            .iter()
            .filter(|(_, choice)| choice.kind == PackKind::Addon)
            .filter_map(|(key, _)| key.strip_prefix(&prefix).map(str::to_owned))
            .collect()
    }

    /// The add-ons of `game` the player chose.
    pub fn chosen_addons(&self, game: Game) -> Vec<String> {
        self.addons(game)
            .into_iter()
            .filter(|name| {
                self.items
                    .get(&key(game, name))
                    .is_some_and(|c| c.installed)
            })
            .collect()
    }

    /// Whether a pack should be installed, where `eos` says what the client settings need of the
    /// EOS plugin.
    pub fn wanted(&self, game: Game, name: &str, kind: PackKind, eos: EosNeed) -> bool {
        if kind == PackKind::Plugin && name == EOS_PLUGIN && eos.locked {
            return true;
        }
        match self.items.get(&key(game, name)) {
            Some(choice) => choice.installed,
            None => match kind {
                PackKind::Maps => true,
                PackKind::Plugin => name == EOS_PLUGIN && eos.needed,
                PackKind::Data | PackKind::Addon => false,
            },
        }
    }
}

/// What the client settings ask of the EOS plugin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EosNeed {
    /// EOS P2P or Easy Anti-Cheat is on.
    pub needed: bool,
    /// Easy Anti-Cheat is the provider, so the plugin cannot be removed.
    pub locked: bool,
}

/// What the profiles of a game ask of the Workbench.
pub struct Wanted<'a> {
    /// The active profile: its add-ons and map packs are on.
    pub profile: &'a Profile,
    /// The add-ons any profile of the game loads, which stay downloaded.
    pub addons_in_use: &'a [String],
    /// The plugin choices, which every profile shares.
    pub choices: &'a Choices,
}

impl Wanted<'_> {
    /// Whether the pack is on in the active profile, which the row shows.
    fn on(&self, game: Game, pack: &PackRef, eos: EosNeed) -> bool {
        match pack.kind {
            PackKind::Maps => pack.required || self.profile.wants_map(&pack.name),
            PackKind::Addon => self.profile.addons.contains(&pack.name),
            PackKind::Data if pack.name == datapacks::COMMUNITY_PATCH => {
                self.profile.wants_community_patch()
            }
            PackKind::Plugin | PackKind::Data => {
                self.choices.wanted(game, &pack.name, pack.kind, eos)
            }
        }
    }

    /// Whether the pack belongs on disk: an add-on while any profile loads it.
    fn kept(&self, game: Game, pack: &PackRef, eos: EosNeed) -> bool {
        match pack.kind {
            PackKind::Addon => self.addons_in_use.contains(&pack.name),
            _ => self.on(game, pack, eos),
        }
    }
}

/// One row of the Workbench.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub kind: PackKind,
    pub title: String,
    pub summary: String,
    pub release: String,
    /// On in the active profile.
    pub installed: bool,
    pub locked: bool,
    /// The place of an add-on that is on in the profile's load order, from 0 (wins first).
    pub order: Option<usize>,
}

/// Where the store installs for one game and channel.
pub struct Targets<'a> {
    pub game: Game,
    pub channel: Channel,
    /// The launcher's game folder of the new client, `None` when it is not installed.
    pub game_folder: Option<&'a Path>,
    pub maps_dir: &'a Path,
    pub map_records: &'a Path,
    pub eos: EosNeed,
}

/// The store items of `game` on `channel`: the game's map packs and add-ons, and the channel's
/// plugins and community patch, whose release is the channel's. The add-ons that are on come
/// first, in the profile's load order, then the rest by title.
pub fn items(
    bucket: &dyn Bucket,
    keys: &ContentKeys,
    targets: &Targets,
    wanted: &Wanted,
) -> Result<Vec<Item>, DeliveryError> {
    let global = packs::read_global_index(bucket, keys, targets.game)?;
    let channel = match packs::read_index(bucket, keys, targets.game, targets.channel) {
        Ok(index) => index.packs,
        Err(DeliveryError::NotFound) => Vec::new(),
        Err(error) => return Err(error),
    };
    let mut items: Vec<Item> = global
        .packs
        .iter()
        .chain(channel.iter().filter(|pack| {
            pack.kind == PackKind::Plugin
                || pack.kind == PackKind::Data && pack.name == datapacks::COMMUNITY_PATCH
        }))
        .map(|pack| Item {
            name: pack.name.clone(),
            kind: pack.kind,
            title: pack.title.clone().unwrap_or_else(|| pack.name.clone()),
            summary: pack.summary.clone().unwrap_or_default(),
            release: pack.release.clone(),
            installed: wanted.on(targets.game, pack, targets.eos),
            locked: pack.required
                || pack.kind == PackKind::Plugin && pack.name == EOS_PLUGIN && targets.eos.locked,
            order: (pack.kind == PackKind::Addon)
                .then(|| wanted.profile.addons.iter().position(|a| *a == pack.name))
                .flatten(),
        })
        .collect();
    items.sort_by_key(|item| (item.order.unwrap_or(usize::MAX), item.title.to_lowercase()));
    Ok(items)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Synced {
    pub installed: Vec<String>,
    pub removed: Vec<String>,
}

/// The release of the client that the channel folder of `game_folder` shows, and its folder.
fn channel_release(game_folder: &Path, game: Game, channel: Channel) -> Option<(String, PathBuf)> {
    let version = versions::shown_version(game_folder, channel)?;
    let release = version.strip_prefix(&versions::client_folder_name(game, ""))?;
    Some((
        release.to_owned(),
        layout::versions_dir(game_folder).join(&version),
    ))
}

/// The installed releases of an add-on in `versions\`.
fn addon_folders(game_folder: &Path, name: &str) -> Vec<PathBuf> {
    fs::read_dir(layout::versions_dir(game_folder))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            datapacks::parse_folder_name(&entry.file_name().to_string_lossy())
                .is_some_and(|pack| pack.name == name)
        })
        .map(|entry| entry.path())
        .collect()
}

/// Makes the game folders match the profiles: the active profile's map packs, the add-ons any
/// profile loads and the channel's plugins install or go. The data packs of a channel are the
/// community patch's business.
pub fn sync(
    bucket: &dyn Bucket,
    keys: &ContentKeys,
    targets: &Targets,
    wanted: &Wanted,
    cancel: &Cancel,
) -> Result<Synced, DeliveryError> {
    let game = targets.game;
    let mut synced = Synced::default();
    let wanted = |pack: &PackRef| wanted.kept(game, pack, targets.eos);
    let maps = packs::sync_maps(
        bucket,
        keys,
        game,
        targets.maps_dir,
        targets.map_records,
        &|pack| wanted(pack),
        cancel,
    )?;
    synced
        .installed
        .extend(maps.installed.into_iter().map(|(name, _)| name));
    synced.removed.extend(maps.removed);
    let Some(game_folder) = targets.game_folder else {
        return Ok(synced);
    };
    let global = packs::read_global_index(bucket, keys, game)?;
    for pack in global
        .packs
        .iter()
        .filter(|pack| pack.kind == PackKind::Addon)
    {
        let archive = packs::data_archive(game_folder, &pack.name, &pack.release);
        if wanted(pack) {
            if !archive.is_file() {
                let manifest = packs::read_manifest(bucket, keys, game, pack)?;
                packs::install_data(bucket, &manifest, game_folder, cancel)?;
                synced.installed.push(pack.name.clone());
            }
        } else {
            for folder in addon_folders(game_folder, &pack.name) {
                fs::remove_dir_all(folder)?;
                synced.removed.push(pack.name.clone());
            }
        }
    }
    let Some((release, version_folder)) = channel_release(game_folder, game, targets.channel)
    else {
        return Ok(synced);
    };
    let index = match packs::read_index(bucket, keys, game, targets.channel) {
        Ok(index) => index,
        Err(DeliveryError::NotFound) => return Ok(synced),
        Err(error) => return Err(error),
    };
    let before = synced.installed.len() + synced.removed.len();
    for pack in index
        .packs
        .iter()
        .filter(|pack| pack.kind == PackKind::Plugin)
    {
        let present = version_folder.join("plugins").join(&pack.name).is_dir();
        if wanted(pack) {
            let manifest = packs::read_manifest(bucket, keys, game, pack)?;
            if manifest.client_release.as_deref() == Some(release.as_str())
                && packs::install_plugin(bucket, &manifest, &version_folder, cancel)? > 0
            {
                synced.installed.push(pack.name.clone());
            }
        } else if present {
            packs::remove_plugin(&version_folder, &pack.name)?;
            synced.removed.push(pack.name.clone());
        }
    }
    // Plugins belong to the version: the channel folder is a copy of it, so it is copied again.
    if synced.installed.len() + synced.removed.len() != before
        && let Some(version) = version_folder.file_name()
    {
        versions::point_channel(
            game_folder,
            game,
            targets.channel,
            &version.to_string_lossy(),
        )
        .map_err(|error| DeliveryError::Io(std::io::Error::other(error.to_string())))?;
    }
    Ok(synced)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_default_on_and_add_ons_and_plugins_wait_for_a_choice() {
        let mut choices = Choices::default();
        let game = Game::ZeroHour;
        let none = EosNeed::default();
        assert!(choices.wanted(game, "ladder", PackKind::Maps, none));
        assert!(!choices.wanted(game, "control_bar_pro", PackKind::Addon, none));
        assert!(!choices.wanted(game, "other_plugin", PackKind::Plugin, none));
        choices.set(game, "ladder", PackKind::Maps, false);
        choices.set(game, "control_bar_pro", PackKind::Addon, true);
        assert!(!choices.wanted(game, "ladder", PackKind::Maps, none));
        assert!(choices.wanted(game, "control_bar_pro", PackKind::Addon, none));
        assert!(!choices.wanted(Game::Generals, "control_bar_pro", PackKind::Addon, none));
        assert_eq!(choices.addons(game), ["control_bar_pro"]);
        assert_eq!(choices.chosen_addons(game), ["control_bar_pro"]);
        choices.set(game, "control_bar_pro", PackKind::Addon, false);
        assert_eq!(choices.addons(game), ["control_bar_pro"], "still owned");
        assert!(choices.chosen_addons(game).is_empty());
    }

    #[test]
    fn the_eos_plugin_follows_the_client_settings_and_easy_anti_cheat_locks_it() {
        let mut choices = Choices::default();
        let game = Game::ZeroHour;
        let needed = EosNeed {
            needed: true,
            locked: false,
        };
        let locked = EosNeed {
            needed: true,
            locked: true,
        };
        assert!(choices.wanted(game, EOS_PLUGIN, PackKind::Plugin, needed));
        assert!(!choices.wanted(game, EOS_PLUGIN, PackKind::Plugin, EosNeed::default()));
        choices.set(game, EOS_PLUGIN, PackKind::Plugin, false);
        assert!(!choices.wanted(game, EOS_PLUGIN, PackKind::Plugin, needed));
        assert!(choices.wanted(game, EOS_PLUGIN, PackKind::Plugin, locked));
    }

    #[test]
    fn choices_survive_a_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("packs").join("store.json");
        let mut choices = Choices::read(&path);
        assert_eq!(choices, Choices::default());
        choices.set(Game::Generals, "ladder", PackKind::Maps, false);
        choices.write(&path).unwrap();
        assert_eq!(Choices::read(&path), choices);
    }
}
