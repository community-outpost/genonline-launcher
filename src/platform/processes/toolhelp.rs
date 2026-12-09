//! Processes through Win32: a Toolhelp snapshot lists them, window enumeration finds the visible
//! ones, and a process handle waits for one or ends it with `TerminateProcess`.

use crate::platform::processes::{Processes, RunningImage, WatchedProcess};
use std::{ffi::OsString, io, os::windows::ffi::OsStringExt, path::PathBuf, time::Duration};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
            QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
        },
    },
};

/// `ERROR_INVALID_PARAMETER` from `OpenProcess`: no such process, it already exited.
const NO_SUCH_PROCESS: i32 = 87;

pub struct ToolhelpProcesses;

impl Processes for ToolhelpProcesses {
    fn running_images(&self) -> io::Result<Vec<RunningImage>> {
        snapshot(image_path)
    }

    /// A Toolhelp snapshot takes milliseconds (about 20 ms with 900 processes), while opening
    /// every process for its path takes much longer.
    fn running(&self) -> io::Result<Vec<RunningImage>> {
        snapshot(|_| None)
    }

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

    fn wait_for_exit(&self, pid: u32, timeout: Duration) -> io::Result<()> {
        let Some(process) = Process::open(pid, PROCESS_SYNCHRONIZE)? else {
            return Ok(());
        };
        process.wait(pid, timeout)
    }

    fn terminate(&self, pid: u32, timeout: Duration) -> io::Result<()> {
        let Some(process) = Process::open(pid, PROCESS_TERMINATE | PROCESS_SYNCHRONIZE)? else {
            return Ok(());
        };
        // SAFETY: the handle is open with `PROCESS_TERMINATE`.
        if unsafe { TerminateProcess(process.0, 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        process.wait(pid, timeout)
    }

    fn watch(&self, pid: u32) -> Option<Box<dyn WatchedProcess>> {
        let process = Process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()??;
        Some(Box::new(process))
    }
}

impl WatchedProcess for Process {
    /// `None` while the process runs (`STILL_ACTIVE`) or when the code cannot be read.
    fn exit_code(&mut self) -> Option<i32> {
        const STILL_ACTIVE: u32 = 259;
        let mut code = 0u32;
        // SAFETY: the handle is open with `PROCESS_QUERY_LIMITED_INFORMATION` for the lifetime of
        // `self`.
        let ok = unsafe { GetExitCodeProcess(self.0, &mut code) };
        (ok != 0 && code != STILL_ACTIVE).then_some(code as i32)
    }
}

/// Every process of a Toolhelp snapshot, with the path `path_of` reads for its id.
fn snapshot(path_of: impl Fn(u32) -> Option<PathBuf>) -> io::Result<Vec<RunningImage>> {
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
            out.push(RunningImage {
                pid: entry.th32ProcessID,
                file_name: String::from_utf16_lossy(&entry.szExeFile[..len]),
                path: path_of(entry.th32ProcessID),
            });
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    Ok(out)
}

/// The full path of the image of `pid`: `QueryFullProcessImageNameW` with
/// `PROCESS_QUERY_LIMITED_INFORMATION`, Windows Vista and later.
fn image_path(pid: u32) -> Option<PathBuf> {
    let process = Process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()??;
    let mut buffer = [0u16; 1024];
    let mut written = buffer.len() as u32;
    // SAFETY: the `buffer` outlives the call that fills it, and `written` holds its capacity on
    // entry and the written length on success.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            process.0,
            PROCESS_NAME_WIN32,
            buffer.as_mut_ptr(),
            &mut written,
        )
    };
    (ok != 0).then(|| PathBuf::from(OsString::from_wide(&buffer[..written as usize])))
}

/// An open process handle, closed exactly once.
struct Process(HANDLE);

// SAFETY: a process handle may be used and closed from any thread.
unsafe impl Send for Process {}

impl Process {
    /// `None` when the process is already gone.
    fn open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> io::Result<Option<Self>> {
        // SAFETY: a plain call whose result is checked for null.
        let handle = unsafe { OpenProcess(access, 0, pid) };
        if !handle.is_null() {
            return Ok(Some(Self(handle)));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(NO_SUCH_PROCESS) {
            return Ok(None);
        }
        Err(error)
    }

    /// Waits up to `timeout`, where a timeout too long for the API waits for ever.
    fn wait(&self, pid: u32, timeout: Duration) -> io::Result<()> {
        let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: the handle is open with `PROCESS_SYNCHRONIZE`.
        if unsafe { WaitForSingleObject(self.0, millis) } == WAIT_OBJECT_0 {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("process {pid} did not exit"),
        ))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: the handle came from `OpenProcess` and is closed only here.
        unsafe { CloseHandle(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_images_include_this_process_with_its_path() {
        let own = ToolhelpProcesses
            .running_images()
            .unwrap()
            .into_iter()
            .find(|image| image.pid == std::process::id())
            .unwrap();
        assert_eq!(
            own.path.unwrap().canonicalize().unwrap(),
            std::env::current_exe().unwrap().canonicalize().unwrap()
        );
    }

    #[test]
    fn the_process_list_has_this_test_process() {
        let me = std::process::id();
        let all = ToolhelpProcesses.running().unwrap();
        assert!(all.iter().any(|process| process.pid == me));
    }
}
