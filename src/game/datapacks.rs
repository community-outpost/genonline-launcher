//! Data packs: naming, the ordered `data.include` list and the removal of versions
//! nothing references.
//!
//! The baseline is `genonline_<game>@<version>.gpk` in the `data` folder of the client folder,
//! shipped with the client. Every other pack is a folder `<name>@<version>` of `versions` in the
//! game folder, with its archive `<name>.gpk` inside, so the file names carry no version. Nothing
//! loads because it is in a folder, only `data.include` decides, and the first listed pack wins.

use crate::{game::detect::Game, game::layout, settings::client};
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
};

/// The extension of every data pack, also of a BIG the launcher installs, so the retail scan for
/// `*.big` ignores the subtree.
pub const EXTENSION: &str = "gpk";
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

    pub fn folder_name(&self) -> String {
        layout::version_folder_name(&self.name, &self.version)
    }

    pub fn archive_name(&self) -> String {
        format!("{}.{EXTENSION}", self.name)
    }

    /// The same pack under any spelling, for comparing a file with a folder.
    fn key(&self) -> String {
        self.folder_name().to_ascii_lowercase()
    }
}

pub fn pack_archive(game_folder: &Path, pack: &PackName) -> PathBuf {
    layout::versions_dir(game_folder)
        .join(pack.folder_name())
        .join(pack.archive_name())
}

fn plain(part: &str) -> bool {
    !part.contains(['\\', '/', ':', '\0']) && part.trim() == part
}

pub fn parse_folder_name(folder_name: &str) -> Option<PackName> {
    let (name, version) = layout::split_version_folder(folder_name)?;
    (plain(name) && plain(version)).then(|| PackName {
        name: name.to_owned(),
        version: version.to_owned(),
    })
}

/// The pack an entry of `data.include` names, either as a baseline file or as the archive in its pack folder.
/// Any other entry gives `None`.
pub fn parse_entry(entry: &str) -> Option<PackName> {
    let mut parts = entry.rsplit(['\\', '/']);
    let file = parts.next()?;
    if let Some(pack) = parse_file_name(file) {
        return Some(pack);
    }
    let pack = parse_folder_name(parts.next()?)?;
    (file.eq_ignore_ascii_case(&pack.archive_name())).then_some(pack)
}

/// The version is whatever follows the last `@`.
/// A name without a version, another extension or a folder part is not a data pack file.
pub fn parse_file_name(file_name: &str) -> Option<PackName> {
    let stem = file_name
        .strip_suffix(".gpk")
        .or_else(|| file_name.strip_suffix(".GPK"))?;
    let (name, version) = stem.rsplit_once(VERSION_SEPARATOR)?;
    (!name.is_empty() && !version.is_empty() && plain(name) && plain(version)).then(|| PackName {
        name: name.to_owned(),
        version: version.to_owned(),
    })
}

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
    pub baseline_version: String,
    pub community_patch: Option<String>,
    /// The Workbench add-ons the player chose, loaded before the baseline so they win its files.
    pub addons: Vec<PackName>,
}

/// The ordered `data.include` entries (absolute paths): user packs first, then the baseline of
/// the client folder, then the community patch. Every pack but the baseline is in `versions` of
/// `game_folder`.
pub fn include_list(
    game: Game,
    client_folder: &Path,
    game_folder: &Path,
    selection: &Selection,
) -> Vec<String> {
    let patch = selection.community_patch.as_ref().map(|version| PackName {
        name: COMMUNITY_PATCH.to_owned(),
        version: version.clone(),
    });
    let path = |pack: &PackName| {
        if pack.name == baseline(game, &selection.baseline_version).name {
            layout::data_dir(client_folder).join(pack.file_name())
        } else {
            pack_archive(game_folder, pack)
        }
        .to_string_lossy()
        .into_owned()
    };
    selection
        .user
        .iter()
        .cloned()
        .chain(selection.addons.iter().cloned())
        .chain([baseline(game, &selection.baseline_version)])
        .chain(patch)
        .map(|pack| path(&pack))
        .collect()
}

/// A pack the launcher manages itself: a baseline, the community patch or an add-on of the Arms
/// Dealer (`addons`). Everything else in `data\` and in `data.include` belongs to the player.
fn is_owned(name: &str, addons: &[String]) -> bool {
    name == COMMUNITY_PATCH || name.starts_with("genonline_") || addons.iter().any(|a| a == name)
}

/// The entries the launcher does not manage stay in front of its own packs.
pub fn user_entries(existing: &[String], addons: &[String]) -> Vec<String> {
    existing
        .iter()
        .filter(|entry| parse_entry(entry).is_none_or(|pack| !is_owned(&pack.name, addons)))
        .cloned()
        .collect()
}

/// By the numbers first, then by text, so equal numbers still order the same way every time.
pub(crate) fn cmp_versions(a: &str, b: &str) -> std::cmp::Ordering {
    version_key(a).cmp(&version_key(b)).then_with(|| a.cmp(b))
}

