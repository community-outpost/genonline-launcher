//! Read side of the managed-file inventory (porting spec 11.1, `GameContentInventoryService`).
//!
//! `<game dir>\.generalsonline-files.json` lists every file the updater placed, as
//! `{"files":[{"root":"install"|"documents","path":"a/b/c"}]}`. This phase only reads it (to
//! find managed maps that went missing); the updater phase writes it.

use crate::fsutil;
use serde::{Deserialize, Deserializer, Serialize};
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = ".generalsonline-files.json";
pub const INSTALL_ROOT: &str = "install";
pub const DOCUMENTS_ROOT: &str = "documents";
const MAXIMUM_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedGameFile {
    #[serde(alias = "Root", default)]
    pub root: String,
    #[serde(alias = "Path", default)]
    pub path: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameContentInventory {
    #[serde(alias = "Files", default, deserialize_with = "null_as_empty")]
    pub files: Vec<ManagedGameFile>,
}

/// `"files": null` is an empty list (`inventory.Files ?? []`).
fn null_as_empty<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<ManagedGameFile>, D::Error> {
    Ok(Option::<Vec<ManagedGameFile>>::deserialize(deserializer)?.unwrap_or_default())
}

pub fn inventory_path(install_dir: &Path) -> PathBuf {
    install_dir.join(FILE_NAME)
}

/// `Load`: a missing, unreadable or malformed file is "no inventory".
pub fn load(install_dir: &Path) -> Option<GameContentInventory> {
    let bytes = fsutil::read_limited(&inventory_path(install_dir), MAXIMUM_BYTES).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// `NormalizePath`: `/` separators, no leading or trailing `/`.
pub fn normalize_path(path: &str) -> String {
    path.replace('\\', "/").trim_matches('/').to_owned()
}

/// `IsSafeRelativePath`: not blank, not ".", not rooted, no `..` segment.
pub fn is_safe_relative_path(path: &str) -> bool {
    !path.trim().is_empty()
        && path != "."
        && !fsutil::is_path_rooted(path)
        && !path
            .split(['/', '\\'])
            .filter(|segment| !segment.is_empty())
            .any(|segment| segment == "..")
}

/// `IsInMapsDirectory`: `Maps` itself or anything below it, case-insensitively.
pub fn is_in_maps_directory(path: &str) -> bool {
    let normalized = normalize_path(path).to_ascii_lowercase();
    normalized == "maps" || normalized.starts_with("maps/")
}

/// `TryResolveRelativePath`: the path below `root`, or `None` if it is unsafe, leaves `root`
/// or passes through a reparse point.
pub fn try_resolve_relative_path(root: &Path, path: &str) -> Option<PathBuf> {
    if !is_safe_relative_path(path) {
        return None;
    }
    let resolved = fsutil::resolve_below(root, &normalize_path(path)).ok()?;
    fsutil::ensure_no_reparse_below(root, &resolved).ok()?;
    Some(resolved)
}

fn is_managed_map(file: &ManagedGameFile) -> bool {
    file.root.eq_ignore_ascii_case(DOCUMENTS_ROOT) && is_in_maps_directory(&file.path)
}

/// `FindMissingManagedMapFiles`: inventory entries under `documents/Maps` whose file is gone.
pub fn find_missing_managed_map_files(
    install_dir: &Path,
    documents_dir: &Path,
) -> Vec<ManagedGameFile> {
    let Some(inventory) = load(install_dir) else {
        return Vec::new();
    };
    inventory
        .files
        .into_iter()
        .filter(is_managed_map)
        .filter(|file| {
            try_resolve_relative_path(documents_dir, &file.path).is_some_and(|path| !path.is_file())
        })
        .collect()
}

/// How many map files the inventory tracks (for the summary line).
pub fn managed_map_file_count(install_dir: &Path) -> usize {
    load(install_dir).map_or(0, |inventory| {
        inventory.files.iter().filter(|f| is_managed_map(f)).count()
    })
}

/// Entries in the inventory, any root.
pub fn tracked_file_count(install_dir: &Path) -> usize {
    load(install_dir).map_or(0, |inventory| inventory.files.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write_inventory(game: &Path, json: &str) {
        fs::write(inventory_path(game), json).unwrap();
    }

    #[test]
    fn missing_managed_maps_are_found() {
        let game = tempfile::tempdir().unwrap();
        let docs = tempfile::tempdir().unwrap();
        fs::create_dir_all(docs.path().join("Maps/Present")).unwrap();
        fs::write(docs.path().join("Maps/Present/p.map"), "x").unwrap();
        fs::create_dir_all(docs.path().join("Maps/DirNotFile.map")).unwrap();
        write_inventory(
            game.path(),
            r#"{"files":[
                {"root":"documents","path":"Maps/Present/p.map"},
                {"root":"documents","path":"Maps/Gone/g.map"},
                {"root":"documents","path":"maps\\Gone2\\g2.map"},
                {"root":"Documents","path":"Maps/DirNotFile.map"},
                {"root":"documents","path":"Data/Other.ini"},
                {"root":"install","path":"Maps/NotDocuments.map"},
                {"root":"documents","path":"Maps/../escape.map"},
                {"root":"documents","path":"/Maps/rooted.map"},
                {"root":"documents","path":"C:\\Maps\\drive.map"}
            ]}"#,
        );
        let missing = find_missing_managed_map_files(game.path(), docs.path());
        let paths: Vec<&str> = missing.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "Maps/Gone/g.map",
                "maps\\Gone2\\g2.map",
                "Maps/DirNotFile.map"
            ]
        );
        assert_eq!(managed_map_file_count(game.path()), 6);
        assert_eq!(tracked_file_count(game.path()), 9);
    }

    #[test]
    fn no_inventory_means_nothing_missing() {
        let game = tempfile::tempdir().unwrap();
        let docs = tempfile::tempdir().unwrap();
        assert!(load(game.path()).is_none());
        assert!(find_missing_managed_map_files(game.path(), docs.path()).is_empty());
        write_inventory(game.path(), "{ not json");
        assert!(load(game.path()).is_none());
        assert_eq!(managed_map_file_count(game.path()), 0);
    }

    #[test]
    fn property_names_are_case_insensitive_and_null_files_are_empty() {
        let game = tempfile::tempdir().unwrap();
        write_inventory(
            game.path(),
            r#"{"Files":[{"Root":"install","Path":"a.big"}]}"#,
        );
        assert_eq!(
            load(game.path()).unwrap().files,
            vec![ManagedGameFile {
                root: "install".into(),
                path: "a.big".into()
            }]
        );
        write_inventory(game.path(), r#"{"files":null}"#);
        assert!(load(game.path()).unwrap().files.is_empty());
    }

    #[test]
    fn path_rules() {
        for ok in ["a", "a/b", "a\\b", "Maps/x.map", "a/./b"] {
            assert!(is_safe_relative_path(ok), "{ok}");
        }
        for bad in [
            "", "  ", ".", "..", "a/../b", "a\\..\\b", "/a", "\\a", "C:\\a", "C:a",
        ] {
            assert!(!is_safe_relative_path(bad), "{bad}");
        }
        assert!(is_in_maps_directory("Maps"));
        assert!(is_in_maps_directory("/MAPS/x/y.map/"));
        assert!(!is_in_maps_directory("Mapsx/y"));
        assert!(!is_in_maps_directory("Data/Maps/y"));
        assert_eq!(normalize_path("\\a\\b/"), "a/b");
    }

    #[test]
    fn resolution_stays_inside_the_root() {
        let root = tempfile::tempdir().unwrap();
        let resolved = try_resolve_relative_path(root.path(), "Maps/a/b.map").unwrap();
        assert!(fsutil::is_strictly_within(root.path(), &resolved));
        assert_eq!(try_resolve_relative_path(root.path(), "a/../../x"), None);
        assert_eq!(try_resolve_relative_path(root.path(), "."), None);
    }
}
