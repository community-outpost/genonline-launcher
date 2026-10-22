//! Shared file-system primitives (porting spec section 16(a) item 1): atomic writes, path
//! containment, reparse-point checks, CRC-32 and SHA-256 helpers.

use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// `FILE_ATTRIBUTE_REPARSE_POINT`.
const REPARSE_POINT: u32 = 0x400;

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A process-unique token for temporary file names (the C# code uses a GUID).
pub fn unique_token() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{:x}{:x}{:x}", std::process::id(), nanos, n)
}

/// Writes `data` to `<path>.<token>.tmp` and moves it over `path`. The temporary file is removed
/// if anything fails. Parent directories are created. Mirrors `WriteAtomically` in the C# code.
pub fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!(".{}.tmp", unique_token()));
    let temporary = PathBuf::from(temporary);
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// True when the path itself (not its target) is a reparse point or symbolic link.
pub fn is_reparse_point(path: &Path) -> io::Result<bool> {
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        Ok(metadata.file_attributes() & REPARSE_POINT != 0)
    }
    #[cfg(not(windows))]
    {
        let _ = REPARSE_POINT;
        Ok(metadata.file_type().is_symlink())
    }
}

/// True when `path` or any ancestor is a reparse point. Every ancestor must exist, as the
/// C# `File.GetAttributes` walk throws for a missing one.
pub fn has_reparse_ancestor(path: &Path) -> io::Result<bool> {
    for ancestor in path.ancestors() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        if is_reparse_point(ancestor)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Why a relative path was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathError {
    Empty,
    Rooted,
    ParentSegment,
    Escapes,
    ReparsePoint,
}

impl std::fmt::Display for PathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Empty => "the path is empty",
            Self::Rooted => "the path must be relative",
            Self::ParentSegment => "the path must not contain '..'",
            Self::Escapes => "the path leaves its root directory",
            Self::ReparsePoint => "the path passes through a file-system link",
        })
    }
}

impl std::error::Error for PathError {}

/// `Path.IsPathRooted` on Windows: a leading separator or a drive prefix.
pub fn is_path_rooted(value: &str) -> bool {
    let bytes = value.as_bytes();
    matches!(bytes.first(), Some(b'/' | b'\\'))
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
}

/// `Path.GetFileName` on Windows: the text after the last separator or volume separator.
pub fn file_name_of(value: &str) -> &str {
    value
        .rfind(['/', '\\', ':'])
        .map_or(value, |index| &value[index + 1..])
}

/// Validates an archive/config relative path: not rooted, no `..` segment.
pub fn validate_relative(value: &str, allow_empty: bool) -> Result<(), PathError> {
    if value.trim().is_empty() {
        return if allow_empty {
            Ok(())
        } else {
            Err(PathError::Empty)
        };
    }
    if is_path_rooted(value) {
        return Err(PathError::Rooted);
    }
    if value
        .split(['/', '\\'])
        .filter(|segment| !segment.is_empty())
        .any(|segment| segment == "..")
    {
        return Err(PathError::ParentSegment);
    }
    Ok(())
}

/// Resolves `.` and `..` lexically without touching the disk.
pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn comparable(path: &Path) -> Vec<String> {
    normalize_lexical(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect()
}

/// True when `candidate` is `root` or lies below it (lexical, case-insensitive like NTFS).
pub fn is_within_or_equal(root: &Path, candidate: &Path) -> bool {
    let root = comparable(root);
    let candidate = comparable(candidate);
    candidate.len() >= root.len() && candidate[..root.len()] == root[..]
}

/// True when `candidate` lies strictly below `root`.
pub fn is_strictly_within(root: &Path, candidate: &Path) -> bool {
    comparable(candidate).len() > comparable(root).len() && is_within_or_equal(root, candidate)
}

/// Joins a validated relative path below `root` and verifies containment. Does not look at the
/// disk; call [`ensure_no_reparse_below`] before writing or deleting.
pub fn resolve_below(root: &Path, relative: &str) -> Result<PathBuf, PathError> {
    validate_relative(relative, false)?;
    let joined = normalize_lexical(&root.join(relative.replace('/', "\\")));
    if is_strictly_within(root, &joined) {
        Ok(joined)
    } else {
        Err(PathError::Escapes)
    }
}

/// Rejects the path when any existing component between `root` (exclusive) and `target`
/// (inclusive) is a reparse point. Missing components are fine: they will be created as plain
/// directories.
pub fn ensure_no_reparse_below(root: &Path, target: &Path) -> Result<(), PathError> {
    if !is_within_or_equal(root, target) {
        return Err(PathError::Escapes);
    }
    let normalized_root = normalize_lexical(root);
    let normalized = normalize_lexical(target);
    let Ok(suffix) = normalized.strip_prefix(&normalized_root) else {
        return Err(PathError::Escapes);
    };
    let mut current = normalized_root;
    for component in suffix.components() {
        current.push(component);
        match is_reparse_point(&current) {
            Ok(true) => return Err(PathError::ReparsePoint),
            Ok(false) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(_) => return Err(PathError::ReparsePoint),
        }
    }
    Ok(())
}

/// CRC-32 (IEEE, reflected polynomial 0xEDB88320, init and xor-out 0xFFFFFFFF).
pub fn crc32_bytes(data: &[u8]) -> u32 {
    crc32fast::hash(data)
}

/// Streaming CRC-32 of a file.
pub fn crc32_file(path: &Path) -> io::Result<u32> {
    let mut file = fs::File::open(path)?;
    let mut hasher = crc32fast::Hasher::new();
    let mut buffer = vec![0u8; 128 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(hasher.finalize());
        }
        hasher.update(&buffer[..read]);
    }
}

