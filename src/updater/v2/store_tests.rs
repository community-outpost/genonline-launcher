//! Phase B1 (PATCH_FORMAT 6.2, 6.3, 7.1, 11.4): object download into the hard-link store, the
//! manifest cache, the client folder build, the swap and its start-up recovery. Objects are
//! zstd-compressed at test time and served by a loopback scripted server; every folder is a
//! temporary `--data-dir` sandbox.

use super::{
    tests::{Keys, bytes, fast, launcher, now, sha},
    *,
};
use crate::{
    testutil::{Reply, Server},
    updater::{Cancel, diskspace::FreeSpace},
};
use ruzstd::encoding::{CompressionLevel, compress_to_vec};
use serde_json::json;
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use url::Url;

// ---- fixtures --------------------------------------------------------------------------------

pub(super) struct Space(pub(super) u64);

impl FreeSpace for Space {
    fn volume(&self, _: &Path) -> io::Result<PathBuf> {
        Ok(PathBuf::from("V:\\"))
    }

    fn free_bytes(&self, _: &Path) -> io::Result<u64> {
        Ok(self.0)
    }
}

pub(super) const PLENTY: Space = Space(u64::MAX);

pub(super) fn zst(data: &[u8]) -> Vec<u8> {
    compress_to_vec(data, CompressionLevel::Fastest)
}

/// Some bytes that differ per seed and compress a little.
pub(super) fn body(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed) % 7 + seed)
        .collect()
}

pub(super) fn entry(path: &str, data: &[u8]) -> FileEntry {
    FileEntry {
        path: path.into(),
        size: data.len() as u64,
        zsize: zst(data).len() as u64,
        sha256: sha(data),
    }
}

fn object_route(prefix: &str, sha256: &str) -> String {
    format!("GET {prefix}v2/objects/{}/{sha256}.zst", &sha256[..2])
}

pub(super) fn serve_object(server: &Server, prefix: &str, data: &[u8]) {
    server.route(&object_route(prefix, &sha(data)), Reply::ok(zst(data)));
}

pub(super) fn client_for(server: &Server, prefixes: &[&str]) -> V2Client {
    let bases: Vec<Url> = prefixes
        .iter()
        .map(|p| Url::parse(&server.url(p)).unwrap())
        .collect();
    V2Client::loopback(&bases, fast())
}

pub(super) struct Sandbox {
    pub(super) dir: tempfile::TempDir,
    pub(super) paths: AppPaths,
}

impl Sandbox {
    pub(super) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        fs::create_dir_all(paths.local_root()).unwrap();
        Self { dir, paths }
    }

    pub(super) fn store(&self) -> ObjectStore {
        ObjectStore::new(&self.paths)
    }

    pub(super) fn folders(&self) -> ClientFolders {
        ClientFolders::new(&self.paths, "live", V2Game::ZeroHour).unwrap()
    }

    pub(super) fn parts(&self) -> usize {
        fs::read_dir(self.paths.content_store().join("tmp")).map_or(0, |entries| entries.count())
    }
}

/// A junction `link` to `target` (no privilege needed); `false` when mklink is unavailable.
pub(super) fn junction(link: &Path, target: &Path) -> bool {
    std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .is_ok_and(|o| o.status.success())
}

pub(super) fn is_read_only(path: &Path) -> bool {
    fs::metadata(path).unwrap().permissions().readonly()
}

// ---- object download (S2, S3) ----------------------------------------------------------------

#[tokio::test]
async fn objects_are_verified_stored_read_only_and_reused_without_download() {
    let server = Server::start().await;
    let (exe, dll) = (body(1, 300_000), body(2, 5_000));
    serve_object(&server, "/a/", &exe);
    serve_object(&server, "/a/", &dll);
    let files = [
        entry("game.exe", &exe),
        entry("a.dll", &dll),
        entry("copy/of/a.dll", &dll),
        entry("empty.ini", b""),
    ];
    let sandbox = Sandbox::new();
    let store = sandbox.store();
    let client = client_for(&server, &["/a/"]);
    let report = client
        .fetch_objects(&files, &store, &PLENTY, &Cancel::new())
        .await
        .unwrap();
    assert_eq!(report.downloaded, 2, "{report:?}");
    assert_eq!(report.reused, 1, "the empty file needs no object");
    for data in [&exe[..], &dll[..], b""] {
        let path = store.body_path(&sha(data)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), data);
        assert!(is_read_only(&path), "{}", path.display());
        assert!(crate::fsutil::is_strictly_within(
            sandbox.paths.local_root(),
            &path
        ));
    }
    assert_eq!(server.requests().len(), 2, "{:?}", server.requests());
    assert_eq!(sandbox.parts(), 0);
    // A second run downloads nothing.
    let again = client
        .fetch_objects(&files, &store, &PLENTY, &Cancel::new())
        .await
        .unwrap();
    assert_eq!(again.downloaded, 0);
    assert_eq!(again.reused, 3);
    assert_eq!(server.requests().len(), 2);
}

