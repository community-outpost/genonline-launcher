//! Shared file-system primitives: atomic writes, path
//! containment, reparse-point checks, CRC-32 and SHA-256 helpers.

use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf, Prefix},
    sync::atomic::{AtomicU64, Ordering},
};

/// `FILE_ATTRIBUTE_REPARSE_POINT`.
const REPARSE_POINT: u32 = 0x400;

static COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn unique_token() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{:x}{:x}{:x}", std::process::id(), nanos, n)
}

/// Writes `data` to a temporary file and moves it over `path`, removing the temporary file when anything fails.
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

/// True when `path` or any ancestor is a reparse point. A missing ancestor is an error.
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

/// `CON`, `NUL`, `COM1`, `CONIN$`... open a device on Windows whatever the case, extension
/// (`nul.txt`) or spaces before it (`con .txt`), and so do the superscript digits of `COM²`.
pub fn is_device_name(segment: &str) -> bool {
    let stem = segment
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|number| {
            let mut digits = number.chars();
            matches!(
                digits.next(),
                Some('1'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}')
            ) && digits.next().is_none()
        })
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

/// True when both paths name the same place by [`is_within_or_equal`] each way.
pub fn same_path(a: &Path, b: &Path) -> bool {
    is_within_or_equal(a, b) && is_within_or_equal(b, a)
}

pub fn same_file(a: &Path, b: &Path) -> bool {
    matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// True for the root of a local drive as this platform writes it: `X:` and `X:\` on Windows, `/` on
/// macOS, after trailing separators. `X:/`, UNC and verbatim (`\\?\`) paths are not roots here.
pub fn is_drive_root(path: &Path) -> bool {
    !path.to_string_lossy().contains(is_foreign_separator)
        && starts_at_local_drive(path)
        && path.components().skip(1).all(|c| c == Component::RootDir)
}

/// True for a full path on a local drive: `X:\...` on Windows, `/...` on macOS. A network share
/// (`\\server\share`) and a verbatim (`\\?\`) path are not local here.
pub fn is_local_absolute(path: &Path) -> bool {
    path.is_absolute() && starts_at_local_drive(path)
}

/// A separator this platform takes besides its own: `/` on Windows, none on macOS.
pub fn is_foreign_separator(c: char) -> bool {
    std::path::is_separator(c) && c != std::path::MAIN_SEPARATOR
}

fn starts_at_local_drive(path: &Path) -> bool {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => matches!(prefix.kind(), Prefix::Disk(_)),
        Some(Component::RootDir) => path.is_absolute(),
        _ => false,
    }
}

/// Clears the read-only attribute so a file can be deleted. A link is not followed.
pub fn clear_readonly(path: &Path) {
    if let Ok(metadata) = fs::symlink_metadata(path) {
        let mut permissions = metadata.permissions();
        if permissions.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            let _ = fs::set_permissions(path, permissions);
        }
    }
}

pub fn is_hex(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Opens `path` for reading so that others can read it but not write to, rename or delete it while
/// the handle lives: the TOCTOU defence for a file that an elevated run verifies and then starts.
pub fn open_locked(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ only.
        options.share_mode(1);
    }
    options.open(path)
}

/// `value` as UTF-16 with one terminating NUL, for wide Windows calls.
#[cfg(windows)]
pub fn to_wide(value: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    value
        .as_ref()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn is_strictly_within(root: &Path, candidate: &Path) -> bool {
    comparable(candidate).len() > comparable(root).len() && is_within_or_equal(root, candidate)
}

/// Joins a validated relative path below `root` without looking at the disk, so call [`ensure_no_reparse_below`] before writing or deleting.
pub fn resolve_below(root: &Path, relative: &str) -> Result<PathBuf, PathError> {
    validate_relative(relative, false)?;
    let joined = normalize_lexical(&join_segments(root, relative));
    if is_strictly_within(root, &joined) {
        Ok(joined)
    } else {
        Err(PathError::Escapes)
    }
}

/// Joins an archive or config relative path, where `/` and `\` both separate segments, below `root`.
pub fn join_segments(root: &Path, relative: &str) -> PathBuf {
    relative
        .split(['/', '\\'])
        .filter(|segment| !segment.is_empty())
        .fold(root.to_path_buf(), |path, segment| path.join(segment))
}

/// The entry `name` of `dir`, ignoring case.
pub fn find_file_nocase(dir: &Path, name: &str) -> Option<PathBuf> {
    fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name))
        .map(|e| e.path())
}

/// `folder/name`, or, when nothing has that spelling, the entry that differs from it only in case.
/// The game client matches its file names that way on every system.
pub fn join_nocase(folder: &Path, name: &str) -> PathBuf {
    let exact = folder.join(name);
    if exact.symlink_metadata().is_ok() {
        return exact;
    }
    find_file_nocase(folder, name).unwrap_or(exact)
}

/// Rejects the path when any existing component between `root` (exclusive) and `target` (inclusive) is a reparse point, and missing components are fine because they are created as plain directories.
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

fn stream_file(path: &Path, mut update: impl FnMut(&[u8])) -> io::Result<()> {
    let mut file = fs::File::open(path)?;
    let mut buffer = vec![0u8; 128 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(());
        }
        update(&buffer[..read]);
    }
}

pub fn crc32_file(path: &Path) -> io::Result<u32> {
    let mut hasher = crc32fast::Hasher::new();
    stream_file(path, |chunk| hasher.update(chunk))?;
    Ok(hasher.finalize())
}

pub fn sha256_hex_upper(data: &[u8]) -> String {
    hex_upper(&Sha256::digest(data))
}

