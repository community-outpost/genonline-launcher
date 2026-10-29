//! Test helpers for the updater: manifests, snapshots of a directory tree, directory junctions.

use std::{collections::BTreeMap, fs, path::Path};

pub fn manifest_json(url: &str, size: u64, sha: &str) -> String {
    format!(
        r#"{{"version":"1.0","download_url":"{url}","size":{size},"release_notes":null,"sha256":"{sha}"}}"#
    )
}

pub fn sha_upper(bytes: &[u8]) -> String {
    crate::fsutil::sha256_hex_upper(bytes)
}

/// The embedded runtime pin with the size and hashes of `content`, so tests can stage fake
/// "redistributable" bytes that pass verification.
pub fn fake_runtime_pin(content: &[u8]) -> crate::config::GameRuntime {
    use sha2::{Digest, Sha512};
    let mut runtime = crate::config::UpdaterSettings::load().unwrap().game_runtime;
    runtime.size = content.len() as u64;
    runtime.sha256 = crate::fsutil::sha256_hex_upper(content);
    runtime.sha512 = crate::fsutil::hex_upper(&Sha512::digest(content));
    runtime
}

/// One node of a snapshot: a directory, or a file with its bytes and read-only flag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Dir,
    File(Vec<u8>, bool),
    /// A symbolic link or junction (not followed).
    Link,
}

/// Every directory and file below `root` (relative, `/`-separated, lower-cased keys would hide
/// case changes, so the real names are kept).
pub fn snapshot(root: &Path) -> BTreeMap<String, Node> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Node>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries {
            let entry = entry.unwrap();
            let path = entry.path();
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let metadata = fs::symlink_metadata(&path).unwrap();
            if crate::fsutil::is_reparse_point(&path).unwrap() {
                out.insert(relative, Node::Link);
            } else if metadata.is_dir() {
                out.insert(relative, Node::Dir);
                walk(root, &path, out);
            } else {
                out.insert(
                    relative,
                    Node::File(fs::read(&path).unwrap(), metadata.permissions().readonly()),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// Creates a directory junction (no administrator rights needed). False when it cannot.
pub fn make_dir_link(link: &Path, target: &Path) -> bool {
    std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}