#[tokio::test]
async fn a_bad_object_tries_the_next_base_and_bad_everywhere_is_an_integrity_failure() {
    let data = body(3, 200_000);
    let good = entry("game.exe", &data);
    let other = body(4, data.len());
    let cases: [(&str, FileEntry, Vec<u8>); 4] = [
        // More bytes than zsize.
        (
            "over zsize",
            FileEntry {
                zsize: good.zsize - 1,
                ..good.clone()
            },
            zst(&data),
        ),
        // Decompresses beyond size (the manifest says one byte less).
        (
            "over size",
            FileEntry {
                size: good.size - 1,
                ..good.clone()
            },
            zst(&data),
        ),
        // Right size, wrong bytes.
        ("wrong hash", good.clone(), zst(&other)),
        // Not zstd at all.
        ("not zstd", good.clone(), vec![7u8; 100]),
    ];
    for (what, file, bad) in cases {
        let server = Server::start().await;
        server.route(&object_route("/a/", &file.sha256), Reply::ok(bad.clone()));
        server.route(&object_route("/c/", &file.sha256), Reply::ok(bad));
        server.route(&object_route("/b/", &file.sha256), Reply::ok(zst(&data)));
        let sandbox = Sandbox::new();
        let store = sandbox.store();
        // Bad on /a/, good on /b/.
        let result = client_for(&server, &["/a/", "/b/"])
            .fetch_objects(std::slice::from_ref(&good), &store, &PLENTY, &Cancel::new())
            .await;
        if what == "wrong hash" || what == "not zstd" {
            assert_eq!(result.unwrap().downloaded, 1, "{what}");
            assert_eq!(
                fs::read(store.body_path(&good.sha256).unwrap()).unwrap(),
                data
            );
        }
        // Bad on every base that answers.
        let sandbox = Sandbox::new();
        let store = sandbox.store();
        let result = client_for(&server, &["/a/", "/c/", "/missing/"])
            .fetch_objects(std::slice::from_ref(&file), &store, &PLENTY, &Cancel::new())
            .await;
        assert!(
            matches!(result, Err(InstallError::Integrity(_))),
            "{what}: {result:?}"
        );
        assert!(!store.contains(&file.sha256, file.size).unwrap(), "{what}");
        assert_eq!(sandbox.parts(), 0, "{what}: the part is deleted");
    }
}

#[tokio::test]
async fn an_object_on_no_base_is_unreachable_and_cancel_stops() {
    let server = Server::start().await;
    let data = body(5, 1000);
    let sandbox = Sandbox::new();
    let client = client_for(&server, &["/a/", "/b/"]);
    let files = [entry("x.big", &data)];
    let result = client
        .fetch_objects(&files, &sandbox.store(), &PLENTY, &Cancel::new())
        .await;
    assert!(
        matches!(result, Err(InstallError::Unreachable(_))),
        "{result:?}"
    );
    let cancel = Cancel::new();
    cancel.cancel();
    serve_object(&server, "/a/", &data);
    let result = client
        .fetch_objects(&files, &sandbox.store(), &PLENTY, &cancel)
        .await;
    assert!(matches!(result, Err(InstallError::Cancelled)), "{result:?}");
}

