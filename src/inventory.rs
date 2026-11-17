//! The managed-file inventory (porting spec 11.1, `GameContentInventoryService`).
//!
//! `<game dir>\.generalsonline-files.json` lists every file the updater placed, as
//! `{"files":[{"root":"install"|"documents","path":"a/b/c"}]}`. The home and diagnostics read
//! it (managed maps that went missing); the updater writes it (`to_json`, byte-compatible with
//! the C# `Save`) and uses it to find files a previous release owned (`obsolete_entries`).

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

/// [`load`] through a held folder ([`fsutil::HeldRoot`]): the file is opened relative to the held
/// handle, never through the folder's path, and is no link.
pub fn load_held(install_dir: &fsutil::HeldRoot) -> Option<GameContentInventory> {
    let bytes = install_dir.read(Path::new(FILE_NAME), MAXIMUM_BYTES).ok()?;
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

/// `GetKey`: `root:normalized path`, compared case-insensitively (lower-cased here).
pub fn key(file: &ManagedGameFile) -> String {
    format!("{}:{}", file.root, normalize_path(&file.path)).to_lowercase()
}

/// `TryGetRelativePath` + `IsSafeRelativePath`: the `/`-separated path of `path` below `root`, or
/// `None` when it is not strictly inside (case-insensitive, lexical).
pub fn relative_below(root: &Path, path: &Path) -> Option<String> {
    let root = fsutil::normalize_lexical(root);
    let path = fsutil::normalize_lexical(path);
    if !fsutil::is_strictly_within(&root, &path) {
        return None;
    }
    let depth = root.components().count();
    let parts: Vec<String> = path
        .components()
        .skip(depth)
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let relative = parts.join("/");
    is_safe_relative_path(&relative).then_some(relative)
}

/// `CreateEntry`: the documents root wins when the destination is below both roots.
pub fn create_entry(
    destination: &Path,
    install_dir: &Path,
    documents_dir: &Path,
) -> Option<ManagedGameFile> {
    relative_below(documents_dir, destination)
        .map(|path| (DOCUMENTS_ROOT, path))
        .or_else(|| relative_below(install_dir, destination).map(|path| (INSTALL_ROOT, path)))
        .map(|(root, path)| ManagedGameFile {
            root: root.to_owned(),
            path: normalize_path(&path),
        })
}

/// `StringComparer.OrdinalIgnoreCase`: compares the upper-cased characters.
pub fn cmp_ordinal_ignore_case(a: &str, b: &str) -> std::cmp::Ordering {
    let upper = |c: char| c.to_uppercase().next().unwrap_or(c);
    a.chars().map(upper).cmp(b.chars().map(upper))
}

/// `Save`'s ordering: deduplicated by key (first wins), sorted by root then path, both
/// case-insensitively.
pub fn canonical(files: impl IntoIterator<Item = ManagedGameFile>) -> Vec<ManagedGameFile> {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<ManagedGameFile> = files
        .into_iter()
        .filter(|file| seen.insert(key(file)))
        .collect();
    out.sort_by(|a, b| {
        cmp_ordinal_ignore_case(&a.root, &b.root)
            .then_with(|| cmp_ordinal_ignore_case(&a.path, &b.path))
    });
    out
}

/// The exact text `JsonSerializer.Serialize(inventory, WriteIndented = true)` produces on Windows:
/// two-space indentation, CRLF line breaks, no trailing newline, and the default
/// `JavaScriptEncoder` escaping (non-ASCII and the HTML-sensitive characters as upper-case
/// `\uXXXX`).
pub fn to_json(files: impl IntoIterator<Item = ManagedGameFile>) -> String {
    const NL: &str = "\r\n";
    let files = canonical(files);
    if files.is_empty() {
        return format!("{{{NL}  \"files\": []{NL}}}");
    }
    let mut out = format!("{{{NL}  \"files\": [{NL}");
    for (index, file) in files.iter().enumerate() {
        out.push_str(&format!(
            "    {{{NL}      \"root\": {},{NL}      \"path\": {}{NL}    }}",
            json_string(&file.root),
            json_string(&file.path)
        ));
        if index + 1 < files.len() {
            out.push(',');
        }
        out.push_str(NL);
    }
    out.push_str(&format!("  ]{NL}}}"));
    out
}

/// A JSON string literal with System.Text.Json's default escaping.
fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ' '..='~' if !matches!(c, '"' | '&' | '\'' | '+' | '<' | '>' | '`') => out.push(c),
            _ => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04X}"));
                }
            }
        }
    }
    out.push('"');
    out
}

