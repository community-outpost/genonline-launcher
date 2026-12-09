//! The Recycle Bin through the Windows shell: `SHFileOperationW` with `FOF_ALLOWUNDO`.

use crate::platform::recycle_bin::RecycleBin;
use std::{io, os::windows::ffi::OsStrExt, path::Path};
use windows_sys::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW,
    SHFileOperationW,
};

pub struct ShFileOperationRecycleBin;

impl RecycleBin for ShFileOperationRecycleBin {
    fn recycle(&self, path: &Path) -> io::Result<()> {
        let absolute = std::path::absolute(path)?;
        // A list of paths ending with an empty one: two NULs.
        let from: Vec<u16> = absolute.as_os_str().encode_wide().chain([0, 0]).collect();
        let mut operation = SHFILEOPSTRUCTW {
            hwnd: std::ptr::null_mut(),
            wFunc: FO_DELETE,
            pFrom: from.as_ptr(),
            pTo: std::ptr::null(),
            fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as u16,
            fAnyOperationsAborted: 0,
            hNameMappings: std::ptr::null_mut(),
            lpszProgressTitle: std::ptr::null(),
        };
        // SAFETY: `from` is a double-NUL terminated wide string that outlives the call and the
        // structure asks for no window and no name mappings.
        let result = unsafe { SHFileOperationW(&mut operation) };
        if result != 0 || operation.fAnyOperationsAborted != 0 || path.exists() {
            return Err(io::Error::other(format!(
                "The file could not be moved to the Recycle Bin (code {result})"
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "moves a temporary file into the real Recycle Bin of this machine"]
    fn a_file_goes_to_the_recycle_bin_and_a_folder_or_missing_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Last Replay.rep");
        std::fs::write(&file, b"GENREP").unwrap();
        let bin = ShFileOperationRecycleBin;
        bin.recycle_file(&file).unwrap();
        assert!(!file.exists());
        assert_eq!(
            bin.recycle_file(&file).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert!(bin.recycle_file(dir.path()).is_err());
        assert!(dir.path().is_dir(), "a folder is never moved");
    }
}
