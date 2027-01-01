//! A named mutex, and a record of the owner's process by which a later start finds its window.

use crate::platform::{
    fsutil::to_wide,
    log,
    single_instance::{Held, Instances, Owner},
};
use std::{io, path::PathBuf, time::Duration};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, FILETIME, HANDLE, HWND, LPARAM, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    System::Threading::{
        CreateMutexW, GetCurrentProcess, GetProcessTimes, OpenProcess,
        PROCESS_QUERY_LIMITED_INFORMATION, ReleaseMutex, WaitForSingleObject,
    },
    UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongW,
        GetWindowThreadProcessId, IsIconic, IsWindowVisible, SW_RESTORE, SetForegroundWindow,
        ShowWindow, WS_EX_TOOLWINDOW,
    },
};

/// The owned mutex: released and closed on drop.
struct Guard(HANDLE);

// SAFETY: A mutex handle is process-wide, and Windows checks ownership, so `ReleaseMutex` from another thread fails and is logged.
unsafe impl Send for Guard {}

impl Held for Guard {}

impl Drop for Guard {
    fn drop(&mut self) {
        // SAFETY: The handle came from `CreateMutexW` and is closed exactly once.
        unsafe {
            if ReleaseMutex(self.0) == 0 {
                log::warning(
                    "Single instance",
                    &format!(
                        "Could not release the mutex: {}",
                        io::Error::last_os_error()
                    ),
                );
            }
            CloseHandle(self.0);
        }
    }
}

pub struct NamedMutexInstances {
    pub name: String,
    pub record: PathBuf,
}

fn created(process: HANDLE) -> Option<u64> {
    let mut times = [FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    }; 4];
    let [creation, exit, kernel, user] = &mut times;
    // SAFETY: The four out pointers are valid FILETIMEs for the duration of the call.
    let ok = unsafe { GetProcessTimes(process, creation, exit, kernel, user) } != 0;
    ok.then(|| (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
}

/// The creation time of `pid`, or `None` when it is gone or cannot be opened.
fn created_of(pid: u32) -> Option<u64> {
    // SAFETY: A null handle is checked, and an opened one is closed after the query.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let time = created(process);
        CloseHandle(process);
        time
    }
}

struct Search {
    pid: u32,
    found: HWND,
}

unsafe extern "system" fn visit(window: HWND, data: LPARAM) -> windows_sys::core::BOOL {
    // SAFETY: `data` is the `Search` passed to `EnumWindows`, which is alive during the call.
    let search = unsafe { &mut *(data as *mut Search) };
    let mut pid = 0;
    // SAFETY: `window` comes from `EnumWindows`, and `pid` is a valid out pointer.
    unsafe {
        GetWindowThreadProcessId(window, &mut pid);
        // A visible top-level window of the holder that no other window owns is the launcher window or a message box it shows.
        // Tool windows are left out: winit keeps a hidden helper window that passes the other checks.
        if pid == search.pid
            && IsWindowVisible(window) != 0
            && GetWindow(window, GW_OWNER).is_null()
            && GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW == 0
        {
            search.found = window;
            return 0;
        }
    }
    1
}

impl Instances for NamedMutexInstances {
    type Guard = Box<dyn Held>;

    fn try_claim(&self, wait: Duration) -> io::Result<Option<Box<dyn Held>>> {
        let name = to_wide(&self.name);
        // SAFETY: `name` is NUL-terminated and outlives the call, and the handle is owned by the returned guard or closed here.
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let millis = u32::try_from(wait.as_millis()).unwrap_or(u32::MAX);
            match WaitForSingleObject(handle, millis) {
                // An abandoned mutex (the holder ended without releasing) is owned now too.
                WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Some(Box::new(Guard(handle)))),
                WAIT_TIMEOUT => {
                    CloseHandle(handle);
                    Ok(None)
                }
                _ => {
                    let error = io::Error::last_os_error();
                    CloseHandle(handle);
                    Err(error)
                }
            }
        }
    }

    /// A failure is logged, since the second start then only waits.
    fn write_record(&self) {
        // SAFETY: The pseudo handle of the current process needs no closing.
        let created = created(unsafe { GetCurrentProcess() }).unwrap_or(0);
        let owner = Owner {
            pid: std::process::id(),
            created,
        };
        if let Err(error) =
            crate::platform::fsutil::atomic_write(&self.record, owner.format().as_bytes())
        {
            log::warning(
                "Single instance",
                &format!("Could not write {}: {error}", self.record.display()),
            );
        }
    }

    fn holder(&self) -> Option<Owner> {
        let text = std::fs::read_to_string(&self.record).ok()?;
        let owner = Owner::parse(&text)?;
        // A record whose process is gone, or whose id now names another process, is old.
        (owner.pid != std::process::id() && created_of(owner.pid) == Some(owner.created))
            .then_some(owner)
    }

    fn activate(&self, owner: Owner) -> bool {
        let mut search = Search {
            pid: owner.pid,
            found: std::ptr::null_mut(),
        };
        // SAFETY: `search` outlives `EnumWindows`, which calls `visit` synchronously.
        unsafe {
            EnumWindows(Some(visit), &mut search as *mut Search as LPARAM);
            if search.found.is_null() {
                return false;
            }
            AllowSetForegroundWindow(owner.pid);
            if IsIconic(search.found) != 0 {
                ShowWindow(search.found, SW_RESTORE);
            }
            SetForegroundWindow(search.found);
        }
        true
    }
}
