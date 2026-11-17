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

/// A process-unique token for temporary file names.
pub fn unique_token() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{:x}{:x}{:x}", std::process::id(), nanos, n)
}

/// Writes `data` to `<path>.<token>.tmp` and moves it over `path`. The temporary file is removed
/// if anything fails. Parent directories are created.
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

/// Feeds the file at `path` to `update` in chunks.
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

/// Streaming CRC-32 of a file.
pub fn crc32_file(path: &Path) -> io::Result<u32> {
    let mut hasher = crc32fast::Hasher::new();
    stream_file(path, |chunk| hasher.update(chunk))?;
    Ok(hasher.finalize())
}

/// Upper-case hex SHA-256 of a byte slice.
pub fn sha256_hex_upper(data: &[u8]) -> String {
    hex_upper(&Sha256::digest(data))
}

/// Streaming upper-case hex SHA-256 of a file.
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

/// `ERROR_NOT_SAME_DEVICE`: a rename cannot leave its volume.
const NOT_SAME_DEVICE: i32 = 17;

/// True when a rename failed because the target is on another volume.
pub fn crosses_volumes(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::CrossesDevices || error.raw_os_error() == Some(NOT_SAME_DEVICE)
}

/// A folder opened once and held open for a whole run (PATCH_FORMAT 13.1 step 5): held without
/// share-delete, it cannot be renamed, deleted or replaced by a junction while held, and every
/// later read or move below it goes through this handle, never through its path again.
pub struct HeldRoot {
    path: PathBuf,
    #[cfg(windows)]
    handle: std::os::windows::io::OwnedHandle,
}

impl HeldRoot {
    /// Opens `path` once. With `may_be_link` false a folder that is itself a link or junction is
    /// refused (the elevated helper); with it true one is followed (the player's own run: a game
    /// folder can be a junction) and its target is what is held.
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

/// Moves `source_root\source` to `target_root\target` (both relative paths of plain components)
/// with every folder on both ways held open, so that no link swapped in can redirect it
/// (PATCH_FORMAT 13.1 step 5, the elevated quarantine). `source_root` is the folder held for the
/// whole run ([`HeldRoot`]); every folder below it is opened relative to its held parent. The
/// target root is opened without following a link and refused if it is one, and every folder below
/// it is created or opened relative to its held parent. Each folder is refused if it is a link or
/// junction and held without share-delete while the file moves: a held folder cannot be renamed,
/// deleted or replaced. The file itself is opened the same way (a plain file with one name, not a
/// link) and renamed by handle into the held target folder, never by path; when the target is on
/// another volume (or `force_copy`), it is copied into a new file there, flushed, its size
/// checked, and the source is then deleted by handle; on any failure the copy is removed and the
/// source stays. A target that already exists is never replaced.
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

/// Outside Windows (unused there; the launcher is Windows only): a create and a rename by path.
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
mod held {
    use super::{NOT_SAME_DEVICE, PathError, REPARSE_POINT};
    use std::{
        ffi::{OsStr, c_void},
        fs,
        io::{self, Write},
        mem::{offset_of, size_of},
        os::windows::{
            ffi::OsStrExt,
            fs::OpenOptionsExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        path::{Component, Path},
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
            Foundation::{HANDLE, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, UNICODE_STRING},
            Storage::FileSystem::{
                DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY,
                FILE_ATTRIBUTE_TAG_INFO, FILE_BASIC_INFO, FILE_DISPOSITION_INFO,
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_WRITE,
                FILE_INFO_BY_HANDLE_CLASS, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_READ,
                FILE_SHARE_WRITE, FILE_STANDARD_INFO, FILE_TRAVERSE, FILE_WRITE_ATTRIBUTES,
                FileAttributeTagInfo, FileBasicInfo, FileDispositionInfo, FileStandardInfo,
                GetFileInformationByHandleEx, SYNCHRONIZE, SetFileInformationByHandle,
            },
            System::IO::IO_STATUS_BLOCK,
        },
    };

    /// What a held folder is opened for: its attributes and opening names below it.
    const FOLDER_ACCESS: u32 = FILE_READ_ATTRIBUTES | FILE_TRAVERSE | SYNCHRONIZE;
    /// Others may still read and write a held folder, never rename or delete it.
    const HOLD: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;
    /// No link is followed; I/O on the handle is synchronous (std reads and writes it).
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
        // SAFETY: zero is a valid IO_STATUS_BLOCK; NtCreateFile fills it.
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

    /// Opens the folder `root` by path and holds it (see [`super::HeldRoot::open`]); with
    /// `create`, it is created first when missing.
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

    /// The folders and the file name of a relative path of plain components.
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

    /// Renames the open file into the held folder `folder` as `name`, never replacing a file.
    /// The name is resolved relative to the folder's handle (`NtSetInformationFile`; the Win32
    /// `SetFileInformationByHandle` refuses a relative name).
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
        // SAFETY: zero is a valid IO_STATUS_BLOCK; NtSetInformationFile fills it.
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
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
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

    /// Sets the attributes back to `attributes` when [`clear_read_only`] changed them.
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

    /// The move to another volume: a new file in the held folder, the copy, a flush and a size
    /// check, then the source is deleted by handle. On any failure the copy is removed again.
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