#[tokio::test]
async fn too_little_free_space_downloads_nothing() {
    let server = Server::start().await;
    let data = body(6, 50_000);
    serve_object(&server, "/a/", &data);
    let sandbox = Sandbox::new();
    let result = client_for(&server, &["/a/"])
        .fetch_objects(
            &[entry("x.big", &data)],
            &sandbox.store(),
            &Space(10),
            &Cancel::new(),
        )
        .await;
    assert!(
        matches!(result, Err(InstallError::DiskFull(_))),
        "{result:?}"
    );
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn many_objects_download_four_at_a_time_into_the_store() {
    let server = Server::start().await;
    let bodies: Vec<Vec<u8>> = (10..22).map(|seed| body(seed, 20_000)).collect();
    let files: Vec<FileEntry> = bodies
        .iter()
        .enumerate()
        .map(|(i, data)| {
            serve_object(&server, "/a/", data);
            entry(&format!("f{i}.big"), data)
        })
        .collect();
    let sandbox = Sandbox::new();
    let report = client_for(&server, &["/a/"])
        .fetch_objects(&files, &sandbox.store(), &PLENTY, &Cancel::new())
        .await
        .unwrap();
    assert_eq!(report.downloaded, bodies.len());
    for file in &files {
        assert!(sandbox.store().contains(&file.sha256, file.size).unwrap());
    }
}

#[cfg(windows)]
#[tokio::test]
async fn a_store_junction_out_of_the_data_root_is_never_followed() {
    let server = Server::start().await;
    let data = body(7, 1000);
    serve_object(&server, "/a/", &data);
    let sandbox = Sandbox::new();
    let outside = sandbox.dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    if !junction(&sandbox.paths.content_store(), &outside) {
        return;
    }
    let result = client_for(&server, &["/a/"])
        .fetch_objects(
            &[entry("x.big", &data)],
            &sandbox.store(),
            &PLENTY,
            &Cancel::new(),
        )
        .await;
    assert!(matches!(result, Err(InstallError::Unsafe(_))), "{result:?}");
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

// ---- manifest cache (S3) ---------------------------------------------------------------------

/// A client manifest for `files`, pinned and signed.
struct Release {
    keys: Keys,
    body: Vec<u8>,
    signature: Vec<u8>,
    pin: Pin,
}

fn release(id: &str, files: &[FileEntry]) -> Release {
    let keys = Keys::generate();
    let value = json!({
        "format": 2,
        "type": "release",
        "component": "client",
        "game": "zerohour",
        "id": id,
        "min_launcher": "1.0.15",
        "data_formats": [7],
        "files": files
            .iter()
            .map(|f| json!({ "path": f.path, "size": f.size, "zsize": f.zsize, "sha256": f.sha256 }))
            .collect::<Vec<_>>(),
    });
    let body = bytes(&value);
    let signature = keys.release.sign(&body);
    let pin = Pin {
        id: id.into(),
        sha256: sha(&body),
    };
    Release {
        keys,
        body,
        signature,
        pin,
    }
}

#[test]
fn a_cached_manifest_is_reverified_on_every_read_and_a_tampered_one_is_refused() {
    let sandbox = Sandbox::new();
    let store = sandbox.store();
    let data = body(8, 100);
    let r = release("250101_QFE2", &[entry("genonline_zerohour.exe", &data)]);
    let trusted = r.keys.trusted();
    let read = || store.cached_client_manifest(&r.pin, V2Game::ZeroHour, &trusted, launcher());
    assert_eq!(read(), CachedManifest::Missing);
    store
        .cache_client_manifest(V2Game::ZeroHour, &r.pin.id, &r.body, &r.signature)
        .unwrap();
    let CachedManifest::Valid(cached) = read() else {
        panic!("expected the cached manifest");
    };
    assert_eq!(cached.files[0].sha256, sha(&data));
    let cached_path = sandbox
        .paths
        .content_store()
        .join("manifests")
        .join("zerohour")
        .join("client")
        .join("250101_QFE2.json");
    assert!(cached_path.is_file());
    // The cache is per game: the Generals cache does not hold it.
    assert_eq!(
        store.cached_client_manifest(&r.pin, V2Game::Generals, &trusted, launcher()),
        CachedManifest::Missing
    );
    assert!(cached_path.is_file());
    // Tampered bytes (still parseable JSON) and a signature by another key are both refused.
    let mut tampered = r.body.clone();
    tampered.push(b'\n');
    fs::write(&cached_path, &tampered).unwrap();
    assert!(matches!(read(), CachedManifest::Refused(_)));
    assert!(!cached_path.exists(), "a refused manifest is deleted");
    store
        .cache_client_manifest(
            V2Game::ZeroHour,
            &r.pin.id,
            &r.body,
            &Keys::generate().release.sign(&r.body),
        )
        .unwrap();
    assert!(matches!(read(), CachedManifest::Refused(_)));
    // An unsafe id is never a path.
    assert!(
        store
            .cache_client_manifest(V2Game::ZeroHour, "../evil", &r.body, &r.signature)
            .is_err()
    );
}

// ---- client folder build (S4) ----------------------------------------------------------------

pub(super) fn client_release(id: &str, files: &[(&str, &[u8])]) -> ClientRelease {
    ClientRelease {
        id: id.into(),
        min_launcher: None,
        data_formats: vec![7],
        crc: Default::default(),
        files: files.iter().map(|(path, data)| entry(path, data)).collect(),
    }
}

/// Puts the bodies of `files` into the store, as a download would.
pub(super) fn stock(store: &ObjectStore, files: &[(&str, &[u8])]) {
    for (_, data) in files {
        let part = store.new_part().unwrap();
        fs::write(&part, data).unwrap();
        store
            .admit(store::VerifiedPart::new(part, &sha(data)))
            .unwrap();
    }
}

const MANIFEST_SHA: &str = "ab";

fn manifest_sha(id: &str) -> String {
    sha(format!("{MANIFEST_SHA}{id}").as_bytes())
}

/// Stocks and builds release `id` with an exe whose content names the release.
fn build(sandbox: &Sandbox, id: &str) -> ClientRelease {
    build_for(sandbox, &sandbox.folders(), id)
}

/// [`build`] for the client folders of another channel or game.
fn build_for(sandbox: &Sandbox, folders: &ClientFolders, id: &str) -> ClientRelease {
    let exe = format!("exe of {id}").into_bytes();
    let files: [(&str, &[u8]); 3] = [
        ("generalsonline.exe", &exe),
        ("Data/INI/a.ini", b"shared ini"),
        ("empty.txt", b""),
    ];
    stock(&sandbox.store(), &files);
    let release = client_release(id, &files);
    folders
        .build(
            &sandbox.store(),
            &release,
            &manifest_sha(id),
            &Cancel::new(),
        )
        .unwrap();
    release
}

fn exe_of(folder: &Path) -> String {
    String::from_utf8(fs::read(folder.join("generalsonline.exe")).unwrap()).unwrap()
}

#[test]
fn building_the_new_folder_hard_links_verifies_and_marks_it_complete_last() {
    let sandbox = Sandbox::new();
    let folders = sandbox.folders();
    assert_eq!(folders.staged(), None);
    let files: [(&str, &[u8]); 2] = [("game.exe", b"exe"), ("Data/x.ini", b"ini")];
    stock(&sandbox.store(), &files);
    let release = client_release("r1", &files);
    let report = folders
        .build(
            &sandbox.store(),
            &release,
            &manifest_sha("r1"),
            &Cancel::new(),
        )
        .unwrap();
    assert_eq!(
        report,
        client_folder::BuildReport {
            linked: 2,
            copied: 0
        }
    );
    let staging = folders.staging();
    assert_eq!(
        staging,
        sandbox
            .paths
            .client_folders()
            .join("live")
            .join(".zerohour-new")
    );
    for (path, data) in files {
        let file = staging.join(path);
        assert_eq!(fs::read(&file).unwrap(), data);
        assert!(is_read_only(&file));
    }
    assert_eq!(folders.staged().unwrap().id, "r1");
}

#[test]
fn the_copy_fallback_verifies_hashes_and_refuses_a_wrong_copy() {
    let sandbox = Sandbox::new();
    let store = sandbox.store();
    let folders = sandbox.folders();
    let files: [(&str, &[u8]); 2] = [("game.exe", b"exe bytes"), ("b.dll", b"dll bytes")];
    stock(&store, &files);
    let release = client_release("r1", &files);
    let no_links = |_: &Path, _: &Path| Err(io::Error::other("no hard links here"));
    let report = folders
        .build_with(
            &store,
            &release,
            &manifest_sha("r1"),
            &Cancel::new(),
            &no_links,
        )
        .unwrap();
    assert_eq!(report.copied, 2);
    assert!(is_read_only(&folders.staging().join("game.exe")));
    assert!(folders.staged().is_some());
    // A store body changed behind the launcher's back (same size): the copy is refused and the
    // folder is not complete.
    let body = store.body_path(&sha(b"exe bytes")).unwrap();
    let mut permissions = fs::metadata(&body).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&body, permissions).unwrap();
    fs::write(&body, b"EXE BYTES").unwrap();
    let result = folders.build_with(
        &store,
        &release,
        &manifest_sha("r1"),
        &Cancel::new(),
        &no_links,
    );
    assert!(
        matches!(result, Err(InstallError::Integrity(_))),
        "{result:?}"
    );
    assert_eq!(folders.staged(), None);
}

#[test]
fn a_body_missing_from_the_store_or_a_reserved_name_stops_the_build() {
    let sandbox = Sandbox::new();
    let release = client_release("r1", &[("game.exe", b"never stocked")]);
    let result = sandbox.folders().build(
        &sandbox.store(),
        &release,
        &manifest_sha("r1"),
        &Cancel::new(),
    );
    assert!(
        matches!(result, Err(InstallError::Missing(_))),
        "{result:?}"
    );
    let files: [(&str, &[u8]); 1] = [(".GenOnline-Release.json", b"{}")];
    stock(&sandbox.store(), &files);
    let result = sandbox.folders().build(
        &sandbox.store(),
        &client_release("r1", &files),
        &manifest_sha("r1"),
        &Cancel::new(),
    );
    assert!(matches!(result, Err(InstallError::Unsafe(_))), "{result:?}");
    assert_eq!(sandbox.folders().staged(), None);
}

// ---- swap and recovery (S4) ------------------------------------------------------------------

pub(super) struct Running(pub(super) bool);

impl ClientProcesses for Running {
    fn runs_from(&self, _: &Path) -> bool {
        self.0
    }
}

pub(super) const IDLE: Running = Running(false);

#[test]
fn the_swap_moves_the_old_release_aside_and_records_the_new_one() {
    let sandbox = Sandbox::new();
    let (store, folders) = (sandbox.store(), sandbox.folders());
    assert!(matches!(
        folders.swap(&store, &IDLE),
        Err(InstallError::NotComplete)
    ));
    build(&sandbox, "r1");
    let first = folders.swap(&store, &IDLE).unwrap();
    assert_eq!(first.previous, None);
    assert_eq!(folders.installed().unwrap().id, "r1");
    assert_eq!(
        folders.installed().unwrap().manifest_sha256,
        manifest_sha("r1")
    );
    assert_eq!(exe_of(&folders.current()), "exe of r1");
    build(&sandbox, "r2");
    let second = folders.swap(&store, &IDLE).unwrap();
    assert_eq!(second.previous.as_deref(), Some("r1"));
    assert_eq!(exe_of(&folders.current()), "exe of r2");
    assert_eq!(exe_of(&folders.release_dir("r1").unwrap()), "exe of r1");
    assert!(!folders.staging().exists());
    let record = sandbox
        .paths
        .client_folders()
        .join("live")
        .join("zerohour.json");
    assert!(record.is_file());
    assert_eq!(folders.installed().unwrap().id, "r2");
    // Swapping r1 in again when releases\r2 already exists deletes the old folder instead, and
    // the store bodies stay read-only.
    build(&sandbox, "r1");
    folders.swap(&store, &IDLE).unwrap();
    build(&sandbox, "r2");
    folders.swap(&store, &IDLE).unwrap();
    assert_eq!(exe_of(&folders.current()), "exe of r2");
    assert_eq!(
        fs::read_dir(
            sandbox
                .paths
                .client_folders()
                .join("live")
                .join("releases")
                .join("zerohour")
        )
        .unwrap()
        .count(),
        2,
        "releases\\r1 and releases\\r2, no trash left"
    );
    assert!(is_read_only(&store.body_path(&sha(b"shared ini")).unwrap()));
    assert_eq!(folders.recover(&store).unwrap(), Recovery::Intact);
}

#[test]
fn a_running_game_blocks_the_swap_and_nothing_changes() {
    let sandbox = Sandbox::new();
    let (store, folders) = (sandbox.store(), sandbox.folders());
    build(&sandbox, "r1");
    folders.swap(&store, &IDLE).unwrap();
    build(&sandbox, "r2");
    let result = folders.swap(&store, &Running(true));
    assert!(
        matches!(result, Err(InstallError::GameRunning)),
        "{result:?}"
    );
    assert_eq!(exe_of(&folders.current()), "exe of r1");
    assert_eq!(folders.installed().unwrap().id, "r1");
    assert_eq!(folders.staged().unwrap().id, "r2");
    // Recovery keeps the complete build for a later swap.
    assert_eq!(folders.recover(&store).unwrap(), Recovery::Intact);
    assert_eq!(folders.staged().unwrap().id, "r2");
    folders.swap(&store, &IDLE).unwrap();
    assert_eq!(exe_of(&folders.current()), "exe of r2");
}

/// A file in the new folder held open without delete sharing (an antivirus scan, the indexer,
/// a preview pane) makes Windows refuse the second rename. The swap puts the old client back,
/// and a recovery that cannot finish the rename rolls back: the channel always keeps a client
/// (verifier blocker).
#[cfg(windows)]
#[test]
fn a_refused_second_rename_never_leaves_the_channel_without_a_client() {
    use std::os::windows::fs::OpenOptionsExt;
    /// `FILE_SHARE_READ` only: no delete (and so no rename of the folder) while it is open.
    const SHARE_READ: u32 = 1;
    let hold = |folder: &Path| {
        let file = fs::read_dir(folder)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.is_file()
                    && p.file_name()
                        .is_some_and(|n| n != client_folder::IDENTITY_FILE)
            })
            .unwrap();
        fs::OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ)
            .open(file)
            .unwrap()
    };

    // The swap itself: the second rename is refused, the old client comes back at once.
    let sandbox = Sandbox::new();
    let (store, folders) = (sandbox.store(), sandbox.folders());
    build(&sandbox, "r1");
    folders.swap(&store, &IDLE).unwrap();
    build(&sandbox, "r2");
    let held = hold(&folders.staging());
    assert!(folders.swap(&store, &IDLE).is_err());
    assert_eq!(exe_of(&folders.current()), "exe of r1");
    assert_eq!(folders.installed().unwrap().id, "r1");
    drop(held);
    folders.swap(&store, &IDLE).unwrap();
    assert_eq!(exe_of(&folders.current()), "exe of r2");

    // A crash between the renames, then a recovery that cannot finish the second one: the
    // previous release comes back.
    let sandbox = Sandbox::new();
    let (store, folders) = (sandbox.store(), sandbox.folders());
    build(&sandbox, "r1");
    folders.swap(&store, &IDLE).unwrap();
    build(&sandbox, "r2");
    assert!(folders.swap_until(&store, &IDLE, true).is_err());
    let held = hold(&folders.staging());
    assert_eq!(
        folders.recover(&store).unwrap(),
        Recovery::RolledBack("r1".into())
    );
    assert_eq!(exe_of(&folders.current()), "exe of r1");
    drop(held);
}

