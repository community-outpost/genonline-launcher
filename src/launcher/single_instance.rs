//! One launcher at a time per data root.
//!
//! A normal launcher start (never the helper, `--replace-launcher` or `--uninstall`) claims a
//! named mutex derived from its data root ([`instance_name`]). The owner records its process id
//! and creation time in `<data root>\launcher-instance.txt` ([`AppPaths::instance_record`]), so a
//! second start knows whose window to bring forward. A second start that finds the mutex held
//! brings that launcher's window to the front and exits.
//!
//! **Hand-offs.** A launcher that starts another normal launcher start (an outside copy starting
//! the installed one, setup's "Open Generals Online", the software-renderer restart) calls
//! [`release`] right before it starts that copy, so the started copy finds the mutex free. As a
//! second safety net, a start that finds the mutex held waits (bounded, [`PATIENCE`] attempts of
//! [`STEP`], 10 s in all) while the holder has no window: an owner that is exiting (it never
//! opened a window, or it closes it) frees the mutex within that time and the waiting start
//! becomes the owner instead of being turned away. A holder that shows a window gets it brought
//! forward at once. The replacing copy (`--replace-launcher`) never claims the mutex, and the
//! launcher it starts waits for the old launcher to exit (`selfupdate::replace`) first.
//!
//! The mutex is owned by the thread that claimed it (the UI thread), and [`release`] must be called
//! from that thread. Windows releases it when the process ends in any case.

use crate::{game::paths::AppPaths, platform::log};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

const AREA: &str = "Single instance";
/// One wait on the mutex while looking for the holder's window.
pub const STEP: Duration = Duration::from_millis(200);
/// How many [`STEP`]s a start waits for a holder without a window (10 s).
pub const PATIENCE: u32 = 50;

/// The name hashes the lower-cased path with SHA-256 and not `std`'s hasher, so old and new launchers agree on it.
pub fn instance_name(data_root: &Path) -> String {
    let key = data_root.to_string_lossy().to_lowercase();
    let digest = Sha256::digest(key.as_bytes());
    let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!(r"Local\GeneralsOnline.Launcher.{hex}")
}

/// Canonicalizes the data root without creating it, so a missing root has the key it will have once created.
pub fn data_root_key(paths: &AppPaths) -> PathBuf {
    canonical_without_creating(paths.local_root())
}

