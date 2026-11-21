//! The build identity of an installed game exe, read from its version resource (S19).
//!
//! The numeric product version `YYYY.M.P.0` is the release. The strings `GenOnlineChannel`
//! (`live`, `test` or `dev`), `GenOnlineBaselineDataPack`, `GitCommit`, `GitReleaseTag` and the
//! string `ProductVersion` (`2026.11.0-dev+sha`) come from the string table.

use std::{io, path::Path};

/// What a game exe says about its build.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExeInfo {
    /// The numeric product version of the fixed file info.
    pub numeric: [u16; 4],
    /// The string `ProductVersion`, for example `2026.11.0-dev+abc1234`.
    pub product_version: Option<String>,
    pub channel: Option<String>,
    pub baseline_data_pack: Option<String>,
    pub git_commit: Option<String>,
    pub git_release_tag: Option<String>,
}

impl ExeInfo {
    /// The release `YYYY.M.P`: the first three numbers of the numeric product version.
    pub fn release(&self) -> String {
        let [year, month, patch, _] = self.numeric;
        format!("{year}.{month}.{patch}")
    }
}

/// Splits the two halves of `VS_FIXEDFILEINFO.dwProductVersion` into four numbers.
pub fn numeric_version(most: u32, least: u32) -> [u16; 4] {
    [
        (most >> 16) as u16,
        most as u16,
        (least >> 16) as u16,
        least as u16,
    ]
}

/// Reads the version resource of `exe`.
#[cfg(windows)]
pub fn read(exe: &Path) -> io::Result<ExeInfo> {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
    };

    let wide: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let mut handle = 0;
    // SAFETY: `wide` is NUL terminated and `handle` is a valid out pointer.
    let size = unsafe { GetFileVersionInfoSizeW(wide.as_ptr(), &mut handle) };
    if size == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut block = vec![0u8; size as usize];
    // SAFETY: `block` holds `size` bytes, as the size query asked.
    if unsafe { GetFileVersionInfoW(wide.as_ptr(), 0, size, block.as_mut_ptr().cast()) } == 0 {
        return Err(io::Error::last_os_error());
    }

    let query = |sub_block: &str| -> Option<(*const c_void, u32)> {
        let name: Vec<u16> = sub_block.encode_utf16().chain([0]).collect();
        let mut data: *mut c_void = std::ptr::null_mut();
        let mut len = 0;
        // SAFETY: `block` outlives the pointer returned into it, which is only read below
        // while `block` is alive.
        let found =
            unsafe { VerQueryValueW(block.as_ptr().cast(), name.as_ptr(), &mut data, &mut len) };
        (found != 0 && !data.is_null()).then_some((data.cast_const(), len))
    };

    let mut info = ExeInfo::default();
    if let Some((data, len)) = query("\\")
        && len as usize >= std::mem::size_of::<VS_FIXEDFILEINFO>()
    {
        // SAFETY: the length was checked and the block is alive; the struct is read unaligned.
        let fixed = unsafe { data.cast::<VS_FIXEDFILEINFO>().read_unaligned() };
        info.numeric = numeric_version(fixed.dwProductVersionMS, fixed.dwProductVersionLS);
    }
    // The first language and code page pair of the file, written as eight hex digits.
    let language = query("\\VarFileInfo\\Translation")
        .filter(|(_, len)| *len >= 4)
        .map(|(data, _)| {
            // SAFETY: at least four bytes are there, as checked.
            let pair = unsafe { data.cast::<[u16; 2]>().read_unaligned() };
            format!("{:04x}{:04x}", pair[0], pair[1])
        })
        .unwrap_or_else(|| "040904b0".to_owned());
    let string = |key: &str| -> Option<String> {
        let (data, len) = query(&format!("\\StringFileInfo\\{language}\\{key}"))?;
        // SAFETY: `len` counts UTF-16 units of a NUL terminated string inside the block.
        let units = unsafe { std::slice::from_raw_parts(data.cast::<u16>(), len as usize) };
        let text = String::from_utf16_lossy(units);
        let text = text.trim_end_matches('\0').trim();
        (!text.is_empty()).then(|| text.to_owned())
    };
    info.product_version = string("ProductVersion");
    info.channel = string("GenOnlineChannel");
    info.baseline_data_pack = string("GenOnlineBaselineDataPack");
    info.git_commit = string("GitCommit");
    info.git_release_tag = string("GitReleaseTag");
    Ok(info)
}

/// Version resources only exist on Windows.
#[cfg(not(windows))]
pub fn read(_exe: &Path) -> io::Result<ExeInfo> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Version resources can only be read on Windows",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_release_is_the_first_three_numbers() {
        let numeric = numeric_version(0x07EA_000B, 0x0000_0000);
        assert_eq!(numeric, [2026, 11, 0, 0]);
        let info = ExeInfo {
            numeric,
            ..ExeInfo::default()
        };
        assert_eq!(info.release(), "2026.11.0");
    }
}
