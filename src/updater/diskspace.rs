//! Free space before an update downloads anything, and a full disk reported as a full disk
//! (audit M10).
//!
//! An update needs, at its peak, the package plus its extracted payload in the staging folder
//! (`%LOCALAPPDATA%\GeneralsOnline\Updates`) and the payload again on the game's volume (the new
//! files are copied there while the journal keeps the old ones). The manifest names no unpacked
//! size, so the package size stands in for the payload. Needs on the same volume add up.

use super::{AREA, UpdateError};
use crate::log;
use std::{
    io,
    path::{Path, PathBuf},
};

/// `ERROR_HANDLE_DISK_FULL`.
const ERROR_HANDLE_DISK_FULL: i32 = 39;
/// `ERROR_DISK_FULL`.
const ERROR_DISK_FULL: i32 = 112;

/// Whether `error` means the volume is full.
pub fn is_disk_full(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(ERROR_DISK_FULL | ERROR_HANDLE_DISK_FULL)
    ) || error.kind() == io::ErrorKind::StorageFull
}

/// Volumes and their free space; faked in tests.
pub trait FreeSpace: Send + Sync {
    /// The root of the volume that holds `path` (`C:\`); `path` need not exist yet.
    fn volume(&self, path: &Path) -> io::Result<PathBuf>;
    /// Bytes the current user may still write on `volume`.
    fn free_bytes(&self, volume: &Path) -> io::Result<u64>;
}

/// The real volumes (`GetVolumePathNameW`, `GetDiskFreeSpaceExW`).
pub struct SystemFreeSpace;

#[cfg(windows)]
impl FreeSpace for SystemFreeSpace {
    fn volume(&self, path: &Path) -> io::Result<PathBuf> {
        use std::{
            ffi::OsString,
            os::windows::ffi::{OsStrExt, OsStringExt},
        };
        use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;
        // The nearest existing folder: the staging folder may not be created yet.
        let absolute = std::path::absolute(path)?;
        let existing = absolute
            .ancestors()
            .find(|p| p.exists())
            .unwrap_or(&absolute);
        let wide: Vec<u16> = existing.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut buffer = vec![0u16; 1024];
        let length = u32::try_from(buffer.len()).unwrap_or(u32::MAX);
        // SAFETY: both buffers are valid; `wide` is NUL-terminated and `buffer` holds `length`
        // UTF-16 units.
        if unsafe { GetVolumePathNameW(wide.as_ptr(), buffer.as_mut_ptr(), length) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        Ok(PathBuf::from(OsString::from_wide(&buffer[..end])))
    }

    fn free_bytes(&self, volume: &Path) -> io::Result<u64> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let wide: Vec<u16> = volume.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut available = 0u64;
        // SAFETY: `wide` is NUL-terminated; the optional totals are not requested.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &raw mut available,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(available)
    }
}