#[test]
fn a_crash_after_the_first_rename_finishes_with_a_complete_new_folder() {
    let sandbox = Sandbox::new();
    let (store, folders) = (sandbox.store(), sandbox.folders());
    build(&sandbox, "r1");
    folders.swap(&store, &IDLE).unwrap();
    build(&sandbox, "r2");
    assert!(folders.swap_until(&store, &IDLE, true).is_err());
    assert!(
        !folders.current().exists(),
        "the crash left no client folder"
    );
    assert_eq!(
        folders.recover(&store).unwrap(),
        Recovery::Finished("r2".into())
    );
    assert_eq!(exe_of(&folders.current()), "exe of r2");
    assert_eq!(folders.installed().unwrap().id, "r2");
    assert_eq!(exe_of(&folders.release_dir("r1").unwrap()), "exe of r1");
}

#[test]
fn a_crash_after_the_first_rename_with_an_incomplete_new_folder_rolls_back() {
    let sandbox = Sandbox::new();
    let (store, folders) = (sandbox.store(), sandbox.folders());
    build(&sandbox, "r1");
    folders.swap(&store, &IDLE).unwrap();
    build(&sandbox, "r2");
    assert!(folders.swap_until(&store, &IDLE, true).is_err());
    // The new folder lost its completion marker (as if the build had not finished).
    fs::remove_file(folders.staging().join(client_folder::IDENTITY_FILE)).unwrap();
    assert_eq!(
        folders.recover(&store).unwrap(),
        Recovery::RolledBack("r1".into())
    );
    assert_eq!(exe_of(&folders.current()), "exe of r1");
    assert_eq!(folders.installed().unwrap().id, "r1");
    assert!(
        !folders.staging().exists(),
        "the incomplete build is deleted"
    );
    assert!(is_read_only(&store.body_path(&sha(b"shared ini")).unwrap()));
}