/// Entries of `previous` that are not in `current` (`RemoveObsolete`'s selection).
pub fn obsolete_entries(
    previous: &GameContentInventory,
    current: &[ManagedGameFile],
) -> Vec<ManagedGameFile> {
    let current: std::collections::HashSet<String> = current.iter().map(key).collect();
    previous
        .files
        .iter()
        .filter(|file| !current.contains(&key(file)))
        .cloned()
        .collect()
}

/// `GetRoot`: the directory for an entry's root name.
pub fn root_dir<'a>(
    file: &ManagedGameFile,
    install_dir: &'a Path,
    documents_dir: &'a Path,
) -> Option<&'a Path> {
    if file.root.eq_ignore_ascii_case(INSTALL_ROOT) {
        Some(install_dir)
    } else if file.root.eq_ignore_ascii_case(DOCUMENTS_ROOT) {
        Some(documents_dir)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write_inventory(game: &Path, json: &str) {
        fs::write(inventory_path(game), json).unwrap();
    }

    fn entry(root: &str, path: &str) -> ManagedGameFile {
        ManagedGameFile {
            root: root.into(),
            path: path.into(),
        }
    }

    /// Built by hand from the C# `Save` (System.Text.Json, `WriteIndented`, default encoder,
    /// `Environment.NewLine` on Windows): sorted by root then path case-insensitively, deduped.
    #[test]
    fn json_matches_the_csharp_serializer_byte_for_byte() {
        let files = vec![
            entry("install", "GeneralsOnlineZH_60.exe"),
            entry("documents", "Maps/A b/a.map"),
            entry("install", "data/Z.big"),
            entry("install", "Data/a.big"),
            entry("install", "DATA/z.big"),
            entry("install", "_x/\u{e9}+&'<>`\"\\.ini"),
        ];
        let expected = concat!(
            "{\r\n",
            "  \"files\": [\r\n",
            "    {\r\n",
            "      \"root\": \"documents\",\r\n",
            "      \"path\": \"Maps/A b/a.map\"\r\n",
            "    },\r\n",
            "    {\r\n",
            "      \"root\": \"install\",\r\n",
            "      \"path\": \"Data/a.big\"\r\n",
            "    },\r\n",
            "    {\r\n",
            "      \"root\": \"install\",\r\n",
            "      \"path\": \"data/Z.big\"\r\n",
            "    },\r\n",
            "    {\r\n",
            "      \"root\": \"install\",\r\n",
            "      \"path\": \"GeneralsOnlineZH_60.exe\"\r\n",
            "    },\r\n",
            "    {\r\n",
            "      \"root\": \"install\",\r\n",
            "      \"path\": \"_x/\\u00E9\\u002B\\u0026\\u0027\\u003C\\u003E\\u0060\\u0022\\\\.ini\"\r\n",
            "    }\r\n",
            "  ]\r\n",
            "}"
        );
        assert_eq!(to_json(files.clone()), expected);
        // And it reads back through the loader.
        let game = tempfile::tempdir().unwrap();
        write_inventory(game.path(), expected);
        assert_eq!(load(game.path()).unwrap().files, canonical(files));
        assert_eq!(to_json(Vec::new()), "{\r\n  \"files\": []\r\n}");
    }

    #[test]
    fn entries_prefer_documents_and_reject_outside_paths() {
        let game = Path::new(r"C:\Games\ZH");
        let docs = Path::new(r"C:\Games\ZH\Docs");
        assert_eq!(
            create_entry(&game.join(r"Docs\Maps\x.map"), game, docs),
            Some(entry("documents", "Maps/x.map"))
        );
        assert_eq!(
            create_entry(&game.join(r"a\b.big"), game, docs),
            Some(entry("install", "a/b.big"))
        );
        assert_eq!(create_entry(Path::new(r"C:\Other\a"), game, docs), None);
        assert_eq!(create_entry(game, game, docs), None);
    }

    #[test]
    fn obsolete_entries_compare_case_insensitively() {
        let previous = GameContentInventory {
            files: vec![
                entry("install", "A.big"),
                entry("Install", "old\\gone.big"),
                entry("documents", "Maps/m.map"),
            ],
        };
        let current = vec![entry("install", "a.BIG"), entry("documents", "maps/M.map")];
        assert_eq!(
            obsolete_entries(&previous, &current),
            vec![entry("Install", "old\\gone.big")]
        );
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
