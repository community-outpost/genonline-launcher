//! Which staged files are installed where (spec 4.5 apply steps 2 to 4): the ignore list,
//! conditional groups, path overrides, containment and reparse-point rules, and the inventory
//! entry of each file.

use super::UpdateError;
use crate::{
    config::UpdaterSettings,
    fsutil,
    inventory::{self, ManagedGameFile},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// `NormalizeArchivePath`: `/` separators, no leading or trailing `/`.
pub fn normalize_archive_path(path: &str) -> String {
    path.replace('\\', "/").trim_matches('/').to_owned()
}

/// `ArchivePathMatches`: equal, or below the configured path, case-insensitively.
pub fn archive_path_matches(candidate: &str, configured: &str) -> bool {
    let candidate = normalize_archive_path(candidate).to_lowercase();
    let configured = normalize_archive_path(configured).to_lowercase();
    candidate == configured || candidate.starts_with(&format!("{configured}/"))
}

/// `ResolveConfiguredRoot`: `documents` (case-insensitive) or else the install directory.
pub fn configured_root<'a>(root: &str, target: &'a Path, documents: &'a Path) -> &'a Path {
    if root.eq_ignore_ascii_case("documents") {
        documents
    } else {
        target
    }
}

fn unsafe_path(what: impl std::fmt::Display) -> UpdateError {
    UpdateError::UnsafePath(what.to_string())
}

/// Joins a `/`-separated relative path below `root`, refusing anything that is not strictly
/// inside it (`EnsurePathIsInside` with the trailing separator).
fn join_inside(root: &Path, parts: &[&str]) -> Result<PathBuf, UpdateError> {
    let mut path = root.to_path_buf();
    for part in parts {
        let normalized = normalize_archive_path(part);
        if normalized.is_empty() {
            continue;
        }
        fsutil::validate_relative(&normalized, false)
            .map_err(|e| unsafe_path(format!("{part}: {e}")))?;
        path.push(normalized.replace('/', "\\"));
    }
    let path = fsutil::normalize_lexical(&path);
    if !fsutil::is_strictly_within(root, &path) {
        return Err(unsafe_path(path.display()));
    }
    Ok(path)
}

/// `ShouldSkipArchivePath`: ignored paths, and conditional groups whose `enabled_if_present`
/// path does not exist (the `easyanticheat` group is kept when Easy Anti-Cheat is installed).
pub fn should_skip(
    relative: &str,
    settings: &UpdaterSettings,
    target: &Path,
    documents: &Path,
    install_eac: bool,
) -> Result<bool, UpdateError> {
    let normalized = normalize_archive_path(relative);
    if settings
        .ignore_archive_paths
        .iter()
        .any(|path| archive_path_matches(&normalized, path))
    {
        return Ok(true);
    }
    for group in &settings.conditional_groups {
        if !group
            .archive_paths
            .iter()
            .any(|path| archive_path_matches(&normalized, path))
        {
            continue;
        }
        if install_eac && group.name.eq_ignore_ascii_case("easyanticheat") {
            continue;
        }
        let mut present = false;
        for rule in &group.enabled_if_present {
            let root = configured_root(&rule.root, target, documents);
            let condition = join_inside(root, &[&rule.path])?;
            present |= fs::symlink_metadata(&condition).is_ok();
        }
        if !present {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `ResolveDestinationPath`: the longest matching path override re-roots the suffix; without one
/// the file goes below the install directory. The result must be strictly inside its root and
/// no existing component below the root may be a reparse point.
pub fn resolve_destination(
    relative: &str,
    target: &Path,
    documents: &Path,
    settings: &UpdaterSettings,
) -> Result<PathBuf, UpdateError> {
    let normalized = normalize_archive_path(relative);
    let rule = settings
        .path_overrides
        .iter()
        .filter(|rule| archive_path_matches(&normalized, &rule.source))
        .max_by_key(|rule| normalize_archive_path(&rule.source).len());
    let (root, destination) = match rule {
        Some(rule) => {
            let prefix_len = normalize_archive_path(&rule.source).len();
            let suffix = normalized.get(prefix_len..).unwrap_or_default();
            let root = configured_root(&rule.destination_root, target, documents);
            (root, join_inside(root, &[&rule.destination, suffix])?)
        }
        None => (target, join_inside(target, &[&normalized])?),
    };
    fsutil::ensure_no_reparse_below(root, &destination)
        .map_err(|e| unsafe_path(format!("{}: {e}", destination.display())))?;
    Ok(destination)
}

/// One staged file and where it goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedFile {
    pub source: PathBuf,
    pub destination: PathBuf,
    pub entry: ManagedGameFile,
}

/// Every file below `payload` (sorted, so the order is reproducible), with links refused.
pub fn payload_files(payload: &Path) -> Result<Vec<(String, PathBuf)>, UpdateError> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), UpdateError> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if fsutil::is_reparse_point(&path)? {
                return Err(unsafe_path(format!(
                    "the staged update contains a file-system link: {}",
                    path.display()
                )));
            }
            if entry.file_type()?.is_dir() {
                walk(root, &path, out)?;
            } else {
                let relative = inventory::relative_below(root, &path)
                    .ok_or_else(|| unsafe_path(path.display()))?;
                out.push((relative, path));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(payload, payload, &mut out)?;
    out.sort_by(|a, b| inventory::cmp_ordinal_ignore_case(&a.0, &b.0));
    Ok(out)
}

/// Steps 2 to 4 of the apply sequence. Nothing is changed on disk.
pub fn plan_files(
    payload: &Path,
    target: &Path,
    documents: &Path,
    settings: &UpdaterSettings,
    install_eac: bool,
) -> Result<Vec<PlannedFile>, UpdateError> {
    let mut planned = Vec::new();
    for (relative, source) in payload_files(payload)? {
        if should_skip(&relative, settings, target, documents, install_eac)? {
            continue;
        }
        let destination = resolve_destination(&relative, target, documents, settings)?;
        let entry = inventory::create_entry(&destination, target, documents)
            .ok_or_else(|| unsafe_path("A managed game file is outside the configured roots"))?;
        planned.push(PlannedFile {
            source,
            destination,
            entry,
        });
    }
    Ok(planned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> UpdaterSettings {
        UpdaterSettings::load_validated().unwrap()
    }

    #[test]
    fn matching_is_prefix_by_segment_and_case_insensitive() {
        assert!(archive_path_matches("EasyAntiCheat/x.dll", "easyanticheat"));
        assert!(archive_path_matches(
            "\\Plugins\\EasyAntiCheat\\a",
            "plugins/easyanticheat/"
        ));
        assert!(archive_path_matches(
            "EAC_LaunchGeneralsOnline.exe",
            "EAC_LaunchGeneralsOnline.exe"
        ));
        assert!(!archive_path_matches("EasyAntiCheatX/a", "EasyAntiCheat"));
        assert!(!archive_path_matches("x/EasyAntiCheat", "EasyAntiCheat"));
    }

    #[test]
    fn ignore_list_and_conditional_groups() {
        let s = settings();
        let game = tempfile::tempdir().unwrap();
        let docs = tempfile::tempdir().unwrap();
        let skip = |p: &str, eac: bool| should_skip(p, &s, game.path(), docs.path(), eac).unwrap();
        assert!(skip("EasyAntiCheat_EOS_Setup.exe", false));
        assert!(skip("generalsonlinezh.exe", true));
        assert!(!skip("GeneralsOnlineZH_60.exe", false));
        // The EAC group is skipped until plugins/easyanticheat exists, unless EAC is installed.
        assert!(skip("EasyAntiCheat/Settings.json", false));
        assert!(skip("EOSSDK-Win32-Shipping.dll", false));
        assert!(!skip("EasyAntiCheat/Settings.json", true));
        fs::create_dir_all(game.path().join("plugins/easyanticheat")).unwrap();
        assert!(!skip("EasyAntiCheat/Settings.json", false));
        assert!(!skip("plugins/easyanticheat/x.dll", false));
    }

    #[test]
    fn the_eac_group_follows_either_plugin_folder() {
        let s = settings();
        let docs = tempfile::tempdir().unwrap();
        let sdk = "plugins/genonline_eos/EOSSDK-Win32-Shipping.dll";
        // Neither folder: the renamed plugin and its SDK are skipped like the old ones.
        let none = tempfile::tempdir().unwrap();
        assert!(should_skip(sdk, &s, none.path(), docs.path(), false).unwrap());
        assert!(!should_skip(sdk, &s, none.path(), docs.path(), true).unwrap());
        // The old folder (an install before the rename) brings in the renamed plugin.
        let old = tempfile::tempdir().unwrap();
        fs::create_dir_all(old.path().join("plugins/easyanticheat")).unwrap();
        assert!(!should_skip(sdk, &s, old.path(), docs.path(), false).unwrap());
        // The new folder keeps it, and keeps the shared EAC files too.
        let new = tempfile::tempdir().unwrap();
        fs::create_dir_all(new.path().join("plugins/genonline_eos")).unwrap();
        assert!(!should_skip(sdk, &s, new.path(), docs.path(), false).unwrap());
        assert!(
            !should_skip(
                "EasyAntiCheat/Settings.json",
                &s,
                new.path(),
                docs.path(),
                false
            )
            .unwrap()
        );
        // Both names of the bootstrapper belong to the group: neither installs without a plugin.
        for bootstrapper in ["EAC_LaunchGeneralsOnline.exe", "eac_launch_genonline.exe"] {
            assert!(should_skip(bootstrapper, &s, none.path(), docs.path(), false).unwrap());
            assert!(!should_skip(bootstrapper, &s, new.path(), docs.path(), false).unwrap());
        }
    }

    #[test]
    fn overrides_reroot_into_documents_and_the_longest_wins() {
        let mut s = settings();
        let game = Path::new(r"C:\Games\ZH");
        let docs = Path::new(r"C:\Users\u\Documents\Data");
        assert_eq!(
            resolve_destination("GeneralsOnlineGameData/a/b.big", game, docs, &s).unwrap(),
            docs.join(r"GeneralsOnlineGameData\a\b.big")
        );
        assert_eq!(
            resolve_destination("maps/x/y.map", game, docs, &s).unwrap(),
            docs.join(r"Maps\x\y.map")
        );
        assert_eq!(
            resolve_destination("Data/INI/a.ini", game, docs, &s).unwrap(),
            game.join(r"Data\INI\a.ini")
        );
        s.path_overrides.push(crate::config::PathOverride {
            source: "Maps/Special".into(),
            destination_root: "install".into(),
            destination: "SpecialMaps".into(),
        });
        assert_eq!(
            resolve_destination("Maps/Special/z.map", game, docs, &s).unwrap(),
            game.join(r"SpecialMaps\z.map")
        );
        // A file that would land on the root itself is refused.
        s.path_overrides.push(crate::config::PathOverride {
            source: "Root".into(),
            destination_root: "documents".into(),
            destination: "".into(),
        });
        assert!(resolve_destination("Root", game, docs, &s).is_err());
    }

    #[test]
    fn reparse_points_on_the_way_are_refused() {
        let s = settings();
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game");
        let docs = dir.path().join("docs");
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir_all(&game).unwrap();
        fs::create_dir_all(&docs).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        if !crate::updater::testkit::make_dir_link(&game.join("Data"), &elsewhere) {
            eprintln!("skipped: cannot create a directory junction here");
            return;
        }
        let error = resolve_destination("Data/a.ini", &game, &docs, &s).unwrap_err();
        assert!(matches!(error, UpdateError::UnsafePath(_)), "{error}");
    }

    #[test]
    fn plan_lists_entries_with_their_roots() {
        let s = settings();
        let dir = tempfile::tempdir().unwrap();
        let (payload, game, docs) = (
            dir.path().join("p"),
            dir.path().join("g"),
            dir.path().join("d"),
        );
        for (path, body) in [
            ("GeneralsOnlineZH_60.exe", "exe"),
            ("Maps/m/m.map", "map"),
            ("EasyAntiCheat_EOS_Setup.exe", "setup"),
            ("EasyAntiCheat/a.json", "eac"),
        ] {
            let full = payload.join(path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, body).unwrap();
        }
        fs::create_dir_all(&game).unwrap();
        let planned = plan_files(&payload, &game, &docs, &s, false).unwrap();
        let entries: Vec<(String, String)> = planned
            .iter()
            .map(|p| (p.entry.root.clone(), p.entry.path.clone()))
            .collect();
        assert_eq!(
            entries,
            [
                ("install".to_owned(), "GeneralsOnlineZH_60.exe".to_owned()),
                ("documents".to_owned(), "Maps/m/m.map".to_owned()),
            ]
        );
    }
}
