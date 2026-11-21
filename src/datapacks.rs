//! Data packs in the game folder (S4, S4b, S17): naming, the ordered `data.include` list and the
//! removal of versions nothing references.
//!
//! Every file of `<game folder>\data\` is `<name>@<version>.gpk`. The baseline is
//! `genonline_<game>@<version>.gpk`, shipped with the client. Nothing loads because it is in the
//! folder, only `data.include` decides, and the first listed pack wins.

use crate::{detect::Game, layout, settings::client};
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
};

/// The extension of every data pack, also of a BIG the launcher installs, so the retail scan for
/// `*.big` ignores the subtree.
pub const EXTENSION: &str = "gpk";
/// Separates the name from the version in a file name.
pub const VERSION_SEPARATOR: char = '@';
/// The pinned community patch, `community_patch@<version>.gpk`.
pub const COMMUNITY_PATCH: &str = "community_patch";

/// A data pack file name taken apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackName {
    pub name: String,
    pub version: String,
}

impl PackName {
    pub fn file_name(&self) -> String {
        format!(
            "{}{VERSION_SEPARATOR}{}.{EXTENSION}",
            self.name, self.version
        )
    }
}

/// `<name>@<version>.gpk` as a [`PackName`]. The version is whatever follows the last `@`. A name
/// without a version, another extension or a folder part is not a data pack file.
pub fn parse_file_name(file_name: &str) -> Option<PackName> {
    let stem = file_name
        .strip_suffix(".gpk")
        .or_else(|| file_name.strip_suffix(".GPK"))?;
    let (name, version) = stem.rsplit_once(VERSION_SEPARATOR)?;
    let plain = |part: &str| {
        !part.is_empty() && !part.contains(['\\', '/', ':', '\0']) && part.trim() == part
    };
    (plain(name) && plain(version)).then(|| PackName {
        name: name.to_owned(),
        version: version.to_owned(),
    })
}

/// The baseline of a game: `genonline_<game>@<version>.gpk`.
pub fn baseline(game: Game, version: &str) -> PackName {
    PackName {
        name: format!("genonline_{}", game.machine_name()),
        version: version.to_owned(),
    }
}

/// The packs the launcher wants loaded, as installed in `data\`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    /// Packs of the player and of user added sources, highest priority first.
    pub user: Vec<PackName>,
    /// The version of the baseline that ships with the client.
    pub baseline_version: String,
    /// The community patch, when it is enabled.
    pub community_patch: Option<String>,
}

/// The ordered `data.include` entries (absolute paths): user packs first, then the baseline,
/// then the community patch.
pub fn include_list(game: Game, game_folder: &Path, selection: &Selection) -> Vec<String> {
    let data = layout::data_dir(game_folder);
    let patch = selection.community_patch.as_ref().map(|version| PackName {
        name: COMMUNITY_PATCH.to_owned(),
        version: version.clone(),
    });
    selection
        .user
        .iter()
        .cloned()
        .chain([baseline(game, &selection.baseline_version)])
        .chain(patch)
        .map(|pack| data.join(pack.file_name()).to_string_lossy().into_owned())
        .collect()
}

/// A pack the launcher manages itself: a baseline or the community patch. Everything else in
/// `data\` and in `data.include` belongs to the player.
fn is_owned(name: &str) -> bool {
    name == COMMUNITY_PATCH || name.starts_with("genonline_")
}

/// The entries of an existing `data.include` that the launcher does not manage, in their order.
/// They stay in front of the launcher's own packs.
pub fn user_entries(existing: &[String]) -> Vec<String> {
    existing
        .iter()
        .filter(|entry| {
            entry
                .rsplit(['\\', '/'])
                .next()
                .and_then(parse_file_name)
                .is_none_or(|pack| !is_owned(&pack.name))
        })
        .cloned()
        .collect()
}