/// Upper-case hex SHA-256 of a byte slice.
pub fn sha256_hex_upper(data: &[u8]) -> String {
    hex_upper(&Sha256::digest(data))
}

/// Streaming upper-case hex SHA-256 of a file.
pub fn sha256_file_hex_upper(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 128 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(hex_upper(&hasher.finalize()));
        }
        hasher.update(&buffer[..read]);
    }
}

pub fn hex_upper(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02X}");
            s
        })
}

/// Reads at most `limit` bytes; larger files are an `InvalidData` error.
pub fn read_limited(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let length = fs::metadata(path)?.len();
    if length > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "File exceeds the size limit",
        ));
    }
    fs::read(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_creates_replaces_and_leaves_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("file.json");
        atomic_write(&path, b"one").unwrap();
        atomic_write(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        let names: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1);
    }

    #[test]
    fn atomic_write_failure_removes_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        // Renaming a file over a directory fails; the temp file must not remain.
        let target = dir.path().join("target");
        fs::create_dir(&target).unwrap();
        assert!(atomic_write(&target, b"x").is_err());
        let leftovers = fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(leftovers, 1);
    }

    #[test]
    fn relative_path_validation() {
        assert!(validate_relative("a/b.txt", false).is_ok());
        assert_eq!(validate_relative("", false), Err(PathError::Empty));
        assert!(validate_relative("  ", true).is_ok());
        assert_eq!(validate_relative("C:\\x", false), Err(PathError::Rooted));
        assert_eq!(validate_relative("\\x", false), Err(PathError::Rooted));
        assert_eq!(validate_relative("/x", false), Err(PathError::Rooted));
        assert_eq!(
            validate_relative("a/../b", false),
            Err(PathError::ParentSegment)
        );
        assert_eq!(
            validate_relative("a\\..\\b", false),
            Err(PathError::ParentSegment)
        );
        // A segment that merely contains dots is fine.
        assert!(validate_relative("a/..b/c", false).is_ok());
    }

    #[test]
    fn file_name_semantics_match_dotnet() {
        assert_eq!(file_name_of("a\\b\\c.txt"), "c.txt");
        assert_eq!(file_name_of("a/b.txt"), "b.txt");
        assert_eq!(file_name_of("plain"), "plain");
        assert_eq!(file_name_of("dir\\"), "");
    }

    #[test]
    fn containment_is_lexical_and_case_insensitive() {
        let root = Path::new("C:\\Games\\ZH");
        assert!(is_strictly_within(
            root,
            Path::new("C:\\games\\zh\\a\\b.exe")
        ));
        assert!(!is_strictly_within(root, root));
        assert!(is_within_or_equal(root, root));
        assert!(!is_within_or_equal(root, Path::new("C:\\Games\\ZH2\\a")));
        assert!(!is_within_or_equal(
            root,
            Path::new("C:\\Games\\ZH\\..\\Other")
        ));
    }

    #[test]
    fn resolve_below_rejects_escapes() {
        let root = Path::new("C:\\Games\\ZH");
        assert_eq!(
            resolve_below(root, "a/b.exe").unwrap(),
            PathBuf::from("C:\\Games\\ZH\\a\\b.exe")
        );
        assert_eq!(
            resolve_below(root, "../x").unwrap_err(),
            PathError::ParentSegment
        );
        assert_eq!(resolve_below(root, "D:\\x").unwrap_err(), PathError::Rooted);
    }

    #[test]
    fn plain_directories_are_not_reparse_points() {
        let dir = tempfile::tempdir().unwrap();
        let child = dir.path().join("a").join("b");
        fs::create_dir_all(&child).unwrap();
        assert!(!is_reparse_point(&child).unwrap());
        assert!(!has_reparse_ancestor(&child).unwrap());
        assert!(ensure_no_reparse_below(dir.path(), &child).is_ok());
        // Missing tails are allowed.
        assert!(ensure_no_reparse_below(dir.path(), &child.join("new").join("file")).is_ok());
        assert_eq!(
            ensure_no_reparse_below(&child, dir.path()),
            Err(PathError::Escapes)
        );
    }

    #[cfg(windows)]
    #[test]
    fn junction_is_detected_as_reparse_point() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let link = dir.path().join("link");
        fs::create_dir(&target).unwrap();
        // Junctions need no privilege; skip quietly if mklink is unavailable.
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output();
        if !status.is_ok_and(|o| o.status.success()) {
            return;
        }
        assert!(is_reparse_point(&link).unwrap());
        assert!(has_reparse_ancestor(&link).unwrap());
        assert_eq!(
            ensure_no_reparse_below(dir.path(), &link.join("file")),
            Err(PathError::ReparsePoint)
        );
    }

    #[test]
    fn crc32_matches_the_ieee_check_value() {
        assert_eq!(crc32_bytes(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32_bytes(b""), 0);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.bin");
        fs::write(&path, b"123456789").unwrap();
        assert_eq!(crc32_file(&path).unwrap(), 0xCBF4_3926);
    }

    #[test]
    fn sha256_is_upper_case_hex() {
        assert_eq!(
            sha256_hex_upper(b"abc"),
            "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.bin");
        fs::write(&path, b"abc").unwrap();
        assert_eq!(
            sha256_file_hex_upper(&path).unwrap(),
            sha256_hex_upper(b"abc")
        );
    }

    #[test]
    fn read_limited_enforces_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        fs::write(&path, b"12345").unwrap();
        assert!(read_limited(&path, 5).is_ok());
        assert!(read_limited(&path, 4).is_err());
    }
}