pub fn sha256_file_hex_upper(path: &Path) -> io::Result<String> {
    let mut hasher = Sha256::new();
    stream_file(path, |chunk| hasher.update(chunk))?;
    Ok(hex_upper(&hasher.finalize()))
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

/// Reads at most `limit` bytes, and a larger file is an `InvalidData` error.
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

/// `ERROR_NOT_SAME_DEVICE`: a rename cannot leave its volume.
const NOT_SAME_DEVICE: i32 = 17;

pub fn crosses_volumes(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::CrossesDevices || error.raw_os_error() == Some(NOT_SAME_DEVICE)
}

/// A folder held open for a whole run, so it cannot be renamed, deleted or replaced by a junction, and every later read or move below it goes through this handle.
pub struct HeldRoot {
    path: PathBuf,
    #[cfg(windows)]
    handle: std::os::windows::io::OwnedHandle,
}

impl HeldRoot {
    /// Opens `path` once, refusing a folder that is a link unless `may_be_link` is set, as a game folder can be a junction in the player's own run.
    #[cfg(windows)]
    pub fn open(path: &Path, may_be_link: bool) -> io::Result<Self> {
        Ok(Self {
            path: path.to_path_buf(),
            handle: held::open_root(path, may_be_link, false)?,
        })
    }

    /// Outside Windows (unused there): the path only.
    #[cfg(not(windows))]
    pub fn open(path: &Path, may_be_link: bool) -> io::Result<Self> {
        let metadata = fs::symlink_metadata(path)?;
        if !may_be_link && metadata.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                PathError::ReparsePoint.to_string(),
            ));
        }
        Ok(Self {
            path: path.to_path_buf(),
        })
    }

    /// The path the folder was opened by (for messages and checks by path only).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads the plain file `relative` below the held folder, at most `limit` bytes, through the
    /// held handle: every folder on the way and the file are opened relative to it, and none may
    /// be a link or junction.
    #[cfg(windows)]
    pub fn read(&self, relative: &Path, limit: u64) -> io::Result<Vec<u8>> {
        held::read_file(&self.handle, relative, limit)
    }

    /// Outside Windows (unused there): a read by path.
    #[cfg(not(windows))]
    pub fn read(&self, relative: &Path, limit: u64) -> io::Result<Vec<u8>> {
        read_limited(&self.path.join(relative), limit)
    }
}

/// One ACE of a folder's DACL, as [`renamable_chain`] reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AceEntry {
    /// An ALLOW ACE of any allow type counts, and DENY and other ACEs are ignored, which only refuses more.
    pub allow: bool,
    /// The ACE flags (`INHERIT_ONLY_ACE` = 0x08: the ACE does not apply to the folder itself).
    pub flags: u8,
    /// The access mask, generic rights included.
    pub mask: u32,
    /// The trustee as a string SID such as `S-1-5-32-544`, or `None` when it cannot be read.
    pub sid: Option<String>,
}

/// The owner and DACL of one folder, as [`renamable_chain`] reads them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectSecurity {
    /// The owner as a string SID, or `None` when the folder has none or it cannot be read.
    pub owner: Option<String>,
    /// The DACL, where `None` is a NULL DACL that gives everyone every right.
    pub dacl: Option<Vec<AceEntry>>,
}

/// `BUILTIN\Administrators`, `LocalSystem` and `NT SERVICE\TrustedInstaller` may rename the retail folder, and every other SID counts as a user without administrator rights.
const PRIVILEGED_SIDS: [&str; 3] = [
    "S-1-5-32-544",
    "S-1-5-18",
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
];

const INHERIT_ONLY_ACE: u8 = 0x08;
const DELETE_RIGHT: u32 = 0x0001_0000;
const WRITE_DAC_RIGHT: u32 = 0x0004_0000;
const WRITE_OWNER_RIGHT: u32 = 0x0008_0000;
const FILE_DELETE_CHILD_RIGHT: u32 = 0x0000_0040;
const GENERIC_READ_RIGHT: u32 = 0x8000_0000;
const GENERIC_WRITE_RIGHT: u32 = 0x4000_0000;
const GENERIC_EXECUTE_RIGHT: u32 = 0x2000_0000;
const GENERIC_ALL_RIGHT: u32 = 0x1000_0000;

/// `mask` with its generic rights mapped by the file generic mapping (`FILE_GENERIC_READ`,
/// `FILE_GENERIC_WRITE`, `FILE_GENERIC_EXECUTE`, `FILE_ALL_ACCESS`).
fn map_file_generic(mask: u32) -> u32 {
    let mut mapped = mask
        & !(GENERIC_READ_RIGHT | GENERIC_WRITE_RIGHT | GENERIC_EXECUTE_RIGHT | GENERIC_ALL_RIGHT);
    if mask & GENERIC_READ_RIGHT != 0 {
        mapped |= 0x0012_0089;
    }
    if mask & GENERIC_WRITE_RIGHT != 0 {
        mapped |= 0x0012_0116;
    }
    if mask & GENERIC_EXECUTE_RIGHT != 0 {
        mapped |= 0x0012_00A0;
    }
    if mask & GENERIC_ALL_RIGHT != 0 {
        mapped |= 0x001F_01FF;
    }
    mapped
}

fn is_privileged(sid: Option<&str>) -> bool {
    sid.is_some_and(|sid| PRIVILEGED_SIDS.iter().any(|p| p.eq_ignore_ascii_case(sid)))
}

/// True when an ALLOW ACE that applies to the folder itself gives a non-privileged SID one of
/// `rights` (after the file generic mapping), or `GENERIC_WRITE` / `GENERIC_ALL` as such.
fn grants_non_admins(security: &ObjectSecurity, rights: u32) -> bool {
    let Some(dacl) = &security.dacl else {
        return true;
    };
    dacl.iter().any(|ace| {
        ace.allow
            && ace.flags & INHERIT_ONLY_ACE == 0
            && !is_privileged(ace.sid.as_deref())
            && (map_file_generic(ace.mask) & rights != 0
                || ace.mask & (GENERIC_WRITE_RIGHT | GENERIC_ALL_RIGHT) != 0)
    })
}