/// The numbers of a version in order, so `1.10` is above `1.9`.
pub(crate) fn version_key(version: &str) -> Vec<u64> {
    version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

/// The community patch release a channel loads: `recorded`, the one its feed installed, while it
/// is on disk, else the newest installed one.
pub fn community_patch_release(game_folder: &Path, recorded: Option<String>) -> Option<String> {
    recorded
        .filter(|release| {
            pack_archive(
                game_folder,
                &PackName {
                    name: COMMUNITY_PATCH.to_owned(),
                    version: release.clone(),
                },
            )
            .is_file()
        })
        .or_else(|| newest(game_folder, COMMUNITY_PATCH))
}

/// Every installed version of the pack `name`, newest first.
pub fn installed_versions(game_folder: &Path, name: &str) -> Vec<String> {
    let mut versions: Vec<String> = fs::read_dir(layout::versions_dir(game_folder))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| parse_folder_name(&entry.file_name().to_string_lossy()))
        .filter(|pack| pack.name == name && pack_archive(game_folder, pack).is_file())
        .map(|pack| pack.version)
        .collect();
    versions.sort_by(|a, b| cmp_versions(b, a));
    versions
}

pub fn newest(game_folder: &Path, name: &str) -> Option<String> {
    fs::read_dir(layout::versions_dir(game_folder))
        .ok()?
        .flatten()
        .filter_map(|entry| parse_folder_name(&entry.file_name().to_string_lossy()))
        .filter(|pack| pack.name == name && pack_archive(game_folder, pack).is_file())
        .map(|pack| pack.version)
        .max_by(|a, b| cmp_versions(a, b))
}

