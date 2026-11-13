//! Small Windows API wrappers the INI check engine needs (registry, Documents, processes).

use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hive {
    CurrentUser,
    LocalMachine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// 32-bit view (WOW6432Node), what the 32-bit game sees.
    Bits32,
    Bits64,
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
        RRF_SUBKEY_WOW6432KEY, RRF_SUBKEY_WOW6464KEY, RegGetValueW,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(Some(0))
            .collect()
    }

    pub fn reg_string(hive: Hive, view: View, key: &str, value: &str) -> Option<String> {
        let root = match hive {
            Hive::CurrentUser => HKEY_CURRENT_USER,
            Hive::LocalMachine => HKEY_LOCAL_MACHINE,
        };
        let flags = RRF_RT_REG_SZ
            | RRF_RT_REG_EXPAND_SZ
            | match view {
                View::Bits32 => RRF_SUBKEY_WOW6432KEY,
                View::Bits64 => RRF_SUBKEY_WOW6464KEY,
            };
        let k = wide(key);
        let v = wide(value);
        let mut size: u32 = 0;
        // SAFETY: valid NUL-terminated strings; size query with null buffer.
        let rc = unsafe {
            RegGetValueW(
                root,
                k.as_ptr(),
                v.as_ptr(),
                flags,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut size,
            )
        };
        if rc != ERROR_SUCCESS || size == 0 || size > 65536 {
            return None;
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2) + 1];
        let mut size2 = (buf.len() * 2) as u32;
        // SAFETY: buffer is large enough for size2 bytes.
        let rc = unsafe {
            RegGetValueW(
                root,
                k.as_ptr(),
                v.as_ptr(),
                flags,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size2,
            )
        };
        if rc != ERROR_SUCCESS {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(
            OsString::from_wide(&buf[..len])
                .to_string_lossy()
                .into_owned(),
        )
    }

    /// The launcher's `SHGetKnownFolderPath(FOLDERID_Documents)` wrapper (same call the
    /// standalone gen-ini-check made, and it also frees the buffer on failure).
    pub fn documents_dir() -> Option<PathBuf> {
        crate::paths::known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_Documents)
    }

    /// Full image paths of running processes (those we may query).
    pub fn running_process_images() -> Vec<(String, Option<PathBuf>)> {
        let mut out = Vec::new();
        // SAFETY: standard toolhelp snapshot usage; handles closed below.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                return out;
            }
            let mut e: PROCESSENTRY32W = std::mem::zeroed();
            e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut e) != 0 {
                loop {
                    let len = e
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(e.szExeFile.len());
                    let name = OsString::from_wide(&e.szExeFile[..len])
                        .to_string_lossy()
                        .into_owned();
                    let mut full = None;
                    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, e.th32ProcessID);
                    if !h.is_null() {
                        let mut buf = [0u16; 1024];
                        let mut n = buf.len() as u32;
                        if QueryFullProcessImageNameW(
                            h,
                            PROCESS_NAME_WIN32,
                            buf.as_mut_ptr(),
                            &mut n,
                        ) != 0
                        {
                            full = Some(PathBuf::from(OsString::from_wide(&buf[..n as usize])));
                        }
                        CloseHandle(h);
                    }
                    out.push((name, full));
                    if Process32NextW(snap, &mut e) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
        out
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub fn reg_string(_: Hive, _: View, _: &str, _: &str) -> Option<String> {
        None
    }
    pub fn documents_dir() -> Option<PathBuf> {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Documents"))
    }
    pub fn running_process_images() -> Vec<(String, Option<PathBuf>)> {
        Vec::new()
    }
}

pub use imp::*;
