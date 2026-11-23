//! The retail Miles and Bink files that a new client needs next to its exe.
//!
//! Easy Anti-Cheat accepts only modules below the game folder that the integrity catalog covers,
//! and the catalog holds one hash per path. The retail `mss32.dll`, `binkw32.dll` and `MSS\*` are
//! third party files that cannot be redistributed, and the stores ship the same builds with and
//! without an Authenticode signature. The launcher therefore reduces each retail file to a
//! canonical form without the signature, checks that form against a pinned hash and writes it
//! into the client folder. The release never contains these files and the publisher leaves them
//! out.

use crate::{detect::Game, fsutil, layout};
use std::{fmt, fs, io, path::Path};

/// The largest retail file accepted. The biggest known one is about 355 KB.
const FILE_LIMIT: u64 = 4 * 1024 * 1024;

/// One accepted canonical file.
pub struct Known<'a> {
    /// Relative to the retail and the client folder, with `/` and in the case the client loads.
    pub path: &'a str,
    /// SHA-256 of the canonical form.
    pub sha256: &'a str,
    /// Where the hash was measured.
    pub source: &'a str,
}

const fn known<'a>(path: &'a str, sha256: &'a str) -> Known<'a> {
    Known {
        path,
        sha256,
        source: SOURCE,
    }
}

/// The canonical form is the same for every store and both games.
const SOURCE: &str = "Steam and EA App, Generals and Zero Hour";

/// The canonical files, one set for both games.
const KNOWN: &[Known<'static>] = &[
    known(
        "mss32.dll",
        "6fefcb39f0d98a308d904c1b40be864a28034e98f6ec089f77184950d6f07e7e",
    ),
    known(
        "binkw32.dll",
        "a39ad740d7d7cbd18ee5404a8caa151856ed1a32bf1207300a8bef47cba370ba",
    ),
    known(
        "MSS/mssa3d.m3d",
        "8d938273e68898be546199d79fed13e71c51353ae628ca49010517c00bf6e024",
    ),
    known(
        "MSS/mssds3d.m3d",
        "b696deb71daf35633a52a175c14837535cfe1509088b73fd3be40426bf380e7a",
    ),
    known(
        "MSS/mssdsp.flt",
        "8abd64720a2ab0a0a71311c76c76244fc4584465c61ac843a81d3ef1d3d0abe5",
    ),
    known(
        "MSS/mssdx7.m3d",
        "7889985f68998f778cf471fe5a5cad4725ed6f2e47aa533a6907a0cff2346efc",
    ),
    known(
        "MSS/msseax.m3d",
        "4fe3b9ccf3579338986d5558035d554c6e4444c17c66695413f78f12dedfa31b",
    ),
    known(
        "MSS/mssmp3.asi",
        "debb2ceb519d094571d8b95aa6bca27c9311f8c6ac76487b0131095f511e830b",
    ),
    known(
        "MSS/mssrsx.m3d",
        "c2bbdc21b3427a01e37f460cba7856df81e975e5b4a42b7dd963cf410708b2b4",
    ),
    known(
        "MSS/msssoft.m3d",
        "4c4bbccc50175f992c558b1587e2005194c4f539a39088f90eba8e51083f4f04",
    ),
    known(
        "MSS/mssvoice.asi",
        "c9ed55f7830b78f37384f295c57cc072f0c4cbe1b8683fa32857aeb36fb84934",
    ),
];

/// The pinned files. They are the same for both games.
pub fn known_files() -> &'static [Known<'static>] {
    KNOWN
}

/// Whether a path of a stage folder is one of these files, which a release must never contain.
/// Anything below `MSS/` counts, so an unpinned provider is kept out as well.
pub fn is_retail_media(relative: &str) -> bool {
    let lower = relative.to_ascii_lowercase();
    lower == "mss32.dll" || lower == "binkw32.dll" || lower.starts_with("mss/")
}

fn word(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// The canonical form of a PE file: everything before the certificate table, or the whole file
/// when it has none, padded with zero bytes to a multiple of 8 as signing does, with the security
/// data directory and the optional header checksum set to 0. Zero bytes are never trimmed.
/// Returns `None` for a file that is not a well formed PE file.
pub fn canonical(data: &[u8]) -> Option<Vec<u8>> {
    if data.get(..2)? != b"MZ" {
        return None;
    }
    let pe = word(data, 0x3C)? as usize;
    if data.get(pe..pe.checked_add(4)?)? != b"PE\0\0" {
        return None;
    }
    let optional = pe + 24;
    let directories = match u16::from_le_bytes(data.get(optional..optional + 2)?.try_into().ok()?) {
        0x10b => 96,
        0x20b => 112,
        _ => return None,
    };
    let security = optional + directories + 4 * 8;
    let certificate = word(data, security)? as usize;
    word(data, security + 4)?;
    let mut out = if certificate == 0 {
        data.to_vec()
    } else {
        data.get(..certificate)?.to_vec()
    };
    out.resize(out.len().next_multiple_of(8), 0);
    out.get_mut(security..security + 8)?.fill(0);
    out.get_mut(optional + 64..optional + 68)?.fill(0);
    Some(out)
}

#[derive(Debug)]
pub enum MediaError {
    /// The retail folder has no such file.
    Missing(String),
    /// The file is not a version that is pinned.
    Unknown {
        file: String,
        found: String,
        expected: Vec<String>,
    },
    Io(String, io::Error),
}

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(file) => write!(
                f,
                "The retail folder has no {file}, which the client needs next to it. Repair the retail game and try again"
            ),
            Self::Unknown {
                file,
                found,
                expected,
            } => write!(
                f,
                "{file} in the retail folder is not a version the launcher knows (canonical SHA-256 {found}). Known versions: {}",
                expected.join(", ")
            ),
            Self::Io(file, error) => write!(f, "{file} could not be copied: {error}"),
        }
    }
}

