//! The hard-link store (PATCH_FORMAT 7.1, phase B1): `store\files\<aa>\<sha256>` holds
//! uncompressed, read-only bodies; a body enters only after its hash verified, by an atomic
//! rename from `store\tmp\`; `store\manifests\<game>\client\<id>.json(+.minisig)` caches verified
//! client manifests and `store\manifests\<game>\pack\<name>\<id>.json(+.minisig)` official pack
//! manifests (phase B2, per game since the publisher); both are re-verified against their pin on
//! every read.
//!
//! Every path is the data root ([`AppPaths::local_root`]) plus fixed names, checked ids and hex
//! hashes, and every write, rename or delete first passes [`guard`]: the path lies below the data
//! root and no existing component between them is a link or junction (11.4).

use super::{
    AREA, ClientRelease, MAX_RELEASE_BYTES, MAX_SIGNATURE_BYTES, PackPin, PackRelease, Pin,
    TrustedKeys, V2Game, Verdict, parse_client, parse_pack, safe_segment,
};
use crate::{
    fsutil,
    paths::AppPaths,
    selfupdate::Version,
    updater::{Cancel, diskspace},
};
use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
};

/// The SHA-256 of no bytes: an empty file needs no object.
pub const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// Everything that can stop downloading objects, building a client folder or swapping it.
#[derive(Debug)]
pub enum InstallError {
    /// An object's size or hash was wrong on every base that served it, or a copied file differs
    /// from its hash (6.6 "integrity failure").
    Integrity(String),
    /// No base served an object.
    Unreachable(String),
    /// A path would leave the data root or pass through a link or junction, or a name or id is
    /// not safe (11.4).
    Unsafe(String),
    /// The store lacks a body the release needs.
    Missing(String),
    /// `client\.<channel>-new\` is not a complete build.
    NotComplete,
    /// A process runs from `client\<channel>\`: the swap waits for it to exit (6.3 step 2).
    GameRunning,
    Cancelled,
    DiskFull(String),
    Io(io::Error),
}

impl fmt::Display for InstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Integrity(detail) => write!(f, "Integrity failure: {detail}"),
            Self::Unreachable(detail) => write!(f, "Unreachable: {detail}"),
            Self::Unsafe(detail) => write!(f, "Unsafe path: {detail}"),
            Self::Missing(detail) => write!(f, "Missing from the store: {detail}"),
            Self::NotComplete => f.write_str("The new client folder is not complete"),
            Self::GameRunning => f.write_str("A game runs from the client folder"),
            Self::Cancelled => f.write_str("Cancelled"),
            Self::DiskFull(detail) => write!(f, "The disk is full: {detail}"),
            Self::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for InstallError {}

impl From<io::Error> for InstallError {
    /// [`InstallError::Unsafe`] when [`guard`] refused the path.
    fn from(error: io::Error) -> Self {
        if is_guard_error(&error) {
            Self::Unsafe(error.to_string())
        } else if diskspace::is_disk_full(&error) {
            Self::DiskFull(error.to_string())
        } else {
            Self::Io(error)
        }
    }
}

/// `path` lies strictly below `root` and no existing component from `root` down to it is a link
/// or junction. The error is `PermissionDenied` around a [`fsutil::PathError`].
pub fn guard(root: &Path, path: &Path) -> io::Result<()> {
    let refused = |error: fsutil::PathError| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            GuardError(format!("{}: {error}", path.display()), error),
        )
    };
    if !fsutil::is_strictly_within(root, path) {
        return Err(refused(fsutil::PathError::Escapes));
    }
    fsutil::ensure_no_reparse_below(root, path).map_err(refused)
}

#[derive(Debug)]
struct GuardError(String, fsutil::PathError);

impl fmt::Display for GuardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GuardError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.1)
    }
}

/// True when a guard refused `error`.
fn is_guard_error(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.is::<GuardError>())
}