/// The numbers of a version in order, so `1.10` is above `1.9`.
fn version_key(version: &str) -> Vec<u64> {
    version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

/// The highest version of the pack `name` in `<game folder>\data\`.
pub fn newest(game_folder: &Path, name: &str) -> Option<String> {
    fs::read_dir(layout::data_dir(game_folder))
        .ok()?
        .flatten()
        .filter_map(|entry| parse_file_name(&entry.file_name().to_string_lossy()))
        .filter(|pack| pack.name == name)
        .map(|pack| pack.version)
        .max_by(|a, b| version_key(a).cmp(&version_key(b)).then_with(|| a.cmp(b)))
}

/// Writes `include` into `data.include` and deletes the managed data pack versions (baselines and
/// the community patch) that neither the new nor the old list names, so the previous version stays until the next launch and a crash in
/// the middle of an update still has a working set. Returns the deleted files. Never while the
/// game runs.
pub fn apply_include(
    settings: &Path,
    game_folder: &Path,
    include: &[String],
    game_running: bool,
) -> io::Result<Vec<PathBuf>> {
    let previous = client::read_data_include(settings).unwrap_or_default();
    client::save_data_lists(settings, include, None, game_running)?;
    let referenced: HashSet<String> = include
        .iter()
        .chain(&previous)
        .filter_map(|entry| entry.rsplit(['\\', '/']).next())
        .map(str::to_ascii_lowercase)
        .collect();
    let mut removed = Vec::new();
    for entry in fs::read_dir(layout::data_dir(game_folder))?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if parse_file_name(&name).is_some_and(|pack| is_owned(&pack.name))
            && !referenced.contains(&name.to_ascii_lowercase())
            && fs::remove_file(entry.path()).is_ok()
        {
            removed.push(entry.path());
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(name: &str, version: &str) -> PackName {
        PackName {
            name: name.to_owned(),
            version: version.to_owned(),
        }
    }

    #[test]
    fn file_names_carry_their_version() {
        assert_eq!(
            parse_file_name("genonline_zerohour@2026.11.0.gpk"),
            Some(pack("genonline_zerohour", "2026.11.0"))
        );
        assert_eq!(
            parse_file_name("src~name@1.gpk"),
            Some(pack("src~name", "1"))
        );
        for bad in ["a.gpk", "a@1.big", "@1.gpk", "a@.gpk", "x\\a@1.gpk", "a@1"] {
            assert_eq!(parse_file_name(bad), None, "{bad}");
        }
        assert_eq!(
            baseline(Game::Generals, "2026.11.0").file_name(),
            "genonline_generals@2026.11.0.gpk"
        );
    }

    #[test]
    fn user_packs_come_first_then_the_baseline_then_the_community_patch() {
        let folder = Path::new(r"C:\g");
        let selection = Selection {
            user: vec![pack("mod~look", "3"), pack("mod~maps", "1")],
            baseline_version: "2026.11.0".into(),
            community_patch: Some("1.2".into()),
        };
        let list = include_list(Game::ZeroHour, folder, &selection);
        let names: Vec<_> = list
            .iter()
            .map(|entry| entry.rsplit('\\').next().unwrap().to_owned())
            .collect();
        assert_eq!(
            names,
            [
                "mod~look@3.gpk",
                "mod~maps@1.gpk",
                "genonline_zerohour@2026.11.0.gpk",
                "community_patch@1.2.gpk"
            ]
        );
        assert!(list[0].starts_with(r"C:\g\data\"));
    }

    #[test]
    fn the_newest_version_of_a_pack_is_found() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(newest(dir.path(), COMMUNITY_PATCH), None);
        let data = layout::data_dir(dir.path());
        fs::create_dir_all(&data).unwrap();
        for file in [
            "community_patch@1.9.gpk",
            "community_patch@1.10.gpk",
            "other@9.gpk",
        ] {
            fs::write(data.join(file), b"x").unwrap();
        }
        assert_eq!(newest(dir.path(), COMMUNITY_PATCH).as_deref(), Some("1.10"));
    }

    #[test]
    fn a_players_entries_and_files_are_never_managed() {
        let dir = tempfile::tempdir().unwrap();
        let data = layout::data_dir(dir.path());
        fs::create_dir_all(&data).unwrap();
        for file in ["mod~look@3.gpk", "genonline_zerohour@1.gpk"] {
            fs::write(data.join(file), b"x").unwrap();
        }
        let existing = vec![
            r"C:\x\mod~look@3.gpk".to_owned(),
            r"C:\x\genonline_generals@1.gpk".to_owned(),
            r"C:\x\community_patch@2.gpk".to_owned(),
            "custom.gpk".to_owned(),
        ];
        assert_eq!(
            user_entries(&existing),
            [r"C:\x\mod~look@3.gpk", "custom.gpk"]
        );
        let settings = dir.path().join("settings.client.json");
        apply_include(&settings, dir.path(), &[], false).unwrap();
        assert!(
            data.join("mod~look@3.gpk").is_file(),
            "a player's pack stays"
        );
        assert!(!data.join("genonline_zerohour@1.gpk").exists());
    }

    #[test]
    fn an_update_keeps_the_previous_version_until_the_next_one() {
        let dir = tempfile::tempdir().unwrap();
        let data = layout::data_dir(dir.path());
        fs::create_dir_all(&data).unwrap();
        for file in [
            "community_patch@1.gpk",
            "community_patch@2.gpk",
            "community_patch@3.gpk",
            "notes.txt",
        ] {
            fs::write(data.join(file), b"x").unwrap();
        }
        let settings = dir.path().join("settings.client.json");
        let entry = |v: &str| {
            data.join(format!("community_patch@{v}.gpk"))
                .display()
                .to_string()
        };

        // 1 was listed, 2 replaces it: 3 is unreferenced and goes, 1 stays as the previous.
        client::save_data_lists(&settings, &[entry("1")], None, false).unwrap();
        let removed = apply_include(&settings, dir.path(), &[entry("2")], false).unwrap();
        assert_eq!(removed, [data.join("community_patch@3.gpk")]);
        assert!(data.join("community_patch@1.gpk").is_file());

        // The next launch lists 2 again: 1 is no longer the previous one.
        let removed = apply_include(&settings, dir.path(), &[entry("2")], false).unwrap();
        assert_eq!(removed, [data.join("community_patch@1.gpk")]);
        assert!(data.join("notes.txt").is_file());
        assert!(apply_include(&settings, dir.path(), &[entry("2")], true).is_err());
    }
}
