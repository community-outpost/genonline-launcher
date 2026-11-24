//! The publisher of the delivery format (`docs/CLIENT_LAYOUT.md`, "Delivery format 1"): turns the
//! finished stage folder of one game into a local copy of the bucket, ready to upload. It writes
//! the zstd objects, the release manifest and the channel pointer with the types the launcher
//! reads them with. It uploads nothing, and it signs only through the callback it is given, so the
//! key never enters this module.

use crate::{
    delivery::{self, FORMAT, FileEntry, Manifest, PREFIX, Pointer},
    detect::Game,
    fsutil, retail_media,
    settings::json::Channel,
};
use std::{
    fmt, fs,
    io::{self, BufWriter},
    path::{Path, PathBuf},
};

/// What to publish and where to write it.
pub struct Request<'a> {
    pub game: Game,
    /// A release id: a tag or a `git describe` string, such as `2026.11.0-rc.1-14-g1344fe4de0`.
    pub release: &'a str,
    pub channel: Channel,
    /// The finished stage folder of the game: the files of its game folder.
    pub stage: &'a Path,
    /// The local copy of the bucket. It holds `v1/` and can hold earlier releases.
    pub out: &'a Path,
    /// The pointer's sequence. Without it the current one plus one, or 1 for a new channel.
    pub sequence: Option<u64>,
    /// What the client writes into its replays and which replays it plays, from the build.
    pub replay: Option<crate::replays::ReplayIdentity>,
}

/// What a publish wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Published {
    pub sequence: u64,
    pub files: usize,
    /// Objects that were not in the bucket copy yet.
    pub objects_written: usize,
    /// The size of all files of the release before compression.
    pub bytes: u64,
    pub manifest_sha256: String,
    /// Retail Miles and Bink files of the stage folder that were left out of the release.
    pub excluded: Vec<String>,
}

#[derive(Debug)]
pub enum PublishError {
    /// The request or the stage folder cannot be published as it is.
    Invalid(String),
    Io(io::Error),
}

impl fmt::Display for PublishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(detail) => write!(f, "{detail}"),
            Self::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for PublishError {}

impl From<io::Error> for PublishError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

fn invalid(detail: impl Into<String>) -> PublishError {
    PublishError::Invalid(detail.into())
}

/// Signs a document and returns the text of its `.minisig` file.
pub type Sign<'a> = &'a dyn Fn(&[u8]) -> Result<String, String>;

