//! One launcher at a time per data root (LAUNCHER_LIFECYCLE §2.1 step 1; one-launcher S4).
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
//! forward at once. The replacing copy (`--replace-launcher`) never claims the mutex; the
//! launcher it starts waits for the old launcher to exit (`selfupdate::replace`) first.
//!
//! The mutex is owned by the thread that claimed it (the UI thread); [`release`] must be called
//! from that thread. Windows releases it when the process ends in any case.

use crate::{log, paths::AppPaths};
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

/// The mutex name of a data root: `Local\GeneralsOnline.Launcher.<hash>`, the hash being the
/// first 16 bytes of SHA-256 of the lower-cased path (Windows paths ignore case). Stable across
/// launcher versions (no `std` hasher), so an old and a new launcher agree on it.
pub fn instance_name(data_root: &Path) -> String {
    let key = data_root.to_string_lossy().to_lowercase();
    let digest = Sha256::digest(key.as_bytes());
    let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!(r"Local\GeneralsOnline.Launcher.{hex}")
}

/// The data root as the mutex name sees it: canonical, so two spellings of one folder (`C:\X`
/// and `c:\x\`, a junction) share one launcher. Nothing is created: a missing root is its
/// nearest existing folder made canonical plus the missing names, which is the same key the
/// root has once setup creates it.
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

/// The owner's record: process id and creation time (FILETIME ticks), which tells a live owner
/// from an old record whose process id was reused by another program.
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

/// What a start does next.
#[derive(Debug, PartialEq, Eq)]
pub enum Start<G> {
    /// This start owns the data root: it runs.
    First(G),
    /// Another launcher of this data root runs and its window was brought forward.
    Activated,
    /// Another launcher holds the data root and showed no window within the patience.
    Busy,
}

/// The machine side of [`start`]; faked in tests.
pub trait Instances {
    type Guard;
    /// Waits up to `wait` for the mutex; `None` when another process still holds it.
    fn try_claim(&self, wait: Duration) -> io::Result<Option<Self::Guard>>;
    /// The current holder, from its record (`None` while it has not written one).
    fn holder(&self) -> Option<Owner>;
    /// Brings a window of `owner` to the front; `false` when it has none (yet).
    fn activate(&self, owner: Owner) -> bool;
}

/// The single-instance decision: claim the mutex, else bring the holder's window forward,
/// waiting (bounded) for a holder that has no window, which is usually one that is exiting.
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

/// What [`claim`] decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Claim {
    /// This process is the launcher of its data root.
    Owner,
    /// Another launcher runs (its window was brought forward, when it has one): exit.
    Running,
}

/// Claims the data root for this launcher start (see the module docs). A mutex that cannot be
/// created is logged and the launcher runs: one launcher too many is better than none. The
/// record is not written yet: [`record`] writes it once setup was confirmed, and until then a
/// second start only has the mutex, so it waits and then exits without bringing a window forward.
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

/// Writes the owner record once setup was confirmed or the launcher is installed, so a second
/// start can bring this launcher's window forward. Later claims ([`reclaim`]) write it again.
pub fn record() {
    let mut claimed = CLAIMED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(claimed) = claimed.as_mut() {
        claimed.recorded = true;
        if claimed.guard.is_some() {
            sys::write_record(&claimed.record);
        }
    }
}

/// Releases the claim before this launcher hands over to another launcher start (see the module
/// docs). Call it from the thread that claimed. Nothing happens when nothing is claimed.
pub fn release() {
    let mut claimed = CLAIMED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(claimed) = claimed.as_mut()
        && claimed.guard.take().is_some()
    {
        log::info(AREA, "Released the data root for the next launcher");
    }
}

/// Claims again after a hand-off that failed (the started copy did not start), without waiting:
/// when another start took the data root meanwhile, this launcher runs anyway (logged).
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
    use crate::log;
    use std::{
        ffi::OsStr,
        io,
        os::windows::ffi::OsStrExt,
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

    // SAFETY: a mutex handle is a process-wide kernel handle; ownership is checked by Windows
    // (`ReleaseMutex` from another thread fails, which is logged, and the process end frees it).
    unsafe impl Send for Guard {}

    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: the handle came from `CreateMutexW` and is closed exactly once.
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

    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain(Some(0)).collect()
    }

    fn created(process: HANDLE) -> Option<u64> {
        let mut times = [FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        }; 4];
        let [creation, exit, kernel, user] = &mut times;
        // SAFETY: the four out pointers are valid FILETIMEs for the duration of the call.
        let ok = unsafe { GetProcessTimes(process, creation, exit, kernel, user) } != 0;
        ok.then(|| (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
    }

    /// The creation time of `pid`; `None` when it is gone or cannot be opened.
    fn created_of(pid: u32) -> Option<u64> {
        // SAFETY: a null handle is checked; an opened one is closed after the query.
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

    /// Writes this process's record next to its data (a failure is logged: the second start then
    /// only waits instead of bringing the window forward).
    pub fn write_record(record: &Path) {
        // SAFETY: the pseudo handle of the current process needs no closing.
        let created = created(unsafe { GetCurrentProcess() }).unwrap_or(0);
        let owner = Owner {
            pid: std::process::id(),
            created,
        };
        if let Err(error) = crate::fsutil::atomic_write(record, owner.format().as_bytes()) {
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
        // SAFETY: `data` is the `Search` passed to `EnumWindows` below, alive during the call.
        let search = unsafe { &mut *(data as *mut Search) };
        let mut pid = 0;
        // SAFETY: `window` comes from `EnumWindows`; `pid` is a valid out pointer.
        unsafe {
            GetWindowThreadProcessId(window, &mut pid);
            // A visible top-level window of the holder that no other window owns: the launcher
            // window (or a message box it shows).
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
            let name = wide(OsStr::new(&self.name));
            // SAFETY: `name` is NUL-terminated and outlives the call; the handle is owned by the
            // returned guard or closed here.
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
