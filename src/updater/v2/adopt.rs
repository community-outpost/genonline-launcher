//! Adopt (PATCH_FORMAT 13.1 step 2, phase B3): before the first v2 install downloads anything,
//! the Generals Online files a legacy install left in the retail game folder (and its
//! `GeneralsOnlineGameData\`) whose size and SHA-256 match a file the target lists are copied into
//! the store, so [`super::install_target`] finds their bodies there and never downloads them.
//!
//! Only the paths the target lists are looked at: each logical path (3.1, 3.2) maps to the same
//! relative path below the retail folder (the client files sit in its root, pack files at their
//! data paths such as `GeneralsOnlineGameData\...`; NTFS looks them up case-insensitively). The
//! retail folder is only read, never written: a file is opened for reading and copied while it is
//! hashed into `store\tmp\`, and the copy enters the store through the store's one verified
//! insert ([`ObjectStore::admit`]) only when that hash and size match. A link or junction on the
//! way below the retail folder, or the file itself being one, is never followed.

use crate::{
    fsutil,
    updater::{
        Cancel,
        v2::{
            FileEntry, Target,
            packs::release_files,
            store::{InstallError, ObjectStore, VerifiedPart, check_cancel, guard},
            v2_checked_name, windows_key,
        },
    },
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    path::Path,
};

/// Why a listed file in the retail folder was not adopted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkipReason {
    /// Its size is none of the sizes the target lists for that path.
    Size(u64),
    /// Its size matched but its SHA-256 is none the target lists for that path.
    Hash,
    /// The file, or a folder between it and the retail folder, is a link or junction.
    Link,
    /// It is not a plain file (a folder, for example).
    NotAFile,
    /// It could not be read.
    Io(String),
}

/// One listed file that was not adopted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    /// The manifest's logical path.
    pub path: String,
    pub reason: SkipReason,
}

/// What [`adopt`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AdoptReport {
    /// Bodies copied into the store.
    pub adopted: usize,
    /// Their bytes.
    pub bytes: u64,
    /// Listed paths whose bodies the store already had (nothing read).
    pub already: usize,
    /// Listed paths missing from the retail folder.
    pub absent: usize,
    pub skipped: Vec<Skipped>,
}

/// The files the target lists, by Windows name: the logical path and every (size, sha256) it may
/// have (a pack's variants may list one path with different content).
fn listed(target: &Target) -> BTreeMap<String, (String, Vec<&FileEntry>)> {
    let packs = target.packs.iter().flat_map(release_files);
    let mut listed: BTreeMap<String, (String, Vec<&FileEntry>)> = BTreeMap::new();
    for file in target.client.files.iter().chain(packs) {
        let Ok(name) = v2_checked_name(&file.path) else {
            continue;
        };
        listed
            .entry(windows_key(&name))
            .or_insert_with(|| (name, Vec::new()))
            .1
            .push(file);
    }
    listed
}