/// True when users without administrator rights can rename the folder `chain[0]` or a folder above it, so that another folder could take its place.
pub fn renamable_chain(chain: &[ObjectSecurity]) -> bool {
    let Some((_volume_root, below)) = chain.split_last() else {
        return false;
    };
    let object = below.iter().any(|security| {
        !is_privileged(security.owner.as_deref())
            || grants_non_admins(security, DELETE_RIGHT | WRITE_DAC_RIGHT | WRITE_OWNER_RIGHT)
    });
    let parent = chain
        .iter()
        .skip(1)
        .any(|security| grants_non_admins(security, FILE_DELETE_CHILD_RIGHT));
    object || parent
}

/// Checks [`renamable_chain`] for the held folder, reading its owner and DACL through the held handle, and any folder whose security cannot be read fails the check.
#[cfg(windows)]
pub fn renamable_by_non_admins(held: &HeldRoot) -> io::Result<bool> {
    held::renamable_by_non_admins(&held.handle)
}

/// Outside Windows (unused there): always renamable.
#[cfg(not(windows))]
pub fn renamable_by_non_admins(held: &HeldRoot) -> io::Result<bool> {
    let _ = held;
    Ok(true)
}

/// Moves `source_root\source` to `target_root\target` with every folder on both ways held open, so that no swapped-in link can redirect it. A target that already exists is never replaced.
#[cfg(windows)]
pub fn move_held(
    source_root: &HeldRoot,
    source: &Path,
    target_root: &Path,
    target: &Path,
    force_copy: bool,
) -> io::Result<()> {
    held::move_file(&source_root.handle, source, target_root, target, force_copy)
}

/// Outside Windows (unused there, as the launcher is Windows only): a create and a rename by path.
#[cfg(not(windows))]
pub fn move_held(
    source_root: &HeldRoot,
    source: &Path,
    target_root: &Path,
    target: &Path,
    force_copy: bool,
) -> io::Result<()> {
    let _ = force_copy;
    let to = target_root.join(target);
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::symlink_metadata(&to).is_ok() {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists));
    }
    fs::rename(source_root.path.join(source), to)
}

#[cfg(windows)]
pub(crate) use held::{LocalBuffer, sid_string};

#[cfg(windows)]
mod held {
    use super::{
        AceEntry, GENERIC_ALL_RIGHT, NOT_SAME_DEVICE, ObjectSecurity, PathError, REPARSE_POINT,
        renamable_chain,
    };
    use std::{
        ffi::{OsStr, OsString, c_void},
        fs,
        io::{self, Write},
        mem::{offset_of, size_of},
        os::windows::{
            ffi::{OsStrExt, OsStringExt},
            fs::OpenOptionsExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        path::{Component, Path, PathBuf},
        ptr,
    };
    use windows_sys::{
        Wdk::{
            Foundation::OBJECT_ATTRIBUTES,
            Storage::FileSystem::{
                FILE_CREATE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_IF,
                FILE_OPEN_REPARSE_POINT, FILE_RENAME_INFORMATION, FILE_SYNCHRONOUS_IO_NONALERT,
                FileRenameInformation, NtCreateFile, NtSetInformationFile,
            },
        },
        Win32::{
            Foundation::{
                ERROR_SUCCESS, HANDLE, LocalFree, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError,
                UNICODE_STRING,
            },
            Security::{
                ACL,
                Authorization::{ConvertSidToStringSidW, GetSecurityInfo, SE_FILE_OBJECT},
                DACL_SECURITY_INFORMATION, GetAce, OWNER_SECURITY_INFORMATION,
                PSECURITY_DESCRIPTOR, PSID,
            },
            Storage::FileSystem::{
                DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY,
                FILE_ATTRIBUTE_TAG_INFO, FILE_BASIC_INFO, FILE_DISPOSITION_INFO,
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_WRITE,
                FILE_INFO_BY_HANDLE_CLASS, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES,
                FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
                FILE_STANDARD_INFO, FILE_TRAVERSE, FILE_WRITE_ATTRIBUTES, FileAttributeTagInfo,
                FileBasicInfo, FileDispositionInfo, FileStandardInfo, GetFileInformationByHandleEx,
                GetFinalPathNameByHandleW, READ_CONTROL, SYNCHRONIZE, SetFileInformationByHandle,
                VOLUME_NAME_DOS,
            },
            System::IO::IO_STATUS_BLOCK,
        },
    };

    /// What a held folder is opened for: its attributes and opening names below it.
    const FOLDER_ACCESS: u32 = FILE_READ_ATTRIBUTES | FILE_TRAVERSE | SYNCHRONIZE;
    /// Others may still read and write a held folder, never rename or delete it.
    const HOLD: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;
    /// No link is followed, and I/O on the handle is synchronous because std reads and writes it.
    const NO_LINK: u32 = FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;

    fn link_refused(name: &OsStr) -> io::Error {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{}: {}", name.display(), PathError::ReparsePoint),
        )
    }