fn canonical_without_creating(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut existing = path;
    loop {
        if let Ok(canonical) = fs::canonicalize(existing) {
            return missing
                .iter()
                .rev()
                .fold(canonical, |path, name| path.join(name));
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name);
                existing = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// The owner's record, whose creation time tells a live owner from an old record with a reused process id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner {
    pub pid: u32,
    pub created: u64,
}

impl Owner {
    pub fn format(&self) -> String {
        format!("{} {}", self.pid, self.created)
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split_whitespace();
        let pid = parts.next()?.parse().ok().filter(|pid| *pid != 0)?;
        let created = parts.next()?.parse().ok()?;
        parts.next().is_none().then_some(Self { pid, created })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Start<G> {
    First(G),
    /// Another launcher of this data root runs and its window was brought forward.
    Activated,
    /// Another launcher holds the data root and showed no window within the patience.
    Busy,
}

/// The machine side of [`start`], which tests fake.
pub trait Instances {
    type Guard;
    /// Waits up to `wait` for the mutex, and returns `None` when another process still holds it.
    fn try_claim(&self, wait: Duration) -> io::Result<Option<Self::Guard>>;
    /// The current holder, from its record (`None` while it has not written one).
    fn holder(&self) -> Option<Owner>;
    /// Brings a window of `owner` to the front, and returns `false` when it has none (yet).
    fn activate(&self, owner: Owner) -> bool;
}

/// Claims the mutex, or else brings the holder's window forward, and waits for a window-less holder, which is usually one that is exiting.
pub fn start<I: Instances>(system: &I, patience: u32) -> io::Result<Start<I::Guard>> {
    if let Some(guard) = system.try_claim(Duration::ZERO)? {
        return Ok(Start::First(guard));
    }
    for _ in 0..patience {
        if let Some(owner) = system.holder()
            && system.activate(owner)
        {
            return Ok(Start::Activated);
        }
        if let Some(guard) = system.try_claim(STEP)? {
            return Ok(Start::First(guard));
        }
    }
    Ok(Start::Busy)
}

/// The claimed mutex of this process, kept until [`release`] or the process ends.
static CLAIMED: Mutex<Option<Claimed>> = Mutex::new(None);

struct Claimed {
    name: String,
    record: PathBuf,
    guard: Option<sys::Guard>,
    /// The record may be written: setup was confirmed ([`record`]).
    recorded: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Claim {
    Owner,
    /// Another launcher runs, so this start exits.
    Running,
}

/// Claims the data root, and a mutex that cannot be created is logged, since one launcher too many is better than none.
/// The record is written later by [`record`], so until then a second start waits and exits without a window.
pub fn claim(paths: &AppPaths) -> Claim {
    let name = instance_name(&data_root_key(paths));
    let record = paths.instance_record();
    let system = sys::System {
        name: name.clone(),
        record: record.clone(),
    };
    match start(&system, PATIENCE) {
        Ok(Start::First(guard)) => {
            *CLAIMED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Claimed {
                name,
                record,
                guard: Some(guard),
                recorded: false,
            });
            Claim::Owner
        }
        Ok(Start::Activated) => {
            log::info(
                AREA,
                "Another launcher runs for this data root: brought it to the front",
            );
            Claim::Running
        }
        Ok(Start::Busy) => {
            log::warning(
                AREA,
                "Another launcher holds this data root and shows no window; not starting a second one",
            );
            Claim::Running
        }
        Err(error) => {
            log::error(AREA, "Could not create the single-instance mutex", &error);
            Claim::Owner
        }
    }
}

/// Writes the owner record once setup was confirmed, so a second start can bring this launcher's window forward.
pub fn record() {
    let mut claimed = CLAIMED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(claimed) = claimed.as_mut() {
        claimed.recorded = true;
        if claimed.guard.is_some() {
            sys::write_record(&claimed.record);
        }
    }
}

/// Releases the claim before a hand-over, and it must be called from the thread that claimed (see the module docs).
pub fn release() {
    let mut claimed = CLAIMED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(claimed) = claimed.as_mut()
        && claimed.guard.take().is_some()
    {
        log::info(AREA, "Released the data root for the next launcher");
    }
}

/// Claims again without waiting after a failed hand-off, and when another start took the data root, this launcher runs anyway.
pub fn reclaim() {
    let mut claimed = CLAIMED.lock().unwrap_or_else(|e| e.into_inner());
    let Some(claimed) = claimed.as_mut() else {
        return;
    };
    if claimed.guard.is_some() {
        return;
    }
    let system = sys::System {
        name: claimed.name.clone(),
        record: claimed.record.clone(),
    };
    match system.try_claim(Duration::ZERO) {
        Ok(Some(guard)) => {
            if claimed.recorded {
                sys::write_record(&claimed.record);
            }
            claimed.guard = Some(guard);
        }
        Ok(None) => log::warning(AREA, "Another launcher took the data root meanwhile"),
        Err(error) => log::error(AREA, "Could not claim the data root again", &error),
    }
}

#[cfg(windows)]
mod sys {
    use super::{Instances, Owner};
    use crate::platform::{fsutil::to_wide, log};
    use std::{
        io,
        path::{Path, PathBuf},
        time::Duration,
    };
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, FILETIME, HANDLE, HWND, LPARAM, WAIT_ABANDONED, WAIT_OBJECT_0,
            WAIT_TIMEOUT,
        },
        System::Threading::{
            CreateMutexW, GetCurrentProcess, GetProcessTimes, OpenProcess,
            PROCESS_QUERY_LIMITED_INFORMATION, ReleaseMutex, WaitForSingleObject,
        },
        UI::WindowsAndMessaging::{
            AllowSetForegroundWindow, EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId,
            IsIconic, IsWindowVisible, SW_RESTORE, SetForegroundWindow, ShowWindow,
        },
    };

    /// The owned mutex: released and closed on drop.
    pub struct Guard(HANDLE);

    // SAFETY: A mutex handle is process-wide, and Windows checks ownership, so `ReleaseMutex` from another thread fails and is logged.
    unsafe impl Send for Guard {}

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

    pub struct System {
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

    /// Writes this process's record, and a failure is logged, since the second start then only waits.
    pub fn write_record(record: &Path) {
        // SAFETY: The pseudo handle of the current process needs no closing.
        let created = created(unsafe { GetCurrentProcess() }).unwrap_or(0);
        let owner = Owner {
            pid: std::process::id(),
            created,
        };
        if let Err(error) = crate::platform::fsutil::atomic_write(record, owner.format().as_bytes())
        {
            log::warning(
                "Single instance",
                &format!("Could not write {}: {error}", record.display()),
            );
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
            if pid == search.pid
                && IsWindowVisible(window) != 0
                && GetWindow(window, GW_OWNER).is_null()
            {
                search.found = window;
                return 0;
            }
        }
        1
    }

    impl Instances for System {
        type Guard = Guard;

        fn try_claim(&self, wait: Duration) -> io::Result<Option<Guard>> {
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
                    WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Some(Guard(handle))),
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
}

#[cfg(not(windows))]
mod sys {
    use super::{Instances, Owner};
    use std::{
        io,
        path::{Path, PathBuf},
        time::Duration,
    };

    /// No single-instance check off Windows (the launcher only ships for Windows).
    pub struct Guard;

    pub struct System {
        pub name: String,
        pub record: PathBuf,
    }

    pub fn write_record(_record: &Path) {}

    impl Instances for System {
        type Guard = Guard;
        fn try_claim(&self, _wait: Duration) -> io::Result<Option<Guard>> {
            let _ = (&self.name, &self.record);
            Ok(Some(Guard))
        }
        fn holder(&self) -> Option<Owner> {
            None
        }
        fn activate(&self, _owner: Owner) -> bool {
            false
        }
    }
}

/// The real mutex, for tests that check it excludes a second owner.
#[cfg(windows)]
pub fn try_claim_named(name: &str, wait: Duration) -> io::Result<Option<impl Drop + Send>> {
    let system = sys::System {
        name: name.to_owned(),
        record: PathBuf::new(),
    };
    system.try_claim(wait)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_root_has_its_later_key_and_is_not_created() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("LocalAppData").join("genonline");
        let before = canonical_without_creating(&root);
        assert!(!root.parent().unwrap().exists(), "nothing is created");
        fs::create_dir_all(&root).unwrap();
        assert_eq!(before, fs::canonicalize(&root).unwrap());
    }
}