/// Clears the read-only attribute of `path` (a file, not followed through a link).
fn make_writable(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    let mut permissions = metadata.permissions();
    if permissions.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

/// Sets the read-only attribute of `path`.
pub(super) fn make_read_only(path: &Path) -> io::Result<()> {
    let mut permissions = fs::metadata(path)?.permissions();
    if !permissions.readonly() {
        permissions.set_readonly(true);
        fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

/// Deletes `path` (a file or a whole folder) below `root` after [`guard`]. Links and junctions
/// inside are removed themselves, never followed. Read-only files are made writable first; since
/// a hard link shares that attribute with the store body, the caller re-protects the store
/// ([`ObjectStore::protect`]). A missing path is fine.
pub fn remove_tree(root: &Path, path: &Path) -> io::Result<()> {
    guard(root, path)?;
    remove_unfollowed(path)
}

fn remove_unfollowed(path: &Path) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if fsutil::is_reparse_point(path)? {
        // A junction or a directory symbolic link is a directory entry; a file link a file.
        return fs::remove_dir(path).or_else(|_| fs::remove_file(path));
    }
    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            remove_unfollowed(&entry?.path())?;
        }
        fs::remove_dir(path)
    } else {
        make_writable(path)?;
        fs::remove_file(path)
    }
}

/// A downloaded object whose decompressed size and SHA-256 were verified: the only way into the
/// store ([`ObjectStore::admit`]).
#[derive(Debug)]
pub struct VerifiedPart {
    path: PathBuf,
    sha256: String,
}

impl VerifiedPart {
    /// Only the object download (which hashed every byte) and [`ObjectStore::admit_empty`]
    /// create one.
    pub(super) fn new(path: PathBuf, sha256: &str) -> Self {
        Self {
            path,
            sha256: sha256.to_ascii_lowercase(),
        }
    }
}

/// What a cached client (or pack) manifest read gave.
#[derive(Debug, PartialEq, Eq)]
pub enum CachedManifest<T = ClientRelease> {
    Valid(T),
    Missing,
    /// It failed its pin, signature or checks (tampered or stale); it was deleted.
    Refused(String),
}

/// The store under the data root.
#[derive(Clone, Debug)]
pub struct ObjectStore {
    root: PathBuf,
    dir: PathBuf,
}

impl ObjectStore {
    pub fn new(paths: &AppPaths) -> Self {
        Self {
            root: paths.local_root().to_path_buf(),
            dir: paths.content_store(),
        }
    }

    /// The data root every store path lies below.
    pub fn data_root(&self) -> &Path {
        &self.root
    }