/// Deletes the managed packs that neither the new nor the old `data.include` names, so the previous version stays until the next launch.
/// A crash in the middle of an update therefore still leaves a working set. `keep` are packs
/// another channel loads, which stay too.
/// The change never happens while the game runs.
#[allow(clippy::too_many_arguments)]
pub fn apply_include(
    settings: &Path,
    client_folder: &Path,
    game_folder: &Path,
    include: &[String],
    exclude: &[String],
    addons: &[String],
    keep: &[PackName],
    game_running: bool,
) -> io::Result<Vec<PathBuf>> {
    let previous = client::read_data_include(settings).unwrap_or_default();
    client::save_data_lists(settings, include, Some(exclude), game_running)?;
    let referenced: HashSet<String> = include
        .iter()
        .chain(&previous)
        .filter_map(|entry| parse_entry(entry))
        .chain(keep.iter().cloned())
        .map(|pack| pack.key())
        .collect();
    let mut removed = Vec::new();
    for entry in fs::read_dir(layout::data_dir(client_folder))?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if parse_file_name(&name)
            .is_some_and(|pack| is_owned(&pack.name, addons) && !referenced.contains(&pack.key()))
            && fs::remove_file(entry.path()).is_ok()
        {
            removed.push(entry.path());
        }
    }
    // A client version of `versions` has no archive of its own name, so only packs go.
    for entry in fs::read_dir(layout::versions_dir(game_folder))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        if parse_folder_name(&name).is_some_and(|pack| {
            is_owned(&pack.name, addons)
                && !referenced.contains(&pack.key())
                && pack_archive(game_folder, &pack).is_file()
        }) && fs::remove_dir_all(entry.path()).is_ok()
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
        let client = folder.join("live");
        let selection = Selection {
            user: vec![pack("mod~look", "3"), pack("mod~maps", "1")],
            baseline_version: "2026.11.0".into(),
            community_patch: Some("1.2".into()),
            addons: Vec::new(),
        };
        let list = include_list(Game::ZeroHour, &client, folder, &selection);
        let packs: Vec<_> = list
            .iter()
            .map(|entry| parse_entry(entry).unwrap())
            .collect();
        assert_eq!(
            packs,
            [
                pack("mod~look", "3"),
                pack("mod~maps", "1"),
                pack("genonline_zerohour", "2026.11.0"),
                pack("community_patch", "1.2"),
            ]
        );
        // The baseline ships with the client, and every other pack is a folder of `versions`.
        assert_eq!(list[2], r"C:\g\live\data\genonline_zerohour@2026.11.0.gpk");
        assert_eq!(list[0], r"C:\g\versions\mod~look@3\mod~look.gpk");
        assert_eq!(
            list[3],
            r"C:\g\versions\community_patch@1.2\community_patch.gpk"
        );
    }

    #[test]
    fn an_entry_is_a_baseline_file_or_the_archive_in_its_folder() {
        assert_eq!(
            parse_entry(r"C:\x\versions\community_patch@1.0.2\community_patch.gpk"),
            Some(pack("community_patch", "1.0.2"))
        );
        assert_eq!(
            parse_entry(r"C:\x\data\genonline_zerohour@2026.11.0.gpk"),
            Some(pack("genonline_zerohour", "2026.11.0"))
        );
        for bad in [
            r"C:\x\versions\community_patch@1\other.gpk",
            r"C:\x\versions\community_patch\community_patch.gpk",
            "custom.gpk",
            "",
        ] {
            assert_eq!(parse_entry(bad), None, "{bad}");
        }
        assert_eq!(parse_folder_name("a@1").unwrap().archive_name(), "a.gpk");
    }

    fn make_pack(root: &Path, name: &str, version: &str) -> PathBuf {
        let archive = pack_archive(root, &pack(name, version));
        fs::create_dir_all(archive.parent().unwrap()).unwrap();
        fs::write(&archive, b"x").unwrap();
        archive
    }

    #[test]
    fn the_newest_version_of_a_pack_is_found() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(newest(dir.path(), COMMUNITY_PATCH), None);
        make_pack(dir.path(), "community_patch", "1.9");
        make_pack(dir.path(), "community_patch", "1.10");
        make_pack(dir.path(), "other", "9");
        // A folder without its archive is not a pack, and a client version is not one either.
        fs::create_dir_all(layout::versions_dir(dir.path()).join("community_patch@2.0")).unwrap();
        fs::create_dir_all(layout::versions_dir(dir.path()).join("genonline_zerohour@9")).unwrap();
        assert_eq!(newest(dir.path(), COMMUNITY_PATCH).as_deref(), Some("1.10"));
    }

    #[test]
    fn a_players_entries_and_files_are_never_managed() {
        let dir = tempfile::tempdir().unwrap();
        let client = dir.path().join("live");
        let data = layout::data_dir(&client);
        fs::create_dir_all(&data).unwrap();
        for file in ["mod~look@3.gpk", "genonline_zerohour@1.gpk"] {
            fs::write(data.join(file), b"x").unwrap();
        }
        let client_version = layout::versions_dir(dir.path()).join("genonline_zerohour@2026.11.1");
        fs::create_dir_all(&client_version).unwrap();
        fs::write(client_version.join("genonline_zerohour.exe"), b"x").unwrap();
        let existing = vec![
            r"C:\x\mod~look@3.gpk".to_owned(),
            r"C:\x\genonline_generals@1.gpk".to_owned(),
            r"C:\x\versions\community_patch@2\community_patch.gpk".to_owned(),
            "custom.gpk".to_owned(),
        ];
        assert_eq!(
            user_entries(&existing, &[]),
            [r"C:\x\mod~look@3.gpk", "custom.gpk"]
        );
        let settings = dir.path().join("settings.client.json");
        apply_include(&settings, &client, dir.path(), &[], &[], &[], &[], false).unwrap();
        assert!(
            data.join("mod~look@3.gpk").is_file(),
            "a player's pack stays"
        );
        assert!(!data.join("genonline_zerohour@1.gpk").exists());
        assert!(
            client_version.join("genonline_zerohour.exe").is_file(),
            "a client version is not a pack"
        );
    }

    #[test]
    fn an_update_keeps_the_previous_version_until_the_next_one() {
        let dir = tempfile::tempdir().unwrap();
        let client = dir.path().join("live");
        fs::create_dir_all(layout::data_dir(&client)).unwrap();
        let archives: Vec<PathBuf> = ["1", "2", "3"]
            .iter()
            .map(|version| make_pack(dir.path(), "community_patch", version))
            .collect();
        fs::write(layout::versions_dir(dir.path()).join("notes.txt"), b"x").unwrap();
        let settings = dir.path().join("settings.client.json");
        let entry = |index: usize| archives[index].display().to_string();
        let folder = |index: usize| archives[index].parent().unwrap().to_path_buf();

        // Version 1 was listed before, so it stays as the previous version while 3 is removed.
        client::save_data_lists(&settings, &[entry(0)], None, false).unwrap();
        let removed = apply_include(
            &settings,
            &client,
            dir.path(),
            &[entry(1)],
            &[],
            &[],
            &[],
            false,
        )
        .unwrap();
        assert_eq!(removed, [folder(2)]);
        assert!(archives[0].is_file());

        // On the next launch, 1 is no longer the previous version and is removed, unless the
        // other channel loads it.
        let other = [pack("community_patch", "1")];
        let removed = apply_include(
            &settings,
            &client,
            dir.path(),
            &[entry(1)],
            &[],
            &[],
            &other,
            false,
        )
        .unwrap();
        assert!(removed.is_empty(), "the other channel's release stays");
        let removed = apply_include(
            &settings,
            &client,
            dir.path(),
            &[entry(1)],
            &[],
            &[],
            &[],
            false,
        )
        .unwrap();
        assert_eq!(removed, [folder(0)]);
        assert!(layout::versions_dir(dir.path()).join("notes.txt").is_file());
        assert!(
            apply_include(
                &settings,
                &client,
                dir.path(),
                &[entry(1)],
                &[],
                &[],
                &[],
                true
            )
            .is_err()
        );
    }
}