impl std::error::Error for MediaError {}

/// Reads one retail file and returns its canonical form, or the file as it is when it is no PE
/// file, which then matches no pinned hash.
pub fn read_canonical(retail: &Path, path: &str) -> Result<Vec<u8>, MediaError> {
    let source = fsutil::resolve_below(retail, path)
        .map_err(|error| MediaError::Io(path.to_owned(), io::Error::other(error.to_string())))?;
    match fsutil::read_limited(&source, FILE_LIMIT) {
        Ok(bytes) => Ok(canonical(&bytes).unwrap_or(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Err(MediaError::Missing(path.to_owned()))
        }
        Err(error) => Err(MediaError::Io(path.to_owned(), error)),
    }
}

/// Writes the canonical form of every file of `known` from the retail folder into the client
/// folder after checking it against its pinned hash, and returns how many were written. The
/// retail folder is only read. Nothing is written unless every file checks out, and a file that
/// already matches is left alone.
pub fn sync_known(known: &[Known<'_>], retail: &Path, client: &Path) -> Result<usize, MediaError> {
    let mut paths: Vec<&str> = known.iter().map(|entry| entry.path).collect();
    paths.dedup();
    let mut verified = Vec::new();
    for path in paths {
        let bytes = read_canonical(retail, path)?;
        let found = fsutil::sha256_hex_upper(&bytes);
        let versions = || known.iter().filter(|entry| entry.path == path);
        if !versions().any(|entry| entry.sha256.eq_ignore_ascii_case(&found)) {
            return Err(MediaError::Unknown {
                file: path.to_owned(),
                found,
                expected: versions().map(|entry| entry.source.to_owned()).collect(),
            });
        }
        verified.push((path, bytes, found));
    }
    let mut written = 0;
    for (path, bytes, hash) in &verified {
        let io_error = |error: io::Error| MediaError::Io((*path).to_owned(), error);
        let target = fsutil::resolve_below(client, path)
            .map_err(|error| io_error(io::Error::other(error.to_string())))?;
        fsutil::ensure_no_reparse_below(client, &target)
            .map_err(|error| io_error(io::Error::other(error.to_string())))?;
        if fsutil::sha256_file_hex_upper(&target).is_ok_and(|current| current == *hash) {
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(io_error)?;
        }
        let partial = layout::download_path(&target);
        let result = fs::write(&partial, bytes).and_then(|()| layout::commit_download(&target));
        if let Err(error) = result {
            let _ = fs::remove_file(&partial);
            return Err(io_error(error));
        }
        written += 1;
    }
    Ok(written)
}

/// [`sync_known`] with the pinned files. The set is the same for both games.
pub fn sync(_game: Game, retail: &Path, client: &Path) -> Result<usize, MediaError> {
    sync_known(known_files(), retail, client)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pinned_set_is_well_formed() {
        assert_eq!(known_files().len(), 11);
        let mut seen = Vec::new();
        for entry in known_files() {
            assert!(crate::delivery::is_hash(entry.sha256), "{}", entry.path);
            assert!(is_retail_media(entry.path), "{}", entry.path);
            assert!(!seen.contains(&entry.path), "{}", entry.path);
            seen.push(entry.path);
        }
    }

    #[test]
    fn only_the_miles_and_bink_paths_are_retail_media() {
        for yes in [
            "mss32.dll",
            "MSS32.DLL",
            "BINKW32.DLL",
            "MSS/a.m3d",
            "mss/a.m3d",
        ] {
            assert!(is_retail_media(yes), "{yes}");
        }
        for no in [
            "genonline_zerohour.exe",
            "data/mss32.dll",
            "plugins/genonline_eos/mss32.dll",
            "mssx/a.m3d",
            "mss32.dll.old",
        ] {
            assert!(!is_retail_media(no), "{no}");
        }
    }

    #[test]
    fn a_file_that_is_not_a_pe_file_has_no_canonical_form() {
        assert_eq!(canonical(b""), None);
        assert_eq!(canonical(b"MZ"), None);
        assert_eq!(canonical(&[0u8; 512]), None);
        let mut truncated = vec![0u8; 0x60];
        truncated[..2].copy_from_slice(b"MZ");
        truncated[0x3C] = 0x40;
        truncated[0x40..0x44].copy_from_slice(b"PE\0\0");
        assert_eq!(canonical(&truncated), None);
    }
}