/// Copies every file of the retail folder that matches a file of `target` (size and SHA-256)
/// into `store`, for [`super::install_target`] to reuse instead of downloading (13.1 step 2).
/// A file that does not match, is a link or cannot be read is skipped and reported; only a store
/// failure (or `cancel`) stops it.
pub fn adopt(
    target: &Target,
    retail: &Path,
    store: &ObjectStore,
    cancel: &Cancel,
) -> Result<AdoptReport, InstallError> {
    let mut report = AdoptReport::default();
    for (path, entries) in listed(target).into_values() {
        check_cancel(cancel)?;
        if entries.iter().all(|entry| entry.size == 0) {
            // Empty files need no object (6.2).
            continue;
        }
        let mut present = false;
        for entry in &entries {
            if store.contains(&entry.sha256, entry.size)? {
                present = true;
            }
        }
        if present {
            report.already += 1;
            continue;
        }
        let skip = |reason| Skipped {
            path: path.clone(),
            reason,
        };
        let Ok(source) = fsutil::resolve_below(retail, &path) else {
            continue;
        };
        if guard(retail, &source).is_err() {
            report.skipped.push(skip(SkipReason::Link));
            continue;
        }
        let metadata = match fs::symlink_metadata(&source) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                report.absent += 1;
                continue;
            }
            Err(error) => {
                report.skipped.push(skip(SkipReason::Io(error.to_string())));
                continue;
            }
        };
        if !metadata.is_file() {
            report.skipped.push(skip(SkipReason::NotAFile));
            continue;
        }
        let size = metadata.len();
        if !entries.iter().any(|entry| entry.size == size) {
            report.skipped.push(skip(SkipReason::Size(size)));
            continue;
        }
        match copy_hashed(&source, size, store)? {
            Copied::Part(part, sha256) => {
                if entries
                    .iter()
                    .any(|entry| entry.size == size && entry.sha256.eq_ignore_ascii_case(&sha256))
                {
                    store.admit(VerifiedPart::new(part, &sha256))?;
                    report.adopted += 1;
                    report.bytes += size;
                } else {
                    let _ = fs::remove_file(&part);
                    report.skipped.push(skip(SkipReason::Hash));
                }
            }
            Copied::Unreadable(error) => report.skipped.push(skip(SkipReason::Io(error))),
        }
    }
    Ok(report)
}

enum Copied {
    /// `store\tmp\<token>.part` and the SHA-256 of exactly what it holds.
    Part(std::path::PathBuf, String),
    /// The source could not be read (or changed size while it was read); nothing is left.
    Unreadable(String),
}

