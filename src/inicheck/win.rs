//! Small Windows API wrappers the INI check engine needs (registry, Documents, processes).

use crate::registry;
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

/// The launcher's registry view for an INI check view. `KEY_WOW64_32KEY` / `KEY_WOW64_64KEY`
/// (through `registry::read_string`) work on Windows 7, unlike the `RRF_SUBKEY_WOW64*` flags of
/// `RegGetValueW`, which need Windows 10.
pub fn registry_view(view: View) -> registry::View {
    match view {
        View::Bits32 => registry::View::Registry32,
        View::Bits64 => registry::View::Registry64,
    }
}

/// A `REG_SZ` / `REG_EXPAND_SZ` value (not expanded) from `hive` in `view`; `None` on any failure.
pub fn reg_string(hive: Hive, view: View, key: &str, value: &str) -> Option<String> {
    let hive = match hive {
        Hive::CurrentUser => registry::Hive::CurrentUser,
        Hive::LocalMachine => registry::Hive::LocalMachine,
    };
    registry::read_string(hive, registry_view(view), key, value)
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };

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
    pub fn documents_dir() -> Option<PathBuf> {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Documents"))
    }
    pub fn running_process_images() -> Vec<(String, Option<PathBuf>)> {
        Vec::new()
    }
}

pub use imp::*;

#[cfg(test)]
mod tests {
    use super::*;

    /// L15 follow-up: the INI check reads the registry through `registry::read_string` with the
    /// launcher's 32/64-bit views (Windows 7), giving the same values as the launcher.
    #[test]
    fn reg_string_reads_through_the_launcher_registry_views() {
        assert_eq!(registry_view(View::Bits32), registry::View::Registry32);
        assert_eq!(registry_view(View::Bits64), registry::View::Registry64);
        let key = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        for (view, launcher) in [
            (View::Bits32, registry::View::Registry32),
            (View::Bits64, registry::View::Registry64),
        ] {
            let read = reg_string(Hive::LocalMachine, view, key, "ProductName");
            assert_eq!(
                read,
                registry::read_string(registry::Hive::LocalMachine, launcher, key, "ProductName")
            );
            #[cfg(windows)]
            assert!(read.is_some_and(|name| name.starts_with("Windows")));
        }
        assert_eq!(
            reg_string(
                Hive::CurrentUser,
                View::Bits32,
                r"Software\No Such Key",
                "X"
            ),
            None
        );
    }
}