    fn query<T: Default>(
        handle: &impl AsRawHandle,
        class: FILE_INFO_BY_HANDLE_CLASS,
    ) -> io::Result<T> {
        let mut info = T::default();
        // SAFETY: `info` is a writable `T` of the size passed, the layout `class` fills.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle.as_raw_handle(),
                class,
                ptr::from_mut(&mut info).cast::<c_void>(),
                size_of::<T>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info)
    }

    fn set<T>(
        handle: &impl AsRawHandle,
        class: FILE_INFO_BY_HANDLE_CLASS,
        info: *const T,
        size: usize,
    ) -> io::Result<()> {
        // SAFETY: `info` points to `size` readable bytes of the layout `class` expects.
        let ok = unsafe {
            SetFileInformationByHandle(
                handle.as_raw_handle(),
                class,
                info.cast::<c_void>(),
                size as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn attributes(handle: &impl AsRawHandle) -> io::Result<u32> {
        query::<FILE_ATTRIBUTE_TAG_INFO>(handle, FileAttributeTagInfo)
            .map(|info| info.FileAttributes)
    }

    /// Refuses a link or junction, and anything but a folder.
    fn plain_folder(handle: &impl AsRawHandle, name: &OsStr) -> io::Result<()> {
        let attributes = attributes(handle)?;
        if attributes & REPARSE_POINT != 0 {
            return Err(link_refused(name));
        }
        if attributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a folder", name.display()),
            ));
        }
        Ok(())
    }

    /// Opens or creates `name` (one component) relative to the held folder `parent`: the name is
    /// looked up in that very folder, whatever happens to the paths leading to it.
    fn open_below(
        parent: &impl AsRawHandle,
        name: &OsStr,
        access: u32,
        share: u32,
        disposition: u32,
        options: u32,
    ) -> io::Result<OwnedHandle> {
        let mut wide: Vec<u16> = name.encode_wide().collect();
        let length = u16::try_from(wide.len() * 2)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "the name is too long"))?;
        let unicode = UNICODE_STRING {
            Length: length,
            MaximumLength: length,
            Buffer: wide.as_mut_ptr(),
        };
        let object = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: parent.as_raw_handle(),
            ObjectName: &unicode,
            Attributes: OBJ_CASE_INSENSITIVE,
            SecurityDescriptor: ptr::null(),
            SecurityQualityOfService: ptr::null(),
        };
        let mut handle: HANDLE = ptr::null_mut();
        // SAFETY: zero is a valid IO_STATUS_BLOCK, and NtCreateFile fills it.
        let mut status_block: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
        // SAFETY: every pointer refers to a live local for the duration of the call.
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                access,
                &object,
                &mut status_block,
                ptr::null(),
                FILE_ATTRIBUTE_NORMAL,
                share,
                disposition,
                options,
                ptr::null(),
                0,
            )
        };
        nt_result(status)?;
        // SAFETY: NtCreateFile succeeded, so `handle` is an open handle owned here.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    /// Opens the folder `root` by path and holds it (see [`super::HeldRoot::open`]), and with `create` it is created first when missing.
    pub(super) fn open_root(
        root: &Path,
        may_be_link: bool,
        create: bool,
    ) -> io::Result<OwnedHandle> {
        if create {
            fs::create_dir_all(root)?;
        }
        let mut flags = FILE_FLAG_BACKUP_SEMANTICS;
        if !may_be_link {
            flags |= FILE_FLAG_OPEN_REPARSE_POINT;
        }
        let handle = OwnedHandle::from(
            fs::OpenOptions::new()
                .access_mode(FOLDER_ACCESS)
                .share_mode(HOLD)
                .custom_flags(flags)
                .open(root)?,
        );
        plain_folder(&handle, root.as_os_str())?;
        Ok(handle)
    }

    /// The folders below a held `root`, each opened relative to its held parent and held open
    /// (see [`super::move_held`]).
    struct Held<'a> {
        root: &'a OwnedHandle,
        below: Vec<OwnedHandle>,
    }

    impl<'a> Held<'a> {
        fn walk(root: &'a OwnedHandle, names: &[&OsStr], create: bool) -> io::Result<Self> {
            let mut held = Self {
                root,
                below: Vec::with_capacity(names.len()),
            };
            let disposition = if create { FILE_OPEN_IF } else { FILE_OPEN };
            for name in names {
                let handle = open_below(
                    held.last(),
                    name,
                    FOLDER_ACCESS,
                    HOLD,
                    disposition,
                    FILE_DIRECTORY_FILE | NO_LINK,
                )?;
                plain_folder(&handle, name)?;
                held.below.push(handle);
            }
            Ok(held)
        }

        fn last(&self) -> &OwnedHandle {
            self.below.last().unwrap_or(self.root)
        }
    }

    fn split(relative: &Path) -> io::Result<(Vec<&OsStr>, &OsStr)> {
        let mut names = Vec::new();
        for component in relative.components() {
            let Component::Normal(name) = component else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} is not a plain relative path", relative.display()),
                ));
            };
            names.push(name);
        }
        let name = names
            .pop()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the path is empty"))?;
        Ok((names, name))
    }

    /// Renames the open file into the held folder as `name`, never replacing a file, through `NtSetInformationFile` because the Win32 `SetFileInformationByHandle` refuses a relative name.
    fn rename_into(file: &impl AsRawHandle, folder: &OwnedHandle, name: &OsStr) -> io::Result<()> {
        let wide: Vec<u16> = name.encode_wide().collect();
        let size = offset_of!(FILE_RENAME_INFORMATION, FileName) + (wide.len() + 1) * 2;
        let mut buffer = vec![0u64; size.div_ceil(8)];
        let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
        // SAFETY: `buffer` is zeroed (`ReplaceIfExists` false), aligned for
        // FILE_RENAME_INFORMATION and large enough for the name and its terminator.
        unsafe {
            (*info).RootDirectory = folder.as_raw_handle();
            (*info).FileNameLength = (wide.len() * 2) as u32;
            ptr::copy_nonoverlapping(
                wide.as_ptr(),
                ptr::addr_of_mut!((*info).FileName).cast::<u16>(),
                wide.len(),
            );
        }
        // SAFETY: zero is a valid IO_STATUS_BLOCK, and NtSetInformationFile fills it.
        let mut status_block: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
        // SAFETY: `info` points to `size` bytes of FILE_RENAME_INFORMATION, alive for the call.
        let status = unsafe {
            NtSetInformationFile(
                file.as_raw_handle(),
                &mut status_block,
                info.cast_const().cast::<c_void>(),
                size as u32,
                FileRenameInformation,
            )
        };
        nt_result(status)
    }

    /// An NTSTATUS as an `io::Error` (by its Win32 error code).
    fn nt_result(status: i32) -> io::Result<()> {
        if status < 0 {
            // SAFETY: a plain status conversion.
            let code = unsafe { RtlNtStatusToDosError(status) };
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        Ok(())
    }

    /// Deletes the open file when its last handle closes.
    fn delete_on_close(file: &impl AsRawHandle) -> io::Result<()> {
        let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        set(
            file,
            FileDispositionInfo,
            &info,
            size_of::<FILE_DISPOSITION_INFO>(),
        )
    }

    fn clear_read_only(file: &impl AsRawHandle, attributes: u32) -> io::Result<()> {
        if attributes & FILE_ATTRIBUTE_READONLY == 0 {
            return Ok(());
        }
        let rest = attributes & !FILE_ATTRIBUTE_READONLY;
        // Zero times leave them unchanged.
        let info = FILE_BASIC_INFO {
            FileAttributes: if rest == 0 {
                FILE_ATTRIBUTE_NORMAL
            } else {
                rest
            },
            ..FILE_BASIC_INFO::default()
        };
        set(file, FileBasicInfo, &info, size_of::<FILE_BASIC_INFO>())
    }

    /// Reads the plain file `relative` below the held `root`, at most `limit` bytes (see
    /// [`super::HeldRoot::read`]).
    pub(super) fn read_file(
        root: &OwnedHandle,
        relative: &Path,
        limit: u64,
    ) -> io::Result<Vec<u8>> {
        let (folders, name) = split(relative)?;
        let held = Held::walk(root, &folders, false)?;
        let file = fs::File::from(open_below(
            held.last(),
            name,
            FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            FILE_SHARE_READ,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE | NO_LINK,
        )?);
        if attributes(&file)? & REPARSE_POINT != 0 {
            return Err(link_refused(name));
        }
        let standard: FILE_STANDARD_INFO = query(&file, FileStandardInfo)?;
        if standard.EndOfFile as u64 > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "File exceeds the size limit",
            ));
        }
        let mut bytes = Vec::new();
        io::Read::read_to_end(&mut io::Read::take(&file, limit + 1), &mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "File exceeds the size limit",
            ));
        }
        Ok(bytes)
    }

    fn restore_attributes(file: &impl AsRawHandle, attributes: u32) -> io::Result<()> {
        if attributes & FILE_ATTRIBUTE_READONLY == 0 {
            return Ok(());
        }
        let info = FILE_BASIC_INFO {
            FileAttributes: attributes,
            ..FILE_BASIC_INFO::default()
        };
        set(file, FileBasicInfo, &info, size_of::<FILE_BASIC_INFO>())
    }

    pub(super) fn move_file(
        source_root: &OwnedHandle,
        source: &Path,
        target_root: &Path,
        target: &Path,
        force_copy: bool,
    ) -> io::Result<()> {
        let (source_folders, source_name) = split(source)?;
        let (target_folders, target_name) = split(target)?;
        let source_held = Held::walk(source_root, &source_folders, false)?;
        let file = fs::File::from(open_below(
            source_held.last(),
            source_name,
            DELETE | FILE_READ_DATA | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | SYNCHRONIZE,
            FILE_SHARE_READ,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE | NO_LINK,
        )?);
        let attributes = attributes(&file)?;
        if attributes & REPARSE_POINT != 0 {
            return Err(link_refused(source_name));
        }
        let standard: FILE_STANDARD_INFO = query(&file, FileStandardInfo)?;
        if standard.NumberOfLinks != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} has other names (hard links)", source_name.display()),
            ));
        }
        let target_handle = open_root(target_root, false, true)?;
        let target_held = Held::walk(&target_handle, &target_folders, true)?;
        let renamed = if force_copy {
            Err(io::Error::from_raw_os_error(NOT_SAME_DEVICE))
        } else {
            rename_into(&file, target_held.last(), target_name)
        };
        match renamed {
            Err(error) if super::crosses_volumes(&error) => copy_then_delete(
                &file,
                attributes,
                standard.EndOfFile as u64,
                target_held.last(),
                target_name,
            ),
            other => other,
        }
    }

    /// Moves the file to another volume by copying it, checking its size, and deleting the source by handle, and a failure removes the copy again.
    fn copy_then_delete(
        source: &fs::File,
        attributes: u32,
        size: u64,
        folder: &OwnedHandle,
        name: &OsStr,
    ) -> io::Result<()> {
        let mut output = fs::File::from(open_below(
            folder,
            name,
            FILE_GENERIC_WRITE | DELETE,
            0,
            FILE_CREATE,
            FILE_NON_DIRECTORY_FILE | NO_LINK,
        )?);
        let copied = (|| {
            let bytes = io::copy(&mut &*source, &mut output)?;
            output.flush()?;
            output.sync_all()?;
            if bytes != size {
                return Err(io::Error::other("the copy is incomplete"));
            }
            Ok(())
        })();
        let result = copied.and_then(|()| {
            clear_read_only(source, attributes)?;
            delete_on_close(source).inspect_err(|_| {
                // N1: the source stays, so it keeps its read-only attribute.
                let _ = restore_attributes(source, attributes);
            })
        });
        if result.is_err() {
            let _ = delete_on_close(&output);
        }
        result
    }

    /// Frees a buffer the system allocated with `LocalAlloc`.
    pub(crate) struct LocalBuffer(pub(crate) *mut c_void);

    impl Drop for LocalBuffer {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the pointer came from a system call that allocates with LocalAlloc.
                unsafe { LocalFree(self.0) };
            }
        }
    }

    /// Returns `sid` as a string SID such as `S-1-5-32-544`, or `None` when it is null or invalid.
    pub(crate) fn sid_string(sid: PSID) -> Option<String> {
        if sid.is_null() {
            return None;
        }
        let mut text: *mut u16 = ptr::null_mut();
        // SAFETY: `sid` points into a live security descriptor, and `text` receives a LocalAlloc'd
        // NUL-terminated string.
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return None;
        }
        let _free = LocalBuffer(text.cast());
        // SAFETY: `text` is NUL-terminated.
        let length = (0..).take_while(|&i| unsafe { *text.add(i) } != 0).count();
        // SAFETY: `length` u16s are readable at `text`.
        let wide = unsafe { std::slice::from_raw_parts(text, length) };
        Some(String::from_utf16_lossy(wide))
    }

    /// The ACE types that allow: `ACCESS_ALLOWED`, `ACCESS_ALLOWED_OBJECT`,
    /// `ACCESS_ALLOWED_CALLBACK` and `ACCESS_ALLOWED_CALLBACK_OBJECT`.
    const ALLOW_TYPES: [u8; 4] = [0, 5, 9, 11];
    /// The object ACE types (a flags field and up to two GUIDs before the SID).
    const OBJECT_TYPES: [u8; 6] = [5, 6, 7, 8, 11, 12];

    fn read_dacl(dacl: *const ACL) -> Vec<AceEntry> {
        // SAFETY: `dacl` points to a valid ACL inside a live security descriptor.
        let count = unsafe { (*dacl).AceCount };
        let mut entries = Vec::with_capacity(usize::from(count));
        for index in 0..u32::from(count) {
            let mut ace: *mut c_void = ptr::null_mut();
            // SAFETY: `index` is below the ACL's ACE count.
            if unsafe { GetAce(dacl, index, &mut ace) } == 0 || ace.is_null() {
                // An ACE that cannot be read may allow anything.
                entries.push(AceEntry {
                    allow: true,
                    flags: 0,
                    mask: GENERIC_ALL_RIGHT,
                    sid: None,
                });
                continue;
            }
            let bytes = ace.cast::<u8>();
            // SAFETY: every ACE starts with an ACE_HEADER and an access mask.
            let (kind, flags, size, mask) = unsafe {
                (
                    *bytes,
                    *bytes.add(1),
                    usize::from(ptr::read_unaligned(bytes.add(2).cast::<u16>())),
                    ptr::read_unaligned(bytes.add(4).cast::<u32>()),
                )
            };
            let sid_offset = if OBJECT_TYPES.contains(&kind) {
                // SAFETY: an object ACE has its flags right after the mask.
                let object_flags = unsafe { ptr::read_unaligned(bytes.add(8).cast::<u32>()) };
                12 + 16 * usize::from(object_flags & 1 != 0)
                    + 16 * usize::from(object_flags & 2 != 0)
            } else {
                8
            };
            let sid = if sid_offset + 8 <= size {
                // SAFETY: the SID lies within the ACE's own size.
                sid_string(unsafe { bytes.add(sid_offset) }.cast())
            } else {
                None
            };
            entries.push(AceEntry {
                allow: ALLOW_TYPES.contains(&kind),
                flags,
                mask,
                sid,
            });
        }
        entries
    }

    /// The owner and DACL of the folder `handle` is open on (with `READ_CONTROL`).
    fn security_of(handle: &impl AsRawHandle) -> io::Result<ObjectSecurity> {
        let mut owner: PSID = ptr::null_mut();
        let mut dacl: *mut ACL = ptr::null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: every out pointer refers to a live local, and the descriptor is freed below.
        let status = unsafe {
            GetSecurityInfo(
                handle.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                ptr::null_mut(),
                &mut dacl,
                ptr::null_mut(),
                &mut descriptor,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let _free = LocalBuffer(descriptor);
        Ok(ObjectSecurity {
            owner: sid_string(owner),
            dacl: (!dacl.is_null()).then(|| read_dacl(dacl)),
        })
    }

    /// The final path of the folder `handle` is open on (`\\?\C:\...` or `\\?\UNC\...`).
    fn final_path(handle: &impl AsRawHandle) -> io::Result<PathBuf> {
        let mut buffer = vec![0u16; 512];
        loop {
            // SAFETY: `buffer` holds `buffer.len()` writable u16s.
            let length = unsafe {
                GetFinalPathNameByHandleW(
                    handle.as_raw_handle(),
                    buffer.as_mut_ptr(),
                    buffer.len() as u32,
                    FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
                )
            } as usize;
            if length == 0 {
                return Err(io::Error::last_os_error());
            }
            if length < buffer.len() {
                buffer.truncate(length);
                return Ok(PathBuf::from(OsString::from_wide(&buffer)));
            }
            buffer.resize(length + 1, 0);
        }
    }

    /// Reads the security of the held folder through a handle opened relative to it, and of the folders above it by the final path, so the same folder is checked whatever its path now names.
    pub(super) fn renamable_by_non_admins(root: &OwnedHandle) -> io::Result<bool> {
        let itself = open_below(
            root,
            OsStr::new(""),
            READ_CONTROL | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_OPEN,
            FILE_DIRECTORY_FILE | NO_LINK,
        )?;
        let mut chain = vec![security_of(&itself)?];
        let path = final_path(root)?;
        for above in path.ancestors().skip(1) {
            let folder = fs::OpenOptions::new()
                .access_mode(READ_CONTROL)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(above)?;
            chain.push(security_of(&folder)?);
        }
        Ok(renamable_chain(&chain))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_held_folder_cannot_be_renamed_or_deleted_until_released() {
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path().join("retail").join("data");
            fs::create_dir_all(&data).unwrap();
            let retail = dir.path().join("retail");
            let root = open_root(&retail, false, false).unwrap();
            let held = Held::walk(&root, &[OsStr::new("data")], false).unwrap();
            assert!(fs::rename(&data, retail.join("moved")).is_err());
            assert!(fs::remove_dir(&data).is_err());
            assert!(fs::rename(&retail, dir.path().join("aside")).is_err());
            drop(held);
            drop(root);
            fs::rename(&data, retail.join("moved")).unwrap();
            fs::rename(&retail, dir.path().join("aside")).unwrap();
        }

        #[test]
        fn a_file_with_another_name_is_never_moved() {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join("retail");
            fs::create_dir_all(&source).unwrap();
            fs::write(source.join("a.dll"), b"data").unwrap();
            fs::hard_link(source.join("a.dll"), dir.path().join("other.dll")).unwrap();
            let target = dir.path().join("quarantine");
            let error = super::super::move_held(
                &super::super::HeldRoot::open(&source, false).unwrap(),
                Path::new("a.dll"),
                &target,
                Path::new("a.dll"),
                false,
            )
            .unwrap_err();
            assert!(error.to_string().contains("hard links"), "{error}");
            assert!(source.join("a.dll").is_file());
            assert!(!target.join("a.dll").exists());
        }

        #[test]
        fn a_file_is_read_through_the_held_folder_and_never_through_a_link() {
            let dir = tempfile::tempdir().unwrap();
            let retail = dir.path().join("retail");
            fs::create_dir_all(retail.join("sub")).unwrap();
            fs::write(retail.join("sub").join("a.json"), b"inventory").unwrap();
            let root = super::super::HeldRoot::open(&retail, false).unwrap();
            assert_eq!(
                root.read(Path::new(r"sub\a.json"), 64).unwrap(),
                b"inventory"
            );
            assert!(root.read(Path::new(r"sub\a.json"), 3).is_err());
            assert!(root.read(Path::new("missing.json"), 64).is_err());
            let outside = dir.path().join("outside");
            fs::create_dir_all(&outside).unwrap();
            fs::write(outside.join("a.json"), b"outside").unwrap();
            assert!(
                std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .arg(retail.join("link"))
                    .arg(&outside)
                    .output()
                    .is_ok_and(|o| o.status.success()),
                "this test needs mklink /J"
            );
            assert!(root.read(Path::new(r"link\a.json"), 64).is_err());
            assert!(super::super::HeldRoot::open(&retail.join("link"), false).is_err());
        }

        /// A folder in the user's temp folder is the user's own: renamable.
        #[test]
        fn a_folder_the_user_owns_is_renamable_by_non_admins() {
            let dir = tempfile::tempdir().unwrap();
            let retail = dir.path().join("retail");
            fs::create_dir_all(&retail).unwrap();
            let held = super::super::HeldRoot::open(&retail, false).unwrap();
            assert!(super::super::renamable_by_non_admins(&held).unwrap());
        }

        /// System folders only administrators can rename are accepted (their security is only
        /// read).
        #[test]
        fn an_administrator_only_system_folder_is_not_renamable_by_non_admins() {
            let windows = std::env::var_os("SystemRoot").expect("SystemRoot is set");
            let folder = Path::new(&windows).join("System32");
            let held = super::super::HeldRoot::open(&folder, false).unwrap();
            assert!(
                !super::super::renamable_by_non_admins(&held).unwrap(),
                "{}",
                folder.display()
            );
        }
    }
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
        // Renaming a file over a directory fails, and the temp file must not remain.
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
            root.join("a").join("b.exe")
        );
        assert_eq!(
            resolve_below(root, "a\\b.exe").unwrap(),
            root.join("a").join("b.exe")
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
        // Junctions need no privilege, so the test skips quietly if mklink is unavailable.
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

    const ADMINS: &str = "S-1-5-32-544";
    const SYSTEM: &str = "S-1-5-18";
    const TRUSTED_INSTALLER: &str =
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
    const USERS: &str = "S-1-5-32-545";
    const AUTHENTICATED: &str = "S-1-5-11";
    const CREATOR_OWNER: &str = "S-1-3-0";
    const PLAYER: &str = "S-1-5-21-1-2-3-1001";
    const READ_EXECUTE: u32 = 0x0012_00A9;
    const FULL: u32 = 0x001F_01FF;

    fn ace(sid: &str, mask: u32) -> AceEntry {
        AceEntry {
            allow: true,
            flags: 0,
            mask,
            sid: Some(sid.to_owned()),
        }
    }

    fn inherit_only(sid: &str, mask: u32) -> AceEntry {
        AceEntry {
            flags: 0x0B,
            ..ace(sid, mask)
        }
    }

    fn deny(sid: &str, mask: u32) -> AceEntry {
        AceEntry {
            allow: false,
            ..ace(sid, mask)
        }
    }

    /// An administrator-only folder: owned by TrustedInstaller, users may read it.
    fn locked() -> ObjectSecurity {
        ObjectSecurity {
            owner: Some(TRUSTED_INSTALLER.to_owned()),
            dacl: Some(vec![
                ace(TRUSTED_INSTALLER, FULL),
                ace(ADMINS, FULL),
                ace(SYSTEM, FULL),
                inherit_only(SYSTEM, GENERIC_ALL_RIGHT),
                ace(USERS, READ_EXECUTE),
                inherit_only(USERS, GENERIC_READ_RIGHT | GENERIC_EXECUTE_RIGHT),
                inherit_only(CREATOR_OWNER, GENERIC_ALL_RIGHT),
            ]),
        }
    }

    /// A volume root as Windows sets it up: users may create folders, and change what they
    /// create (inherit-only), never delete a child.
    fn volume_root() -> ObjectSecurity {
        ObjectSecurity {
            owner: Some(TRUSTED_INSTALLER.to_owned()),
            dacl: Some(vec![
                ace(ADMINS, FULL),
                ace(SYSTEM, FULL),
                ace(USERS, READ_EXECUTE),
                ace(AUTHENTICATED, 0x0000_0004),
                inherit_only(AUTHENTICATED, 0x0001_0000 | 0x0000_0002 | 0x0000_0001),
            ]),
        }
    }

    fn chain(root: ObjectSecurity, above: ObjectSecurity) -> Vec<ObjectSecurity> {
        vec![root, above, volume_root()]
    }

    fn with_ace(mut security: ObjectSecurity, entry: AceEntry) -> ObjectSecurity {
        security.dacl.as_mut().unwrap().push(entry);
        security
    }

    #[test]
    fn an_administrator_only_chain_is_not_renamable() {
        assert!(!renamable_chain(&chain(locked(), locked())));
        // Deny ACEs are ignored, and so is anything inherit-only.
        let denied = with_ace(locked(), deny(PLAYER, FULL));
        assert!(!renamable_chain(&chain(denied, locked())));
        let inherited = with_ace(locked(), inherit_only(PLAYER, FULL));
        assert!(!renamable_chain(&chain(locked(), inherited)));
        // A volume root's own folder (nothing above it) cannot be renamed.
        assert!(!renamable_chain(&[volume_root()]));
    }

    #[test]
    fn a_folder_or_a_folder_above_it_owned_by_a_user_is_renamable() {
        let owned = |owner: Option<&str>| ObjectSecurity {
            owner: owner.map(str::to_owned),
            ..locked()
        };
        assert!(renamable_chain(&chain(owned(Some(PLAYER)), locked())));
        assert!(renamable_chain(&chain(locked(), owned(Some(PLAYER)))));
        assert!(renamable_chain(&chain(owned(None), locked())));
        assert!(!renamable_chain(&chain(
            owned(Some(ADMINS)),
            owned(Some(SYSTEM))
        )));
        // The volume root's owner does not count: it cannot be renamed.
        let mut chain = chain(locked(), locked());
        chain[2].owner = Some(PLAYER.to_owned());
        assert!(!renamable_chain(&chain));
    }

    #[test]
    fn delete_or_a_dacl_or_owner_change_for_users_on_the_folder_or_above_is_renamable() {
        for mask in [
            DELETE_RIGHT,
            WRITE_DAC_RIGHT,
            WRITE_OWNER_RIGHT,
            GENERIC_ALL_RIGHT,
            GENERIC_WRITE_RIGHT,
            0x0013_01BF, // Modify
        ] {
            for sid in [USERS, AUTHENTICATED, PLAYER, CREATOR_OWNER] {
                let open = with_ace(locked(), ace(sid, mask));
                assert!(
                    renamable_chain(&chain(open.clone(), locked())),
                    "{sid} {mask:#x}"
                );
                assert!(renamable_chain(&chain(locked(), open)), "{sid} {mask:#x}");
            }
            for sid in [ADMINS, SYSTEM, TRUSTED_INSTALLER] {
                let open = with_ace(locked(), ace(sid, mask));
                assert!(!renamable_chain(&chain(open, locked())), "{sid} {mask:#x}");
            }
        }
        // Writing into the folder alone is no rename.
        let writable = with_ace(locked(), ace(USERS, 0x0012_0116));
        assert!(!renamable_chain(&chain(writable, locked())));
    }

    #[test]
    fn deleting_a_child_in_any_parent_up_to_the_volume_root_is_renamable() {
        for mask in [FILE_DELETE_CHILD_RIGHT, GENERIC_ALL_RIGHT, FULL] {
            let parent = with_ace(locked(), ace(USERS, mask));
            assert!(renamable_chain(&chain(locked(), parent)), "{mask:#x}");
            let mut chain = chain(locked(), locked());
            chain[2] = with_ace(volume_root(), ace(AUTHENTICATED, mask));
            assert!(renamable_chain(&chain), "{mask:#x}");
        }
        // On the retail folder itself, FILE_DELETE_CHILD only reaches its contents.
        let root = with_ace(locked(), ace(USERS, FILE_DELETE_CHILD_RIGHT));
        assert!(!renamable_chain(&chain(root, locked())));
    }

    #[test]
    fn a_null_dacl_or_an_unreadable_trustee_is_renamable() {
        let null = ObjectSecurity {
            dacl: None,
            ..locked()
        };
        assert!(renamable_chain(&chain(null.clone(), locked())));
        assert!(renamable_chain(&chain(locked(), null.clone())));
        let mut chain_null_root = chain(locked(), locked());
        chain_null_root[2] = null;
        assert!(renamable_chain(&chain_null_root));
        let unknown = with_ace(
            locked(),
            AceEntry {
                sid: None,
                ..ace(ADMINS, DELETE_RIGHT)
            },
        );
        assert!(renamable_chain(&chain(unknown, locked())));
    }

    #[test]
    fn same_path_compares_components_lexically_and_ignoring_case() {
        let same = |a: &str, b: &str| same_path(Path::new(a), Path::new(b));
        assert!(same(r"C:\A\B", r"c:\a\b"));
        assert!(same(r"C:\a\b\", r"C:\a\b"));
        assert!(same(r"C:\a\.\b", r"C:\a\b"));
        assert!(same(r"C:\a\x\..\b", r"C:\a\b"));
        assert!(same(r"C:/a/b", r"C:\a\b"));
        assert!(same(r"\\?\C:\a", r"\\?\c:\A"));
        assert!(!same(r"\\?\C:\a", r"C:\a"));
        assert!(!same(r"a\b", r"C:\a\b"));
        assert!(!same(r"C:\a", r"C:\ab"));
        assert!(!same(r"C:\a", r"D:\a"));
    }

    #[test]
    fn same_file_needs_both_paths_to_exist_and_resolve_alike() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        fs::write(&file, b"x").unwrap();
        assert!(same_file(&file, &file));
        assert!(same_file(&file, &dir.path().join(".").join("a.txt")));
        let missing = dir.path().join("missing");
        assert!(!same_file(&missing, &missing));
        assert!(!same_file(&file, &missing));
        assert!(!same_file(&missing, &file));
    }

    #[test]
    fn the_root_of_the_drive_is_a_drive_root_and_a_folder_on_it_is_not() {
        let root = crate::testutil::drive_root();
        let doubled = format!("{}{}", root.display(), std::path::MAIN_SEPARATOR);
        assert!(is_drive_root(&root), "{}", root.display());
        assert!(is_drive_root(Path::new(&doubled)), "{doubled}");
        for other in [
            crate::testutil::on_drive_root("Games"),
            crate::testutil::on_drive_root("Games/"),
            String::new(),
            "Games".to_owned(),
        ] {
            assert!(!is_drive_root(Path::new(&other)), "{other}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn only_a_bare_drive_letter_is_a_drive_root() {
        for root in [r"C:\", "C:", r"c:\", r"C:\\", "z:"] {
            assert!(is_drive_root(Path::new(root)), "{root}");
        }
        for other in [
            "c:/",
            r"\\server\share\",
            r"\\?\C:\",
            r"C:\Games",
            r"C:\Games\",
            "",
            "C",
            r"\",
        ] {
            assert!(!is_drive_root(Path::new(other)), "{other}");
        }
    }

    #[test]
    fn clear_readonly_clears_a_file_and_ignores_a_missing_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        fs::write(&file, "x").unwrap();
        let mut permissions = fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&file, permissions).unwrap();
        clear_readonly(&file);
        assert!(!fs::metadata(&file).unwrap().permissions().readonly());
        clear_readonly(&dir.path().join("missing"));
    }
}
