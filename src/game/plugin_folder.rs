//! The plugin folders of a client folder hold exactly the files their signed `plugin.manifest` lists.

use crate::platform::fsutil;
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
};

/// The manifest and its signature are the only files of a plugin folder that the manifest does not list.
const MANIFEST: &str = "plugin.manifest";
const SIGNATURE: &str = "plugin.manifest.minisig";
const MANIFEST_LIMIT: u64 = 64 * 1024;

#[derive(serde::Deserialize)]
struct PluginManifest {
    files: Vec<PluginFile>,
}

#[derive(serde::Deserialize)]
struct PluginFile {
    path: String,
}

/// Removes every file below `plugins\<plugin>\` of `client` that the `plugin.manifest` of that
/// plugin does not list, because the game refuses a plugin folder with such a file. A plugin
/// folder without a readable manifest is left alone. Returns the removed files.
pub fn prune_unlisted(client: &Path) -> io::Result<Vec<PathBuf>> {
    let plugins = client.join("plugins");
    let entries = match fs::read_dir(&plugins) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    // A linked plugins folder or plugin folder would widen the removal to its target.
    let linked = |path: &Path| io::Error::other(format!("{} is a link", path.display()));
    if fsutil::is_reparse_point(&plugins)? {
        return Err(linked(&plugins));
    }
    let mut removed = Vec::new();
    for entry in entries {
        let folder = entry?.path();
        if fsutil::is_reparse_point(&folder)? {
            return Err(linked(&folder));
        }
        if !folder.is_dir() {
            continue;
        }
        let Some(manifest) = fsutil::read_limited(&folder.join(MANIFEST), MANIFEST_LIMIT)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<PluginManifest>(&bytes).ok())
        else {
            continue;
        };
        let mut listed: HashSet<String> =
            manifest.files.iter().map(|file| key(&file.path)).collect();
        listed.insert(key(MANIFEST));
        listed.insert(key(SIGNATURE));
        let mut stack = vec![folder.clone()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let path = entry.path();
                let kind = entry.file_type()?;
                if kind.is_dir() && !fsutil::is_reparse_point(&path)? {
                    stack.push(path);
                    continue;
                }
                let relative = path.strip_prefix(&folder).map_err(io::Error::other)?;
                if listed.contains(&key(&relative.to_string_lossy())) {
                    continue;
                }
                // A link to a folder is removed as a folder, which leaves its target alone.
                if kind.is_dir() || kind.is_symlink() {
                    fs::remove_file(&path).or_else(|_| fs::remove_dir(&path))?;
                } else {
                    fs::remove_file(&path)?;
                }
                removed.push(path);
            }
        }
    }
    Ok(removed)
}

/// A plugin file path as the game compares it: one kind of slash, any case.
fn key(path: &str) -> String {
    path.replace('\\', "/").to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn eos(client: &Path) -> PathBuf {
        client.join(r"plugins\genonline_eos")
    }

    fn manifest(client: &Path) {
        write(
            &eos(client).join(MANIFEST),
            r#"{"format":1,"name":"genonline_eos","version":"2026.11.0","api_version":1,"files":[{"path":"EOSSDK-Win32-Shipping.dll","sha256":"00","size":1},{"path":"genonline_eos.dll","sha256":"00","size":1},{"path":"sub\\data.bin","sha256":"00","size":1}]}"#,
        );
        write(&eos(client).join(SIGNATURE), "signature");
        write(&eos(client).join("genonline_eos.dll"), "dll");
        write(&eos(client).join("EOSSDK-Win32-Shipping.dll"), "sdk");
        write(&eos(client).join(r"sub\data.bin"), "data");
    }

    #[test]
    fn files_the_plugin_manifest_does_not_list_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        manifest(dir.path());
        write(
            &eos(dir.path()).join("old_helper.dll"),
            "left by an older release",
        );
        write(
            &eos(dir.path()).join(r"sub\stale.bin"),
            "left by an older release",
        );

        let removed = prune_unlisted(dir.path()).unwrap();

        assert_eq!(removed.len(), 2, "{removed:?}");
        assert!(!eos(dir.path()).join("old_helper.dll").exists());
        assert!(!eos(dir.path()).join(r"sub\stale.bin").exists());
        for kept in [
            MANIFEST,
            SIGNATURE,
            "genonline_eos.dll",
            "EOSSDK-Win32-Shipping.dll",
            r"sub\data.bin",
        ] {
            assert!(eos(dir.path()).join(kept).is_file(), "{kept} is kept");
        }
    }

    #[test]
    fn listed_names_match_without_regard_to_case() {
        let dir = tempfile::tempdir().unwrap();
        manifest(dir.path());
        fs::rename(
            eos(dir.path()).join("genonline_eos.dll"),
            eos(dir.path()).join("GenOnline_EOS.DLL"),
        )
        .unwrap();

        assert!(prune_unlisted(dir.path()).unwrap().is_empty());
        assert!(eos(dir.path()).join("GenOnline_EOS.DLL").is_file());
    }

    #[test]
    fn a_plugin_folder_without_a_readable_manifest_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        write(&eos(dir.path()).join("genonline_eos.dll"), "dll");
        write(
            &dir.path().join(r"plugins\other\plugin.manifest"),
            "not json",
        );
        write(&dir.path().join(r"plugins\other\other.dll"), "dll");

        assert!(prune_unlisted(dir.path()).unwrap().is_empty());
        assert!(eos(dir.path()).join("genonline_eos.dll").is_file());
        assert!(dir.path().join(r"plugins\other\other.dll").is_file());
    }

    #[test]
    fn a_client_without_plugins_has_nothing_to_remove() {
        let dir = tempfile::tempdir().unwrap();
        assert!(prune_unlisted(dir.path()).unwrap().is_empty());
        assert!(
            prune_unlisted(&dir.path().join("missing"))
                .unwrap()
                .is_empty()
        );
    }
}