#[test]
fn a_crash_after_the_second_rename_rewrites_the_record() {
    let sandbox = Sandbox::new();
    let (store, folders) = (sandbox.store(), sandbox.folders());
    build(&sandbox, "r1");
    folders.swap(&store, &IDLE).unwrap();
    let r1_record = fs::read(folders.record()).unwrap();
    build(&sandbox, "r2");
    folders.swap(&store, &IDLE).unwrap();
    // As if the launcher died before replacing client\live.json.
    fs::write(folders.record(), r1_record).unwrap();
    assert_eq!(
        folders.recover(&store).unwrap(),
        Recovery::Finished("r2".into())
    );
    assert_eq!(folders.installed().unwrap().id, "r2");
}

#[test]
fn a_fresh_data_root_has_no_client_and_an_interrupted_first_build_is_cleared() {
    let sandbox = Sandbox::new();
    let (store, folders) = (sandbox.store(), sandbox.folders());
    assert_eq!(folders.recover(&store).unwrap(), Recovery::NoClient);
    fs::create_dir_all(folders.staging().join("Data")).unwrap();
    fs::write(folders.staging().join("Data").join("half.big"), b"x").unwrap();
    assert_eq!(folders.recover(&store).unwrap(), Recovery::NoClient);
    assert!(!folders.staging().exists());
    assert!(ClientFolders::new(&sandbox.paths, ".live", V2Game::ZeroHour).is_err());
    assert!(ClientFolders::new(&sandbox.paths, "a/b", V2Game::ZeroHour).is_err());
}

