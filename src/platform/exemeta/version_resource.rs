//! The version resource of a PE exe, read with the version API of Windows.

use crate::platform::{
    exemeta::{ExeInfo, ExeMeta, numeric_version},
    fsutil::to_wide,
};
use std::{ffi::c_void, io, path::Path};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
};

/// US English in UTF-16, for a resource that names no language.
const DEFAULT_LANGUAGE: &str = "040904b0";

pub struct VersionResourceExeMeta;

impl ExeMeta for VersionResourceExeMeta {
    fn read(&self, exe: &Path) -> io::Result<ExeInfo> {
        let block = VersionBlock::load(exe)?;
        let language = block.language();
        Ok(ExeInfo::from_strings(block.numeric(), |key| {
            block.string(&language, key)
        }))
    }
}

/// The version resource of one file, as `GetFileVersionInfoW` copies it.
struct VersionBlock(Vec<u8>);

impl VersionBlock {
    fn load(exe: &Path) -> io::Result<Self> {
        let wide = to_wide(exe);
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
        Ok(Self(block))
    }

    /// The value at `sub_block` and its length as `VerQueryValueW` counts it.
    fn query(&self, sub_block: &str) -> Option<(*const c_void, u32)> {
        let name = to_wide(sub_block);
        let mut data: *mut c_void = std::ptr::null_mut();
        let mut len = 0;
        // SAFETY: the block outlives the pointer returned into it, which is only read while the
        // block is alive.
        let found =
            unsafe { VerQueryValueW(self.0.as_ptr().cast(), name.as_ptr(), &mut data, &mut len) };
        (found != 0 && !data.is_null()).then_some((data.cast_const(), len))
    }

    /// The release of the fixed file info, zeros when the resource has none.
    fn numeric(&self) -> [u16; 4] {
        let Some((data, len)) = self.query("\\") else {
            return [0; 4];
        };
        if (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>() {
            return [0; 4];
        }
        // SAFETY: the length was checked, the block is alive, and the struct is read unaligned.
        let fixed = unsafe { data.cast::<VS_FIXEDFILEINFO>().read_unaligned() };
        numeric_version(fixed.dwProductVersionMS, fixed.dwProductVersionLS)
    }

    /// The first language and code page pair of the file, written as eight hex digits.
    fn language(&self) -> String {
        self.query("\\VarFileInfo\\Translation")
            .filter(|(_, len)| *len >= 4)
            .map(|(data, _)| {
                // SAFETY: at least four bytes are there, as checked.
                let pair = unsafe { data.cast::<[u16; 2]>().read_unaligned() };
                format!("{:04x}{:04x}", pair[0], pair[1])
            })
            .unwrap_or_else(|| DEFAULT_LANGUAGE.to_owned())
    }

    /// The string `key` of the string table of `language`.
    fn string(&self, language: &str, key: &str) -> Option<String> {
        let (data, len) = self.query(&format!("\\StringFileInfo\\{language}\\{key}"))?;
        // SAFETY: `len` counts UTF-16 units of a NUL terminated string inside the block.
        let units = unsafe { std::slice::from_raw_parts(data.cast::<u16>(), len as usize) };
        Some(
            String::from_utf16_lossy(units)
                .trim_end_matches('\0')
                .to_owned(),
        )
    }
}
