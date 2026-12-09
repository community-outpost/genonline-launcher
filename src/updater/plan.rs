//! Which staged files are installed where: the ignore list,
//! conditional groups, path overrides, containment and reparse-point rules, and the inventory
//! entry of each file.

use super::UpdateError;
use crate::{
    game::inventory::{self, ManagedGameFile},
    platform::fsutil,
    settings::config::UpdaterSettings,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// `ArchivePathMatches`: equal, or below the configured path, case-insensitively.
pub fn archive_path_matches(candidate: &str, configured: &str) -> bool {
    let candidate = inventory::normalize_path(candidate).to_lowercase();
    let configured = inventory::normalize_path(configured).to_lowercase();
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

/// Mirrors `EnsurePathIsInside`: joins a `/`-separated relative path below `root` and refuses anything not strictly inside it.
fn join_inside(root: &Path, parts: &[&str]) -> Result<PathBuf, UpdateError> {
    let mut path = root.to_path_buf();
    for part in parts {
        let normalized = inventory::normalize_path(part);
        if normalized.is_empty() {
            continue;
        }
        fsutil::validate_relative(&normalized, false)
            .map_err(|e| unsafe_path(format!("{part}: {e}")))?;
        path = fsutil::join_segments(&path, &normalized);
    }
    let path = fsutil::normalize_lexical(&path);
    if !fsutil::is_strictly_within(root, &path) {
        return Err(unsafe_path(path.display()));
    }
    Ok(path)
}

/// The conditional group of the EOS plugin (`plugins/genonline_eos`), which EOS P2P and Easy
/// Anti-Cheat both need.
pub const EOS_GROUP: &str = "eos";
/// The conditional group of the files only Easy Anti-Cheat needs.
pub const EASY_ANTICHEAT_GROUP: &str = "easyanticheat";

/// Mirrors `ShouldSkipArchivePath`: skips ignored paths and conditional groups whose `enabled_if_present` paths do not exist, except that `install_eac` keeps the `easyanticheat` and `eos` groups and `install_eos` keeps only the `eos` group.
pub fn should_skip(
    relative: &str,
    settings: &UpdaterSettings,
    target: &Path,
    documents: &Path,
    install_eac: bool,
    install_eos: bool,
) -> Result<bool, UpdateError> {
    let normalized = inventory::normalize_path(relative);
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
        let is = |name: &str| group.name.eq_ignore_ascii_case(name);
        if (install_eac && (is(EASY_ANTICHEAT_GROUP) || is(EOS_GROUP)))
            || (install_eos && is(EOS_GROUP))
        {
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

/// Mirrors `ResolveDestinationPath`: the longest matching path override re-roots the suffix, and the result must be strictly inside its root with no reparse point below it.
pub fn resolve_destination(
    relative: &str,
    target: &Path,
    documents: &Path,
    settings: &UpdaterSettings,
) -> Result<PathBuf, UpdateError> {
    let normalized = inventory::normalize_path(relative);
    let rule = settings
        .path_overrides
        .iter()
        .filter(|rule| archive_path_matches(&normalized, &rule.source))
        .max_by_key(|rule| inventory::normalize_path(&rule.source).len());
    let (root, destination) = match rule {
        Some(rule) => {
            let prefix_len = inventory::normalize_path(&rule.source).len();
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedFile {
    pub source: PathBuf,
    pub destination: PathBuf,
    pub entry: ManagedGameFile,
}

/// Visits every entry below `dir` (a folder before what is in it), refusing any link with `link`.
pub(super) fn walk_tree<E: From<std::io::Error>>(
    dir: &Path,
    link: &dyn Fn(&Path) -> E,
    visit: &mut dyn FnMut(&Path, bool) -> Result<(), E>,
) -> Result<(), E> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if fsutil::is_reparse_point(&path)? {
            return Err(link(&path));
        }
        let is_dir = entry.file_type()?.is_dir();
        visit(&path, is_dir)?;
        if is_dir {
            walk_tree(&path, link, visit)?;
        }
    }
    Ok(())
}

/// Every file below `payload` (sorted, so the order is reproducible), with links refused.
pub fn payload_files(payload: &Path) -> Result<Vec<(String, PathBuf)>, UpdateError> {
    let mut out = Vec::new();
    walk_tree(
        payload,
        &|path| {
            unsafe_path(format!(
                "the staged update contains a file-system link: {}",
                path.display()
            ))
        },
        &mut |path, is_dir| {
            if !is_dir {
                let relative = inventory::relative_below(payload, path)
                    .ok_or_else(|| unsafe_path(path.display()))?;
                out.push((relative, path.to_path_buf()));
            }
            Ok(())
        },
    )?;
    out.sort_by(|a, b| inventory::cmp_ordinal_ignore_case(&a.0, &b.0));
    Ok(out)
}

/// Plans steps 2 to 4 of the apply sequence without the EOS P2P choice, which Easy Anti-Cheat installs keep anyway.
pub fn plan_files(
    payload: &Path,
    target: &Path,
    documents: &Path,
    settings: &UpdaterSettings,
    install_eac: bool,
) -> Result<Vec<PlannedFile>, UpdateError> {
    plan_files_with_eos(payload, target, documents, settings, install_eac, false)
}

/// Plans steps 2 to 4 of the apply sequence without changing the disk, and `install_eos` keeps the EOS plugin.
pub fn plan_files_with_eos(
    payload: &Path,
    target: &Path,
    documents: &Path,
    settings: &UpdaterSettings,
    install_eac: bool,
    install_eos: bool,
) -> Result<Vec<PlannedFile>, UpdateError> {
    let mut planned = Vec::new();
    for (relative, source) in payload_files(payload)? {
        if should_skip(
            &relative,
            settings,
            target,
            documents,
            install_eac,
            install_eos,
        )? {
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
        let skip =
            |p: &str, eac: bool| should_skip(p, &s, game.path(), docs.path(), eac, false).unwrap();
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
    fn the_eos_group_follows_either_plugin_folder() {
        let s = settings();
        let docs = tempfile::tempdir().unwrap();
        let sdk = "plugins/genonline_eos/EOSSDK-Win32-Shipping.dll";
        let skip = |p: &str, game: &Path| should_skip(p, &s, game, docs.path(), false, false);
        // Neither folder: the renamed plugin and its SDK are skipped like the old ones.
        let none = tempfile::tempdir().unwrap();
        assert!(skip(sdk, none.path()).unwrap());
        // The old folder (an install before the rename) brings in the renamed plugin.
        let old = tempfile::tempdir().unwrap();
        fs::create_dir_all(old.path().join("plugins/easyanticheat")).unwrap();
        assert!(!skip(sdk, old.path()).unwrap());
        // The new folder keeps the plugin, but not the Easy Anti-Cheat-only files.
        let new = tempfile::tempdir().unwrap();
        fs::create_dir_all(new.path().join("plugins/genonline_eos")).unwrap();
        assert!(!skip(sdk, new.path()).unwrap());
        assert!(skip("EasyAntiCheat/Settings.json", new.path()).unwrap());
        // Both names of the bootstrapper belong to the EAC group: neither installs without
        // Easy Anti-Cheat on disk.
        let eac = tempfile::tempdir().unwrap();
        fs::create_dir_all(eac.path().join("EasyAntiCheat")).unwrap();
        for bootstrapper in ["EAC_LaunchGeneralsOnline.exe", "eac_launch_genonline.exe"] {
            assert!(skip(bootstrapper, none.path()).unwrap());
            assert!(skip(bootstrapper, new.path()).unwrap());
            assert!(!skip(bootstrapper, old.path()).unwrap());
            assert!(!skip(bootstrapper, eac.path()).unwrap());
        }
    }

    #[test]
    fn eos_p2p_installs_only_the_eos_plugin() {
        let s = settings();
        let game = tempfile::tempdir().unwrap();
        let docs = tempfile::tempdir().unwrap();
        let skip =
            |p: &str, eac: bool, eos: bool| should_skip(p, &s, game.path(), docs.path(), eac, eos);
        assert!(!skip("plugins/genonline_eos/x.dll", false, true).unwrap());
        assert!(skip("plugins/genonline_eos/x.dll", false, false).unwrap());
        for eac_only in [
            "EasyAntiCheat/x",
            "eac_launch_genonline.exe",
            "EOSSDK-Win32-Shipping.dll",
            "plugins/easyanticheat/x.dll",
        ] {
            assert!(skip(eac_only, false, true).unwrap(), "{eac_only}");
        }
        // Easy Anti-Cheat needs the plugin: install_eac keeps both groups.
        for path in [
            "plugins/genonline_eos/x.dll",
            "EasyAntiCheat/x",
            "eac_launch_genonline.exe",
        ] {
            assert!(!skip(path, true, false).unwrap(), "{path}");
        }
    }

    #[test]
    fn overrides_reroot_into_documents_and_the_longest_wins() {
        let mut s = settings();
        let game = Path::new(r"C:\Games\ZH");
        let docs = Path::new(r"C:\Users\u\Documents\Data");
        assert_eq!(
            resolve_destination("GeneralsOnlineGameData/a/b.big", game, docs, &s).unwrap(),
            docs.join("GeneralsOnlineGameData").join("a").join("b.big")
        );
        assert_eq!(
            resolve_destination("maps/x/y.map", game, docs, &s).unwrap(),
            docs.join("Maps").join("x").join("y.map")
        );
        assert_eq!(
            resolve_destination("Data/INI/a.ini", game, docs, &s).unwrap(),
            game.join("Data").join("INI").join("a.ini")
        );
        s.path_overrides
            .push(crate::settings::config::PathOverride {
                source: "Maps/Special".into(),
                destination_root: "install".into(),
                destination: "SpecialMaps".into(),
            });
        assert_eq!(
            resolve_destination("Maps/Special/z.map", game, docs, &s).unwrap(),
            game.join("SpecialMaps").join("z.map")
        );
        // A file that would land on the root itself is refused.
        s.path_overrides
            .push(crate::settings::config::PathOverride {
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
