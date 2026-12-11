//! The Win32 side: Toolhelp snapshots, window enumeration, waiting and terminating.

use super::{
    names::GameProcess,
    spawn::GameChild,
    table::{ProcessTable, RunningImage},
};
use std::{io, path::PathBuf, time::Duration};

pub struct SystemProcessTable;

impl ProcessTable for SystemProcessTable {
    #[cfg(windows)]
    fn processes(&self) -> io::Result<Vec<GameProcess>> {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
            System::Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
        };
        let mut out = Vec::new();
        // SAFETY: the snapshot handle is checked and closed, and `entry` is a plain-old-data struct
        // whose `dwSize` is set before use, as the API requires.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(snapshot, &mut entry) != 0;
            while more {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let file = String::from_utf16_lossy(&entry.szExeFile[..len]);
                let name = match file.rsplit_once('.') {
                    Some((stem, ext)) if ext.eq_ignore_ascii_case("exe") => stem.to_owned(),
                    _ => file,
                };
                out.push(GameProcess {
                    name,
                    pid: entry.th32ProcessID,
                });
                more = Process32NextW(snapshot, &mut entry) != 0;
            }
            CloseHandle(snapshot);
        }
        Ok(out)
    }

    #[cfg(not(windows))]
    fn processes(&self) -> io::Result<Vec<GameProcess>> {
        Ok(Vec::new())
    }

    #[cfg(windows)]
    fn watch(&self, pid: u32) -> Option<Box<dyn GameChild>> {
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: a null handle is rejected; a non-null one is owned by `WatchedProcess`.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        (!handle.is_null()).then(|| Box::new(WatchedProcess(handle)) as Box<dyn GameChild>)
    }

    #[cfg(windows)]
    fn visible_window_pids(&self) -> io::Result<Vec<u32>> {
        use windows_sys::{
            Win32::{
                Foundation::{HWND, LPARAM},
                UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible},
            },
            core::BOOL,
        };
        unsafe extern "system" fn visit(window: HWND, data: LPARAM) -> BOOL {
            // SAFETY: `data` is the `Vec` below, alive for the whole `EnumWindows` call.
            let pids = unsafe { &mut *(data as *mut Vec<u32>) };
            let mut pid = 0;
            // SAFETY: `window` comes from `EnumWindows`, and `pid` is a valid out pointer.
            unsafe {
                if IsWindowVisible(window) != 0 && GetWindowThreadProcessId(window, &mut pid) != 0 {
                    pids.push(pid);
                }
            }
            1
        }
        let mut pids: Vec<u32> = Vec::new();
        // SAFETY: the callback only touches `pids` through the pointer passed here.
        let ok = unsafe { EnumWindows(Some(visit), &mut pids as *mut Vec<u32> as LPARAM) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(pids)
    }
}

/// An open process handle, closed on drop.
#[cfg(windows)]
struct WatchedProcess(windows_sys::Win32::Foundation::HANDLE);

// SAFETY: a process handle may be used and closed from any thread.
#[cfg(windows)]
unsafe impl Send for WatchedProcess {}

#[cfg(windows)]
impl GameChild for WatchedProcess {
    fn has_exited(&mut self) -> bool {
        self.exit_code().is_some()
    }

    /// `None` while the process runs (STILL_ACTIVE) or when the code cannot be read.
    fn exit_code(&mut self) -> Option<i32> {
        const STILL_ACTIVE: u32 = 259;
        let mut code = 0u32;
        // SAFETY: the handle is open for the lifetime of `self`.
        let ok =
            unsafe { windows_sys::Win32::System::Threading::GetExitCodeProcess(self.0, &mut code) };
        (ok != 0 && code != STILL_ACTIVE).then_some(code as i32)
    }
}

#[cfg(windows)]
impl Drop for WatchedProcess {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by `watch` and is closed exactly once.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

/// Every running process with its image path where it can be read (Toolhelp snapshot, then
/// `QueryFullProcessImageNameW` with `PROCESS_QUERY_LIMITED_INFORMATION`, Windows Vista and later).
#[cfg(windows)]
pub fn running_images() -> io::Result<Vec<RunningImage>> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
        },
    };
    let mut out = Vec::new();
    // SAFETY: the snapshot and process handles are checked and closed, and `entry` is a plain-old-data
    // struct whose `dwSize` is set before use. The `buffer` outlives the call that fills it, and `len`
    // holds its capacity on entry and the written length on success.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let file_name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            let mut path = None;
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.th32ProcessID);
            if !process.is_null() {
                let mut buffer = [0u16; 1024];
                let mut written = buffer.len() as u32;
                if QueryFullProcessImageNameW(
                    process,
                    PROCESS_NAME_WIN32,
                    buffer.as_mut_ptr(),
                    &mut written,
                ) != 0
                {
                    path = Some(PathBuf::from(OsString::from_wide(
                        &buffer[..written as usize],
                    )));
                }
                CloseHandle(process);
            }
            out.push(RunningImage {
                pid: entry.th32ProcessID,
                file_name,
                path,
            });
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    Ok(out)
}

#[cfg(not(windows))]
pub fn running_images() -> io::Result<Vec<RunningImage>> {
    Ok(Vec::new())
}

/// A process that is already gone is not an error.
#[cfg(windows)]
pub fn wait_for_exit(pid: u32, timeout: Duration) -> io::Result<()> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    // SAFETY: the handle is checked before use and closed exactly once.
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if process.is_null() {
            let error = io::Error::last_os_error();
            // ERROR_INVALID_PARAMETER: no such process (it already exited).
            return if error.raw_os_error() == Some(87) {
                Ok(())
            } else {
                Err(error)
            };
        }
        let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        let result = if WaitForSingleObject(process, millis) == WAIT_OBJECT_0 {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("process {pid} did not exit"),
            ))
        };
        CloseHandle(process);
        result
    }
}

#[cfg(not(windows))]
pub fn wait_for_exit(_pid: u32, _timeout: Duration) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "waiting for a process is only implemented on Windows",
    ))
}

/// Ends the process with `TerminateProcess` and waits up to `timeout` for it to be gone.
/// A process that is already gone is not an error.
#[cfg(windows)]
pub fn terminate(pid: u32, timeout: Duration) -> io::Result<()> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess,
            WaitForSingleObject,
        },
    };
    // SAFETY: the handle is checked before use and closed exactly once.
    unsafe {
        let process = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
        if process.is_null() {
            let error = io::Error::last_os_error();
            // ERROR_INVALID_PARAMETER: no such process (it already exited).
            return if error.raw_os_error() == Some(87) {
                Ok(())
            } else {
                Err(error)
            };
        }
        let result = if TerminateProcess(process, 1) == 0 {
            Err(io::Error::last_os_error())
        } else {
            let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
            if WaitForSingleObject(process, millis) == WAIT_OBJECT_0 {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("process {pid} did not exit"),
                ))
            }
        };
        CloseHandle(process);
        result
    }
}

#[cfg(not(windows))]
pub fn terminate(_pid: u32, _timeout: Duration) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Processes can only be ended on Windows",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn running_images_include_this_process_with_its_path() {
        let own = running_images()
            .unwrap()
            .into_iter()
            .find(|image| image.pid == std::process::id())
            .unwrap();
        assert_eq!(
            own.path.unwrap().canonicalize().unwrap(),
            std::env::current_exe().unwrap().canonicalize().unwrap()
        );
    }

    #[cfg(windows)]
    #[test]
    fn system_table_lists_this_test_process() {
        let me = std::process::id();
        let all = SystemProcessTable.processes().unwrap();
        assert!(all.iter().any(|p| p.pid == me));
    }
}