#[test]
fn client_folders_are_per_channel_and_game_with_their_record_staging_and_releases_in_the_channel() {
    let sandbox = Sandbox::new();
    let clients = sandbox.paths.client_folders();
    for channel in ["live", "test", "dev"] {
        for game in V2Game::ALL {
            let folders = ClientFolders::new(&sandbox.paths, channel, game).unwrap();
            let dir = clients.join(channel);
            let name = game.machine_name();
            assert_eq!(folders.current(), dir.join(name));
            assert_eq!(folders.staging(), dir.join(format!(".{name}-new")));
            assert_eq!(folders.record(), dir.join(format!("{name}.json")));
            assert_eq!(
                folders.release_dir("r1").unwrap(),
                dir.join("releases").join(name).join("r1")
            );
            assert!(folders.release_dir("../r1").is_err());
        }
    }
}

#[test]
fn the_games_of_a_channel_swap_and_recover_independently() {
    let sandbox = Sandbox::new();
    let store = sandbox.store();
    let zero_hour = sandbox.folders();
    let generals = ClientFolders::new(&sandbox.paths, "live", V2Game::Generals).unwrap();
    let test_client = ClientFolders::new(&sandbox.paths, "test", V2Game::Generals).unwrap();
    build_for(&sandbox, &zero_hour, "z1");
    zero_hour.swap(&store, &IDLE).unwrap();
    build_for(&sandbox, &generals, "g1");
    generals.swap(&store, &IDLE).unwrap();
    build_for(&sandbox, &test_client, "g1");
    test_client.swap(&store, &IDLE).unwrap();
    assert_eq!(exe_of(&zero_hour.current()), "exe of z1");
    assert_eq!(exe_of(&generals.current()), "exe of g1");
    assert_eq!(generals.installed().unwrap().id, "g1");
    assert_eq!(test_client.installed().unwrap().id, "g1");

    // The same release id on two channels: each keeps its own earlier release.
    build_for(&sandbox, &generals, "g2");
    assert_eq!(
        generals.swap(&store, &IDLE).unwrap().previous.as_deref(),
        Some("g1")
    );
    build_for(&sandbox, &test_client, "g2");
    test_client.swap(&store, &IDLE).unwrap();
    assert_eq!(exe_of(&generals.release_dir("g1").unwrap()), "exe of g1");
    assert_eq!(exe_of(&test_client.release_dir("g1").unwrap()), "exe of g1");
    assert!(!zero_hour.release_dir("g1").unwrap().exists());

    // A crash in the Generals swap leaves Zero Hour alone; recovery finishes Generals only.
    build_for(&sandbox, &generals, "g3");
    assert!(generals.swap_until(&store, &IDLE, true).is_err());
    assert!(!generals.current().exists());
    assert_eq!(zero_hour.recover(&store).unwrap(), Recovery::Intact);
    assert_eq!(exe_of(&zero_hour.current()), "exe of z1");
    assert!(generals.staging().exists(), "Zero Hour's recovery kept it");
    assert_eq!(
        generals.recover(&store).unwrap(),
        Recovery::Finished("g3".into())
    );
    assert_eq!(exe_of(&generals.current()), "exe of g3");
    assert_eq!(generals.installed().unwrap().id, "g3");
    assert_eq!(exe_of(&generals.release_dir("g2").unwrap()), "exe of g2");
    assert_eq!(zero_hour.installed().unwrap().id, "z1");

    // An interrupted Generals swap whose new folder is incomplete rolls back to g3.
    build_for(&sandbox, &generals, "g4");
    assert!(generals.swap_until(&store, &IDLE, true).is_err());
    fs::remove_file(generals.staging().join(client_folder::IDENTITY_FILE)).unwrap();
    assert_eq!(
        generals.recover(&store).unwrap(),
        Recovery::RolledBack("g3".into())
    );
    assert_eq!(exe_of(&generals.current()), "exe of g3");
    assert!(!generals.staging().exists());
    assert_eq!(test_client.recover(&store).unwrap(), Recovery::Intact);
    assert_eq!(exe_of(&test_client.current()), "exe of g2");
}