/// Copies `source` (opened for reading only) into a new store part while hashing it, so the hash
/// is of the bytes the store receives. A read error is [`Copied::Unreadable`]; a store write
/// error stops.
fn copy_hashed(source: &Path, size: u64, store: &ObjectStore) -> Result<Copied, InstallError> {
    let mut input = match fs::File::open(source) {
        Ok(file) => file,
        Err(error) => return Ok(Copied::Unreadable(error.to_string())),
    };
    let part = store.new_part()?;
    let result = (|| -> Result<Result<String, String>, io::Error> {
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; 128 * 1024];
        let mut copied = 0u64;
        loop {
            let count = match input.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) => return Ok(Err(error.to_string())),
            };
            copied += count as u64;
            if copied > size {
                return Ok(Err("the file grew while it was read".to_owned()));
            }
            hasher.update(&buffer[..count]);
            output.write_all(&buffer[..count])?;
        }
        if copied != size {
            return Ok(Err("the file shrank while it was read".to_owned()));
        }
        output.sync_all()?;
        Ok(Ok(
            fsutil::hex_upper(&hasher.finalize()).to_ascii_lowercase()
        ))
    })();
    match result {
        Ok(Ok(sha256)) => Ok(Copied::Part(part, sha256)),
        Ok(Err(why)) => {
            let _ = fs::remove_file(&part);
            Ok(Copied::Unreadable(why))
        }
        Err(error) => {
            let _ = fs::remove_file(&part);
            Err(error.into())
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        testutil::Server,
        updater::v2::{
            ClientRelease, PackManifest, PackPin, PackRelease, PackSettings, Pin, Pointer,
            SignedBytes, V2Game, install_target,
            store_tests::{IDLE, PLENTY, Sandbox, body, client_for, entry, junction},
            tests::sha,
        },
    };
    use std::path::PathBuf;
    use url::Url;

    /// A target (no signatures: nothing here verifies them) with a client and one
    /// `generals_online` pack.
    pub(crate) fn target(client: &[(&str, &[u8])], pack: &[(&str, &[u8])]) -> Target {
        let files = |list: &[(&str, &[u8])]| -> Vec<FileEntry> {
            list.iter().map(|(path, data)| entry(path, data)).collect()
        };
        let manifest = b"client manifest".to_vec();
        let pack_manifest = b"pack manifest".to_vec();
        Target {
            source: Url::parse("https://example.invalid/").unwrap(),
            pointer: Pointer {
                channel: "live".into(),
                game: V2Game::ZeroHour,
                sequence: 1,
                expires: chrono::Utc::now() + chrono::Duration::days(1),
                client: Pin {
                    id: "c1".into(),
                    sha256: sha(&manifest),
                },
                packs: vec![PackPin {
                    name: "generals_online".into(),
                    id: "g1".into(),
                    sha256: sha(&pack_manifest),
                    mandatory: true,
                }],
                stack_crc: Default::default(),
                legacy_identity: None,
            },
            client: ClientRelease {
                id: "c1".into(),
                min_launcher: None,
                data_formats: vec![1],
                crc: Default::default(),
                files: files(client),
            },
            client_manifest: SignedBytes {
                body: manifest,
                signature: b"sig".to_vec(),
            },
            packs: vec![PackRelease {
                name: "generals_online".into(),
                id: "g1".into(),
                mandatory: true,
                data_format: 1,
                manifest_sha256: sha(&pack_manifest),
                files: files(pack),
                variants: Vec::new(),
                options: Vec::new(),
                exclude: Vec::new(),
            }],
            pack_manifests: vec![PackManifest {
                body: pack_manifest,
                signature: None,
            }],
        }
    }

    pub(crate) fn write(path: &Path, data: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    /// Every file below `root` (links not followed): relative path, bytes, read-only, mtime.
    pub(crate) fn snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>, bool, std::time::SystemTime)> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for item in fs::read_dir(&dir).unwrap() {
                let path = item.unwrap().path();
                let metadata = fs::symlink_metadata(&path).unwrap();
                if fsutil::is_reparse_point(&path).unwrap() {
                    out.push((path, Vec::new(), false, metadata.modified().unwrap()));
                } else if metadata.is_dir() {
                    stack.push(path);
                } else {
                    out.push((
                        path.clone(),
                        fs::read(&path).unwrap(),
                        metadata.permissions().readonly(),
                        metadata.modified().unwrap(),
                    ));
                }
            }
        }
        out.sort();
        out
    }

    #[tokio::test]
    async fn matching_retail_files_enter_the_store_and_the_install_downloads_none() {
        let sandbox = Sandbox::new();
        let retail = sandbox.dir.path().join("retail");
        let (exe, dll, big, ini) = (body(1, 4000), body(2, 3000), body(3, 9000), body(4, 500));
        let client = [
            ("genonline_zerohour.exe", &exe[..]),
            ("plugins/genonline_eos/x.dll", &dll[..]),
        ];
        let pack = [
            ("GeneralsOnlineGameData/500_go.big", &big[..]),
            ("Data/INI/go.ini", &ini[..]),
        ];
        let target = target(&client, &pack);
        // Other case than the manifest: Windows looks names up case-insensitively.
        write(&retail.join("GENONLINE_ZEROHOUR.EXE"), &exe);
        write(&retail.join(r"plugins\genonline_eos\x.dll"), &dll);
        write(&retail.join(r"generalsonlinegamedata\500_GO.BIG"), &big);
        write(&retail.join(r"Data\INI\go.ini"), &ini);
        let store = sandbox.store();

        let report = adopt(&target, &retail, &store, &Cancel::new()).unwrap();
        assert_eq!(report.adopted, 4, "{report:?}");
        assert_eq!(report.bytes, 4000 + 3000 + 9000 + 500);
        assert!(report.skipped.is_empty());
        for data in [&exe, &dll, &big, &ini] {
            assert!(store.contains(&sha(data), data.len() as u64).unwrap());
        }

        // The install finds every body in the store: the server serves nothing at all.
        let server = Server::start().await;
        let v2 = client_for(&server, &["/a/"]);
        let installed = install_target(
            &v2,
            &target,
            &sandbox.paths,
            &PackSettings::default(),
            &IDLE,
            &PLENTY,
            &Cancel::new(),
        )
        .await
        .unwrap();
        assert_eq!(installed.objects.downloaded, 0);
        assert_eq!(installed.objects.reused, 4);
        assert!(
            server.requests().iter().all(|r| !r.contains("objects")),
            "{:?}",
            server.requests()
        );

        // A second run reads nothing: the bodies are there.
        let again = adopt(&target, &retail, &store, &Cancel::new()).unwrap();
        assert_eq!((again.adopted, again.already), (0, 4));
    }

    #[test]
    fn a_size_or_hash_mismatch_is_not_adopted() {
        let sandbox = Sandbox::new();
        let retail = sandbox.dir.path().join("retail");
        let (exe, big) = (body(1, 4000), body(3, 9000));
        let target = target(
            &[("genonline_zerohour.exe", &exe[..])],
            &[
                ("GeneralsOnlineGameData/500_go.big", &big[..]),
                ("Data/INI/absent.ini", b"x"),
            ],
        );
        write(&retail.join("genonline_zerohour.exe"), &exe[..3999]);
        let mut other = big.clone();
        other[10] ^= 0xff;
        write(&retail.join(r"GeneralsOnlineGameData\500_go.big"), &other);
        let store = sandbox.store();

        let report = adopt(&target, &retail, &store, &Cancel::new()).unwrap();
        assert_eq!(report.adopted, 0);
        assert_eq!(report.absent, 1);
        assert_eq!(
            report.skipped,
            [
                Skipped {
                    path: r"GeneralsOnlineGameData\500_go.big".into(),
                    reason: SkipReason::Hash
                },
                Skipped {
                    path: "genonline_zerohour.exe".into(),
                    reason: SkipReason::Size(3999)
                },
            ]
        );
        assert!(!store.contains(&sha(&exe), 4000).unwrap());
        assert!(!store.contains(&sha(&big), 9000).unwrap());
        assert_eq!(sandbox.parts(), 0, "no part is left in store\\tmp");
    }

    #[test]
    fn adopt_never_follows_a_junction_out_of_the_retail_folder() {
        let sandbox = Sandbox::new();
        let retail = sandbox.dir.path().join("retail");
        let outside = sandbox.dir.path().join("outside");
        let big = body(3, 9000);
        let target = target(&[], &[("GeneralsOnlineGameData/500_go.big", &big[..])]);
        write(&outside.join("500_go.big"), &big);
        fs::create_dir_all(&retail).unwrap();
        if !junction(&retail.join("GeneralsOnlineGameData"), &outside) {
            eprintln!("mklink /J unavailable; skipped");
            return;
        }
        let store = sandbox.store();

        let report = adopt(&target, &retail, &store, &Cancel::new()).unwrap();
        assert_eq!(report.adopted, 0);
        assert_eq!(report.skipped[0].reason, SkipReason::Link);
        assert!(!store.contains(&sha(&big), 9000).unwrap());
    }

    #[test]
    fn adopt_never_writes_the_retail_folder() {
        let sandbox = Sandbox::new();
        let retail = sandbox.dir.path().join("retail");
        let (exe, big) = (body(1, 4000), body(3, 9000));
        let target = target(
            &[("genonline_zerohour.exe", &exe[..])],
            &[("GeneralsOnlineGameData/500_go.big", &big[..])],
        );
        write(&retail.join("genonline_zerohour.exe"), &exe);
        write(&retail.join(r"GeneralsOnlineGameData\500_go.big"), &big);
        write(&retail.join("unlisted.txt"), b"retail");
        let ro = retail.join("genonline_zerohour.exe");
        let mut permissions = fs::metadata(&ro).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&ro, permissions).unwrap();
        let before = snapshot(&retail);

        let report = adopt(&target, &retail, &sandbox.store(), &Cancel::new()).unwrap();
        assert_eq!(report.adopted, 2);
        assert_eq!(snapshot(&retail), before);
    }
}