/// Every file below `folder` as a `/` separated path and its full path. A link is refused, so the
/// release holds only what is in the stage folder.
fn list_files(folder: &Path) -> Result<Vec<(String, PathBuf)>, PublishError> {
    let mut found = Vec::new();
    let mut pending = vec![(folder.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = format!("{prefix}{name}");
            let kind = entry.file_type()?;
            if kind.is_symlink() || fsutil::is_reparse_point(&entry.path())? {
                return Err(invalid(format!("{relative} is a link")));
            }
            if kind.is_dir() {
                pending.push((entry.path(), format!("{relative}/")));
            } else {
                found.push((relative, entry.path()));
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Writes `bytes` to `path` unless the file already holds exactly them.
fn write_if_changed(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if fs::read(path).is_ok_and(|current| current == bytes) {
        return Ok(());
    }
    fsutil::atomic_write(path, bytes)
}

/// The object of one file: its zstd frame under the hash of the file. It is written through a
/// temporary file, so an interrupted run leaves no half object. Returns whether it was new.
fn write_object(out: &Path, hash: &str, source: &Path) -> Result<bool, PublishError> {
    let object = out.join(PREFIX).join("store").join(hash);
    if object.is_file() {
        return Ok(false);
    }
    fs::create_dir_all(out.join(PREFIX).join("store"))?;
    let partial = object.with_extension("tmp");
    let result = (|| -> io::Result<()> {
        let target = BufWriter::new(fs::File::create(&partial)?);
        ruzstd::encoding::compress(
            io::BufReader::new(fs::File::open(source)?),
            target,
            ruzstd::encoding::CompressionLevel::Fastest,
        );
        fs::rename(&partial, &object)
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&partial);
        return Err(error.into());
    }
    Ok(true)
}

/// The sequence of the pointer already in the bucket copy, if there is one.
fn current_sequence(pointer: &Path) -> Result<Option<u64>, PublishError> {
    let bytes = match fs::read(pointer) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let pointer: Pointer = serde_json::from_slice(&bytes)
        .map_err(|error| invalid(format!("the current pointer is not readable: {error}")))?;
    Ok(Some(pointer.sequence))
}

/// Writes the release into `request.out`: objects, then the manifest, then the pointer last, so a
/// copy that stops half way never names a release that is not there. With `sign` the manifest and
/// the pointer get a `.minisig`, without it the files are written unsigned and any older
/// signature of the same file is removed. A release id is never published twice with different
/// content, and the pointer's sequence only goes up.
pub fn publish(request: &Request, sign: Option<Sign>) -> Result<Published, PublishError> {
    if !delivery::is_release_id(request.release) {
        return Err(invalid(
            "the release id must be 1 to 64 letters, digits or . - _ + and not start with a dot",
        ));
    }
    let machine = request.game.machine_name();
    // The catalog of the stage covers the retail media files, but the release must never carry them.
    let (excluded, files): (Vec<_>, Vec<_>) = list_files(request.stage)?
        .into_iter()
        .partition(|(relative, _)| retail_media::is_retail_media(relative));
    let excluded: Vec<String> = excluded.into_iter().map(|(relative, _)| relative).collect();
    if files.is_empty() || files.len() > delivery::MAX_FILES {
        return Err(invalid("the stage folder has no files or too many"));
    }
    let mut entries = Vec::new();
    let mut total = 0u64;
    for (relative, path) in &files {
        if !delivery::is_safe_path(relative) {
            return Err(invalid(format!("{relative} is not a plain file name")));
        }
        let size = fs::metadata(path)?.len();
        if size > delivery::FILE_LIMIT {
            return Err(invalid(format!("{relative} is larger than allowed")));
        }
        total += size;
        entries.push(FileEntry {
            path: relative.clone(),
            sha256: fsutil::sha256_file_hex_upper(path)?.to_ascii_lowercase(),
            size,
        });
    }
    if total > delivery::TOTAL_LIMIT {
        return Err(invalid("the release is larger than allowed"));
    }
    let exe = request.game.client_exe();
    if !entries.iter().any(|entry| entry.path == exe) {
        return Err(invalid(format!("the stage folder has no {exe}")));
    }

    let version = out_dir(request.out);
    let channel = version
        .join("channels")
        .join(delivery::channel_name(request.channel));
    let pointer_path = channel.join(format!("{machine}.json"));
    let sequence = match (current_sequence(&pointer_path)?, request.sequence) {
        (Some(current), Some(wanted)) if wanted <= current => {
            return Err(invalid(format!(
                "sequence {wanted} is not above the current {current}"
            )));
        }
        (_, Some(wanted)) => wanted,
        (Some(current), None) => current + 1,
        (None, None) => 1,
    };

    let manifest = serde_json::to_vec_pretty(&Manifest {
        format: FORMAT,
        game: machine.to_owned(),
        release: request.release.to_owned(),
        files: entries.clone(),
        replay: request.replay.clone(),
    })
    .map_err(io::Error::other)?;
    let manifest_path = version
        .join("releases")
        .join(machine)
        .join(request.release)
        .join("manifest.json");
    if fs::read(&manifest_path).is_ok_and(|existing| existing != manifest) {
        return Err(invalid(format!(
            "release {} is already published with different content",
            request.release
        )));
    }
    let manifest_sha256 = fsutil::sha256_hex_upper(&manifest).to_ascii_lowercase();
    let pointer = serde_json::to_vec_pretty(&Pointer {
        format: FORMAT,
        release: request.release.to_owned(),
        manifest_sha256: manifest_sha256.clone(),
        sequence,
    })
    .map_err(io::Error::other)?;

    let mut objects_written = 0;
    for ((_, path), entry) in files.iter().zip(&entries) {
        if write_object(request.out, &entry.sha256, path)? {
            objects_written += 1;
        }
    }
    for (path, bytes) in [(&manifest_path, &manifest), (&pointer_path, &pointer)] {
        write_if_changed(path, bytes)?;
        let signature = path.with_file_name(format!(
            "{}.minisig",
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
        match sign {
            Some(sign) => {
                let text =
                    sign(bytes).map_err(|error| invalid(format!("signing failed: {error}")))?;
                fsutil::atomic_write(&signature, text.as_bytes())?;
            }
            None => match fs::remove_file(&signature) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            },
        }
    }
    Ok(Published {
        sequence,
        files: entries.len(),
        objects_written,
        bytes: total,
        manifest_sha256,
        excluded,
    })
}

/// `<out>\v1`.
fn out_dir(out: &Path) -> PathBuf {
    out.join(PREFIX)
}
