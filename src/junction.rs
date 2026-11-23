//! Directory junctions, made with the Windows reparse point API and no administrator rights.
//!
//! `live\` and `test\` of a game folder are junctions to a folder of `versions\`. A junction is a
//! link of its own: removing it ([`remove`]) never touches the folder it points at, which is not
//! what `remove_dir_all` of the folder would do.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// `FSCTL_SET_REPARSE_POINT`.
#[cfg(windows)]
const SET_REPARSE_POINT: u32 = 0x0009_00A4;
/// `IO_REPARSE_TAG_MOUNT_POINT`, the tag of a junction.
#[cfg(windows)]
const MOUNT_POINT_TAG: u32 = 0xA000_0003;

/// The bytes of a mount point reparse buffer for `target`, an absolute path without the verbatim
/// prefix: the tag, the data length, the two names and their offsets.
#[cfg(windows)]
fn reparse_buffer(target: &Path) -> io::Result<Vec<u8>> {
    use std::os::windows::ffi::OsStrExt;
    let plain: Vec<u16> = target.as_os_str().encode_wide().collect();
    // The substitute name is the NT path, the print name is the one the player sees.
    let mut substitute: Vec<u16> = r"\??\".encode_utf16().collect();
    substitute.extend(&plain);
    let (substitute_bytes, print_bytes) = (substitute.len() * 2, plain.len() * 2);
    let data = 8 + substitute_bytes + 2 + print_bytes + 2;
    let too_long = || io::Error::new(io::ErrorKind::InvalidInput, "the target path is too long");
    let data_length = u16::try_from(data).map_err(|_| too_long())?;
    let to_u16 = |value: usize| u16::try_from(value).map_err(|_| too_long());
    let mut buffer = Vec::with_capacity(8 + data);
    buffer.extend(MOUNT_POINT_TAG.to_le_bytes());
    buffer.extend(data_length.to_le_bytes());
    buffer.extend(0u16.to_le_bytes());
    buffer.extend(0u16.to_le_bytes());
    buffer.extend(to_u16(substitute_bytes)?.to_le_bytes());
    buffer.extend(to_u16(substitute_bytes + 2)?.to_le_bytes());
    buffer.extend(to_u16(print_bytes)?.to_le_bytes());
    for unit in substitute.iter().chain(&[0]).chain(&plain).chain(&[0]) {
        buffer.extend(unit.to_le_bytes());
    }
    Ok(buffer)
}

/// Makes the junction `link` to the folder `target`. `link` must not exist and `target` must be a
/// folder. A failure, such as a volume without reparse points (FAT32, exFAT, many network
/// shares), leaves nothing behind.
#[cfg(windows)]
pub fn create(link: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, RawHandle},
    };
    use windows_sys::Win32::{
        Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT},
        System::IO::DeviceIoControl,
    };
    let target = std::path::absolute(target)?;
    if !target.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} is not a folder", target.display()),
        ));
    }
    // The verbatim form is not what a junction names.
    let plain = target
        .to_str()
        .and_then(|text| text.strip_prefix(r"\\?\"))
        .map_or(target.clone(), PathBuf::from);
    let buffer = reparse_buffer(&plain)?;
    fs::create_dir(link)?;
    let result = (|| {
        let folder = fs::OpenOptions::new()
            .write(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(link)?;
        let mut returned = 0u32;
        // SAFETY: the handle is a folder opened for writing that outlives the call, and the
        // buffer is a complete mount point reparse buffer of the length given.
        let done = unsafe {
            DeviceIoControl(
                folder.as_raw_handle() as RawHandle,
                SET_REPARSE_POINT,
                buffer.as_ptr().cast(),
                u32::try_from(buffer.len()).map_err(io::Error::other)?,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if done == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir(link);
    }
    result
}

#[cfg(not(windows))]
pub fn create(_link: &Path, _target: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "junctions are a Windows feature",
    ))
}

/// Whether `path` is a junction or another link.
pub fn is_link(path: &Path) -> bool {
    crate::fsutil::is_reparse_point(path).unwrap_or(false)
}

/// The folder a junction points at, `None` when `path` is no link.
pub fn target(path: &Path) -> Option<PathBuf> {
    if !is_link(path) {
        return None;
    }
    let target = fs::read_link(path).ok()?;
    let text = target.to_string_lossy();
    Some(PathBuf::from(
        text.strip_prefix(r"\\?\")
            .or_else(|| text.strip_prefix(r"\??\"))
            .unwrap_or(&text),
    ))
}

/// Removes the junction `path` itself and nothing it points at. A path that is no link is
/// refused, and a path that is not there is fine.
pub fn remove(path: &Path) -> io::Result<()> {
    match crate::fsutil::is_reparse_point(path) {
        Ok(true) => fs::remove_dir(path),
        Ok(false) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a junction", path.display()),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_junction_shows_its_target_and_is_removed_without_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        fs::create_dir_all(target.join("sub")).unwrap();
        fs::write(target.join("sub").join("file.txt"), "kept").unwrap();
        let link = dir.path().join("link");
        create(&link, &target).unwrap();
        assert!(is_link(&link) && !is_link(&target));
        assert_eq!(
            fs::read_to_string(link.join("sub").join("file.txt")).unwrap(),
            "kept"
        );
        assert_eq!(
            target_of(&link),
            std::path::absolute(&target)
                .unwrap()
                .canonicalize()
                .unwrap()
        );
        // A write through the link is a write in the target.
        fs::write(link.join("new.txt"), "dropped").unwrap();
        assert!(target.join("new.txt").is_file());
        remove(&link).unwrap();
        assert!(!link.exists());
        assert_eq!(
            fs::read_to_string(target.join("sub").join("file.txt")).unwrap(),
            "kept"
        );
        assert!(target.join("new.txt").is_file());
        // Gone is fine, a plain folder is refused and kept.
        remove(&link).unwrap();
        assert!(remove(&target).is_err());
        assert!(target.is_dir());
    }

    fn target_of(link: &Path) -> PathBuf {
        super::target(link).unwrap().canonicalize().unwrap()
    }

    #[test]
    fn a_junction_needs_a_folder_and_a_free_name_and_leaves_nothing_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, "x").unwrap();
        let link = dir.path().join("link");
        assert!(create(&link, &file).is_err());
        assert!(create(&link, &dir.path().join("missing")).is_err());
        assert!(!link.exists());
        let target = dir.path().join("target");
        fs::create_dir(&target).unwrap();
        create(&link, &target).unwrap();
        assert!(create(&link, &target).is_err(), "the name is taken");
        assert!(is_link(&link), "the first junction is untouched");
    }

    #[test]
    fn a_junction_can_be_renamed_and_the_old_name_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (dir.path().join("one"), dir.path().join("two"));
        for (folder, text) in [(&one, "one"), (&two, "two")] {
            fs::create_dir(folder).unwrap();
            fs::write(folder.join("v.txt"), text).unwrap();
        }
        let live = dir.path().join("live");
        create(&live, &one).unwrap();
        let next = dir.path().join("live.new");
        create(&next, &two).unwrap();
        remove(&live).unwrap();
        fs::rename(&next, &live).unwrap();
        assert_eq!(fs::read_to_string(live.join("v.txt")).unwrap(), "two");
        assert_eq!(fs::read_to_string(one.join("v.txt")).unwrap(), "one");
    }
}