#[cfg(windows)]
#[test]
fn a_channel_junction_out_of_the_data_root_is_never_followed() {
    let sandbox = Sandbox::new();
    let store = sandbox.store();
    let files: [(&str, &[u8]); 1] = [("game.exe", b"exe")];
    stock(&store, &files);
    let outside = sandbox.dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(sandbox.paths.client_folders()).unwrap();
    if !junction(&sandbox.paths.client_folders().join("live"), &outside) {
        return;
    }
    let folders = sandbox.folders();
    let result = folders.build(
        &store,
        &client_release("r1", &files),
        &manifest_sha("r1"),
        &Cancel::new(),
    );
    assert!(matches!(result, Err(InstallError::Unsafe(_))), "{result:?}");
    assert!(matches!(
        folders.recover(&store),
        Err(InstallError::Unsafe(_))
    ));
    assert_eq!(folders.installed(), None);
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

#[cfg(windows)]
#[test]
fn a_client_junction_out_of_the_data_root_is_never_followed() {
    let sandbox = Sandbox::new();
    let store = sandbox.store();
    let files: [(&str, &[u8]); 1] = [("game.exe", b"exe")];
    stock(&store, &files);
    let outside = sandbox.dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    if !junction(&sandbox.paths.client_folders(), &outside) {
        return;
    }
    let folders = sandbox.folders();
    let result = folders.build(
        &store,
        &client_release("r1", &files),
        &manifest_sha("r1"),
        &Cancel::new(),
    );
    assert!(matches!(result, Err(InstallError::Unsafe(_))), "{result:?}");
    assert!(matches!(
        folders.recover(&store),
        Err(InstallError::Unsafe(_))
    ));
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

#[cfg(windows)]
#[test]
fn a_junction_inside_a_deleted_folder_is_removed_not_followed() {
    let sandbox = Sandbox::new();
    let (store, folders) = (sandbox.store(), sandbox.folders());
    let outside = sandbox.dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep.txt"), b"keep").unwrap();
    fs::create_dir_all(folders.staging()).unwrap();
    if !junction(&folders.staging().join("link"), &outside) {
        return;
    }
    build(&sandbox, "r1");
    assert_eq!(fs::read(outside.join("keep.txt")).unwrap(), b"keep");
    assert!(!folders.staging().join("link").exists());
    let _ = store;
}

// ---- the whole client install over the network (S2-S4) ---------------------------------------

#[tokio::test]
async fn a_checked_release_is_downloaded_built_and_swapped_in() {
    let server = Server::start().await;
    let exe = body(30, 120_000);
    let ini = body(31, 4_000);
    let files = [
        entry("genonline_zerohour.exe", &exe),
        entry("plugins/genonline_eos/x.ini", &ini),
    ];
    serve_object(&server, "/a/", &exe);
    serve_object(&server, "/a/", &ini);
    let r = release("250101_QFE2", &files);
    let pointer = bytes(&json!({
        "format": 2,
        "type": "channel",
        "channel": "live",
        "game": "zerohour",
        "sequence": 7,
        "expires": "2027-02-18T12:00:00Z",
        "client": { "id": "250101_QFE2", "sha256": r.pin.sha256 },
    }));
    let routes = [
        ("v2/channels/live/zerohour.json", pointer.clone()),
        (
            "v2/channels/live/zerohour.json.minisig",
            r.keys.channel.sign(&pointer),
        ),
        (
            "v2/releases/zerohour/client/250101_QFE2.json",
            r.body.clone(),
        ),
        (
            "v2/releases/zerohour/client/250101_QFE2.json.minisig",
            r.signature.clone(),
        ),
    ];
    for (path, reply) in routes {
        server.route(&format!("GET /a/{path}"), Reply::ok(reply));
    }
    let sandbox = Sandbox::new();
    let client = client_for(&server, &["/a/"]);
    let outcome = client
        .check(
            "live",
            V2Game::ZeroHour,
            &r.keys.trusted(),
            &SequenceStore::new(&sandbox.paths),
            now(),
            launcher(),
        )
        .await;
    let Outcome::Valid(target) = outcome else {
        panic!("expected valid: {outcome:?}");
    };
    let swapped = client_folder::install_client(
        &client,
        &target,
        &sandbox.paths,
        &IDLE,
        &PLENTY,
        &Cancel::new(),
    )
    .await
    .unwrap();
    assert_eq!(swapped.installed.id, "250101_QFE2");
    assert_eq!(swapped.installed.manifest_sha256, r.pin.sha256);
    let folders = sandbox.folders();
    assert_eq!(
        fs::read(folders.current().join("genonline_zerohour.exe")).unwrap(),
        exe
    );
    assert_eq!(
        fs::read(
            folders
                .current()
                .join("plugins")
                .join("genonline_eos")
                .join("x.ini")
        )
        .unwrap(),
        ini
    );
    assert!(matches!(
        sandbox.store().cached_client_manifest(
            &r.pin,
            V2Game::ZeroHour,
            &r.keys.trusted(),
            launcher()
        ),
        CachedManifest::Valid(_)
    ));
}