#[cfg(not(windows))]
impl FreeSpace for SystemFreeSpace {
    fn volume(&self, _: &Path) -> io::Result<PathBuf> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    fn free_bytes(&self, _: &Path) -> io::Result<u64> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// What an update needs where: `staging` (the package and the extracted payload, when a download
/// is still needed) and `game` (the payload). `package` stands in for the payload's size.
pub fn update_needs(package: u64, staging: Option<&Path>, game: &Path) -> Vec<(PathBuf, u64)> {
    let payload = package;
    let mut needs = Vec::new();
    if let Some(staging) = staging {
        needs.push((staging.to_path_buf(), package.saturating_add(payload)));
    }
    needs.push((game.to_path_buf(), payload));
    needs
}

/// Sums `needs` per volume and refuses the first volume without that much free space. A volume
/// whose free space cannot be read is not checked (logged): the update then fails later, as
/// before, with a full-disk message.
pub fn ensure(probe: &dyn FreeSpace, needs: &[(PathBuf, u64)]) -> Result<(), UpdateError> {
    let mut volumes: Vec<(PathBuf, u64)> = Vec::new();
    for (path, bytes) in needs {
        let volume = match probe.volume(path) {
            Ok(volume) => volume,
            Err(error) => {
                log::warning(
                    AREA,
                    &format!("Free space not checked for {}: {error}", path.display()),
                );
                continue;
            }
        };
        let key = volume.to_string_lossy().to_lowercase();
        match volumes
            .iter_mut()
            .find(|(v, _)| v.to_string_lossy().to_lowercase() == key)
        {
            Some((_, total)) => *total = total.saturating_add(*bytes),
            None => volumes.push((volume, *bytes)),
        }
    }
    for (volume, needed) in volumes {
        let free = match probe.free_bytes(&volume) {
            Ok(free) => free,
            Err(error) => {
                log::warning(
                    AREA,
                    &format!("Free space not checked on {}: {error}", volume.display()),
                );
                continue;
            }
        };
        if free < needed {
            let error = UpdateError::NotEnoughSpace {
                volume: display_volume(&volume),
                needed,
                free,
            };
            log::warning(AREA, &error.to_string());
            return Err(error);
        }
    }
    Ok(())
}

/// `C:\` as `C:`; other roots (`\\server\share\`, mounted folders) without the trailing `\`.
fn display_volume(volume: &Path) -> String {
    let text = volume.to_string_lossy();
    let trimmed = text.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        text.into_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Volumes by path prefix (`C:` holds every path starting with `C:`).
    pub(crate) struct FakeSpace(pub HashMap<&'static str, u64>);

    impl FreeSpace for FakeSpace {
        fn volume(&self, path: &Path) -> io::Result<PathBuf> {
            let text = path.to_string_lossy();
            self.0
                .keys()
                .find(|v| text.starts_with(*v))
                .map(|v| PathBuf::from(format!("{v}\\")))
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
        }

        fn free_bytes(&self, volume: &Path) -> io::Result<u64> {
            let text = volume.to_string_lossy();
            Ok(self.0[text.trim_end_matches('\\')])
        }
    }

    fn space(volumes: &[(&'static str, u64)]) -> FakeSpace {
        FakeSpace(volumes.iter().copied().collect())
    }

    #[test]
    fn needs_on_one_volume_add_up() {
        let needs = update_needs(
            100,
            Some(Path::new("C:\\Users\\u\\Updates")),
            Path::new("C:\\Games\\ZH"),
        );
        assert_eq!(needs[0].1, 200);
        assert_eq!(needs[1].1, 100);
        // 300 needed on C: in all.
        assert!(ensure(&space(&[("C:", 300)]), &needs).is_ok());
        let error = ensure(&space(&[("C:", 299)]), &needs).unwrap_err();
        assert!(
            matches!(&error, UpdateError::NotEnoughSpace { volume, needed: 300, free: 299 } if volume == "C:"),
            "{error:?}"
        );
    }

    #[test]
    fn the_refusal_names_the_drive_and_both_sizes() {
        const MIB: u64 = 1024 * 1024;
        let needs = update_needs(
            200 * MIB,
            Some(Path::new("C:\\Updates")),
            Path::new("C:\\ZH"),
        );
        let error = ensure(&space(&[("C:", 512 * MIB)]), &needs).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Not enough free space on C:: 600.0 MB needed, 512.0 MB free"
        );
    }

    #[test]
    fn each_volume_is_checked_for_its_own_need() {
        let needs = update_needs(
            100,
            Some(Path::new("C:\\Updates")),
            Path::new("D:\\Games\\ZH"),
        );
        assert!(ensure(&space(&[("C:", 200), ("D:", 100)]), &needs).is_ok());
        // The staging volume is short.
        let error = ensure(&space(&[("C:", 199), ("D:", 10_000)]), &needs).unwrap_err();
        assert!(
            matches!(&error, UpdateError::NotEnoughSpace { volume, needed: 200, .. } if volume == "C:")
        );
        // The game volume is short.
        let error = ensure(&space(&[("C:", 10_000), ("D:", 99)]), &needs).unwrap_err();
        assert!(
            matches!(&error, UpdateError::NotEnoughSpace { volume, needed: 100, free: 99 } if volume == "D:")
        );
        // A reused download needs only the game volume.
        let reuse = update_needs(100, None, Path::new("D:\\Games\\ZH"));
        assert!(ensure(&space(&[("C:", 0), ("D:", 100)]), &reuse).is_ok());
    }

    #[test]
    fn an_unreadable_volume_is_not_a_refusal() {
        let needs = update_needs(100, Some(Path::new("X:\\Updates")), Path::new("C:\\Games"));
        assert!(ensure(&space(&[("C:", 100)]), &needs).is_ok());
    }

    #[test]
    fn full_disk_errors_are_recognised() {
        assert!(is_disk_full(&io::Error::from_raw_os_error(112)));
        assert!(is_disk_full(&io::Error::from_raw_os_error(39)));
        assert!(is_disk_full(&io::Error::from(io::ErrorKind::StorageFull)));
        assert!(!is_disk_full(&io::Error::from_raw_os_error(5)));
        assert!(!is_disk_full(&io::Error::from(io::ErrorKind::InvalidData)));
    }

    #[cfg(windows)]
    #[test]
    fn the_system_probe_reads_the_temp_volume() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("not/yet/created");
        let volume = SystemFreeSpace.volume(&missing).unwrap();
        assert!(dir.path().starts_with(&volume), "{volume:?}");
        assert!(SystemFreeSpace.free_bytes(&volume).unwrap() > 0);
    }
}