    /// `store\`.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn files_dir(&self) -> PathBuf {
        self.dir.join("files")
    }

    fn tmp_dir(&self) -> PathBuf {
        self.dir.join("tmp")
    }

    /// `store\files\<aa>\<sha256>` for a 64-digit hex hash (lowercased); `None` otherwise.
    pub fn body_path(&self, sha256: &str) -> Option<PathBuf> {
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let sha256 = sha256.to_ascii_lowercase();
        Some(self.files_dir().join(&sha256[..2]).join(&sha256))
    }

    fn body(&self, sha256: &str) -> io::Result<PathBuf> {
        let path = self.body_path(sha256).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{sha256:?} is not a SHA-256"),
            )
        })?;
        guard(&self.root, &path)?;
        Ok(path)
    }

    /// The body of `sha256` is in the store as a plain file of `size` bytes. Bodies were verified
    /// when they entered and are read-only; their content is not re-hashed here (the health
    /// check of PATCH_FORMAT 8 does that).
    pub fn contains(&self, sha256: &str, size: u64) -> io::Result<bool> {
        let path = self.body(sha256)?;
        match fs::symlink_metadata(&path) {
            Ok(metadata) => Ok(metadata.is_file() && metadata.len() == size),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// The verified body of `sha256` for a client or pack folder, or why it cannot be used.
    pub fn verified_body(&self, sha256: &str, size: u64) -> Result<PathBuf, InstallError> {
        let path = self.body(sha256)?;
        if !self.contains(sha256, size)? {
            return Err(InstallError::Missing(format!("{sha256} ({size} bytes)")));
        }
        Ok(path)
    }

    /// A new, unused `store\tmp\<token>.part` path (the folder is created).
    pub fn new_part(&self) -> io::Result<PathBuf> {
        let tmp = self.tmp_dir();
        guard(&self.root, &tmp)?;
        fs::create_dir_all(&tmp)?;
        guard(&self.root, &tmp)?;
        Ok(tmp.join(format!("{}.part", fsutil::unique_token())))
    }

    /// Moves a verified part into the store, read-only, by an atomic rename. A body already
    /// there with the right size is kept (the part is deleted).
    pub fn admit(&self, part: VerifiedPart) -> io::Result<PathBuf> {
        let target = self.body(&part.sha256)?;
        guard(&self.root, &part.path)?;
        let size = fs::metadata(&part.path)?.len();
        let result = (|| {
            if self.contains(&part.sha256, size)? {
                remove_unfollowed(&part.path)?;
                return Ok(target.clone());
            }
            if fs::symlink_metadata(&target).is_ok() {
                // A body of the wrong size or kind: replace it.
                remove_unfollowed(&target)?;
            }
            let parent = target.parent().expect("a body has a folder");
            fs::create_dir_all(parent)?;
            guard(&self.root, &target)?;
            make_read_only(&part.path)?;
            fs::rename(&part.path, &target)?;
            Ok(target.clone())
        })();
        if result.is_err() {
            let _ = remove_unfollowed(&part.path);
        }
        result
    }

    /// The body of an empty file: written here, no object needed.
    pub fn admit_empty(&self) -> io::Result<PathBuf> {
        if self.contains(EMPTY_SHA256, 0)? {
            return self.body(EMPTY_SHA256);
        }
        let part = self.new_part()?;
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)?
            .sync_all()?;
        self.admit(VerifiedPart::new(part, EMPTY_SHA256))
    }

    /// Clears `store\tmp\` (partial downloads; PATCH_FORMAT 7.1 clears it at start-up).
    pub fn clear_tmp(&self) -> io::Result<()> {
        remove_tree(&self.root, &self.tmp_dir())
    }

    /// Sets the read-only attribute again on every body that lost it (deleting a hard link of a
    /// body in a release folder clears it on the body too).
    pub fn protect(&self) -> io::Result<()> {
        let files = self.files_dir();
        guard(&self.root, &files)?;
        let Ok(prefixes) = fs::read_dir(&files) else {
            return Ok(());
        };
        for prefix in prefixes {
            let prefix = prefix?.path();
            if fsutil::is_reparse_point(&prefix)? || !prefix.is_dir() {
                continue;
            }
            for body in fs::read_dir(&prefix)? {
                let body = body?.path();
                let metadata = fs::symlink_metadata(&body)?;
                if metadata.is_file() && !fsutil::is_reparse_point(&body)? {
                    make_read_only(&body)?;
                }
            }
        }
        Ok(())
    }

    // ---- manifest cache (7.1) -----------------------------------------------------------------

    fn client_manifest_paths(&self, game: V2Game, id: &str) -> io::Result<(PathBuf, PathBuf)> {
        if !safe_segment(id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{id:?} is not a release id"),
            ));
        }
        let dir = self
            .dir
            .join("manifests")
            .join(game.machine_name())
            .join("client");
        let body = dir.join(format!("{id}.json"));
        let signature = dir.join(format!("{id}.json.minisig"));
        guard(&self.root, &body)?;
        guard(&self.root, &signature)?;
        Ok((body, signature))
    }

    /// Caches a client manifest of `game` the check verified (its exact bytes and signature),
    /// atomically.
    pub fn cache_client_manifest(
        &self,
        game: V2Game,
        id: &str,
        body: &[u8],
        signature: &[u8],
    ) -> io::Result<()> {
        let (body_path, signature_path) = self.client_manifest_paths(game, id)?;
        fsutil::atomic_write(&signature_path, signature)?;
        fsutil::atomic_write(&body_path, body)
    }

    /// The cached manifest of `pin` for `game`, re-verified like a downloaded one (pinned sha256,
    /// release-key signature, the game and every other check). A cached pair that fails is deleted
    /// and refused.
    pub fn cached_client_manifest(
        &self,
        pin: &Pin,
        game: V2Game,
        keys: &TrustedKeys,
        launcher: Version,
    ) -> CachedManifest {
        let Ok((body_path, signature_path)) = self.client_manifest_paths(game, &pin.id) else {
            return CachedManifest::Refused(format!("{:?} is not a release id", pin.id));
        };
        let body = match fsutil::read_limited(&body_path, MAX_RELEASE_BYTES) {
            Ok(body) => body,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return CachedManifest::Missing;
            }
            Err(error) => return self.refuse(pin, &body_path, &signature_path, error.to_string()),
        };
        let signature = match fsutil::read_limited(&signature_path, MAX_SIGNATURE_BYTES) {
            Ok(signature) => signature,
            Err(error) => return self.refuse(pin, &body_path, &signature_path, error.to_string()),
        };
        match parse_client(&body, &signature, pin, game, keys, launcher) {
            Verdict::Valid(release) => CachedManifest::Valid(release),
            Verdict::LauncherTooOld(detail)
            | Verdict::Stale(detail)
            | Verdict::Unreachable(detail)
            | Verdict::Invalid(detail) => self.refuse(pin, &body_path, &signature_path, detail),
        }
    }

    fn refuse(&self, pin: &Pin, body: &Path, signature: &Path, detail: String) -> CachedManifest {
        self.refuse_cached(
            &format!("client manifest {}", pin.id),
            body,
            signature,
            detail,
        )
    }

    fn refuse_cached<T>(
        &self,
        what: &str,
        body: &Path,
        signature: &Path,
        detail: String,
    ) -> CachedManifest<T> {
        crate::log::warning(
            AREA,
            &format!("The cached {what} is refused and deleted: {detail}"),
        );
        let _ = remove_tree(&self.root, body);
        let _ = remove_tree(&self.root, signature);
        CachedManifest::Refused(detail)
    }

    fn pack_manifest_paths(
        &self,
        game: V2Game,
        name: &str,
        id: &str,
    ) -> io::Result<(PathBuf, PathBuf)> {
        if !safe_segment(name) || !safe_segment(id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{name:?} {id:?} is not a pack release"),
            ));
        }
        let dir = self
            .dir
            .join("manifests")
            .join(game.machine_name())
            .join("pack")
            .join(name);
        let body = dir.join(format!("{id}.json"));
        let signature = dir.join(format!("{id}.json.minisig"));
        guard(&self.root, &body)?;
        guard(&self.root, &signature)?;
        Ok((body, signature))
    }

    /// Caches an official pack manifest the check verified (its exact bytes, and its signature
    /// when one was served; a stale signature file is removed when none was), atomically.
    pub fn cache_pack_manifest(
        &self,
        game: V2Game,
        name: &str,
        id: &str,
        body: &[u8],
        signature: Option<&[u8]>,
    ) -> io::Result<()> {
        let (body_path, signature_path) = self.pack_manifest_paths(game, name, id)?;
        match signature {
            Some(signature) => fsutil::atomic_write(&signature_path, signature)?,
            None => remove_tree(&self.root, &signature_path)?,
        }
        fsutil::atomic_write(&body_path, body)
    }

    /// The cached manifest of `pin`, re-checked like a downloaded one: the pinned sha256, the
    /// signature when a cached one exists (a release key), and every phase A and B2 pack check
    /// (scope included) for a client that loads `client_formats`. A failing copy is deleted and
    /// refused.
    pub fn cached_pack_manifest(
        &self,
        pin: &PackPin,
        game: V2Game,
        keys: &TrustedKeys,
        launcher: Version,
        client_formats: &[u64],
    ) -> CachedManifest<PackRelease> {
        let what = format!("pack manifest {} {}", pin.name, pin.id);
        let Ok((body_path, signature_path)) = self.pack_manifest_paths(game, &pin.name, &pin.id)
        else {
            return CachedManifest::Refused(format!("{what}: not a pack release"));
        };
        let body = match fsutil::read_limited(&body_path, MAX_RELEASE_BYTES) {
            Ok(body) => body,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return CachedManifest::Missing;
            }
            Err(error) => {
                return self.refuse_cached(&what, &body_path, &signature_path, error.to_string());
            }
        };
        let signature = match fsutil::read_limited(&signature_path, MAX_SIGNATURE_BYTES) {
            Ok(signature) => Some(signature),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                return self.refuse_cached(&what, &body_path, &signature_path, error.to_string());
            }
        };
        match parse_pack(
            &body,
            signature.as_deref(),
            pin,
            game,
            keys,
            launcher,
            client_formats,
        ) {
            Verdict::Valid(release) => CachedManifest::Valid(release),
            Verdict::LauncherTooOld(detail)
            | Verdict::Stale(detail)
            | Verdict::Unreachable(detail)
            | Verdict::Invalid(detail) => {
                self.refuse_cached(&what, &body_path, &signature_path, detail)
            }
        }
    }
}

/// Stops with [`InstallError::Cancelled`] once `cancel` was called.
pub(super) fn check_cancel(cancel: &Cancel) -> Result<(), InstallError> {
    if cancel.is_cancelled() {
        Err(InstallError::Cancelled)
    } else {
        Ok(())
    }
}
