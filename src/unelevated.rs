//! Starting the launcher again after an elevated helper finished, without the helper's token.
//!
//! A plain spawn from the elevated helper would run the launcher (and the game it starts later)
//! elevated; with over-the-shoulder elevation even as another account, with that account's
//! profile and `%LOCALAPPDATA%`. So the relaunch borrows the token of the interactive desktop
//! shell (the logged-on user), the pattern Aaron Margosis described for "de-elevating":
//! `GetShellWindow` -> owner process -> `OpenProcessToken(TOKEN_DUPLICATE)` -> `DuplicateTokenEx`
//! (primary) -> `CreateEnvironmentBlock` -> `CreateProcessWithTokenW`.
//!
//! Decision rules (`launch_unelevated`), identical for every platform:
//! - not elevated: a plain spawn, nothing to drop;
//! - elevated and the shell user's token is available: start with that token;
//! - elevated and any step fails (no shell window because Explorer is not running, no
//!   privilege, ...): do NOT fall back to an elevated start. The failure is logged and returned;
//!   the user starts the launcher themselves.
//!
//! The Windows calls sit behind [`Platform`] so that the rules are tested with a fake; only the
//! plain path and the non-process steps of the token path can run in tests (no test elevates).

use crate::{log, updater::helper::quote_argument};
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
};

const AREA: &str = "Relaunch";

/// What to start. Arguments travel on the command line, which survives the token switch (the
/// shell user's environment block replaces the helper's, so nothing may depend on variables).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub working_dir: Option<PathBuf>,
}

/// How the process was started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Launched {
    /// The current token (this process is not elevated).
    Plain,
    /// The token of the interactive shell user.
    AsShellUser,
}

/// Why the shell user's token could not be used.
#[derive(Debug)]
pub enum ShellError {
    /// No shell window: Explorer is not running (or this is not a desktop session).
    NoShell,
    /// A Win32 step failed.
    Step {
        step: &'static str,
        error: io::Error,
    },
}

impl std::fmt::Display for ShellError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoShell => f.write_str("there is no desktop shell (Explorer is not running)"),
            Self::Step { step, error } => write!(f, "{step} failed: {error}"),
        }
    }
}

/// The machine side of the relaunch; faked in tests.
pub trait Platform {
    /// Whether this process runs with an elevated token. When that cannot be determined the
    /// answer is `true`, so an unknown state never relaunches with the helper's token.
    fn is_elevated(&self) -> bool;
    /// Starts the program with the current token.
    fn spawn_plain(&self, request: &Request) -> io::Result<()>;
    /// Starts the program with the token and environment of the interactive shell user.
    fn spawn_as_shell_user(&self, request: &Request) -> Result<(), ShellError>;
    fn warn(&self, message: &str);
}

/// Starts `request` as the normal interactive user; never as the elevated helper.
pub fn launch_unelevated(platform: &dyn Platform, request: &Request) -> io::Result<Launched> {
    if !platform.is_elevated() {
        platform.spawn_plain(request)?;
        return Ok(Launched::Plain);
    }
    match platform.spawn_as_shell_user(request) {
        Ok(()) => Ok(Launched::AsShellUser),
        Err(error) => {
            let message = format!(
                "Could not start the launcher as the signed-in user ({error}); it is not \
                 started elevated, start it yourself"
            );
            platform.warn(&message);
            Err(io::Error::other(message))
        }
    }
}

/// The real machine.
pub struct SystemPlatform;

impl Platform for SystemPlatform {
    fn is_elevated(&self) -> bool {
        sys::is_elevated()
    }

    fn spawn_plain(&self, request: &Request) -> io::Result<()> {
        let mut command = std::process::Command::new(&request.program);
        command.args(&request.args);
        if let Some(dir) = working_dir_or_parent(request) {
            command.current_dir(dir);
        }
        command.spawn().map(drop)
    }

    fn spawn_as_shell_user(&self, request: &Request) -> Result<(), ShellError> {
        sys::spawn_as_shell_user(request)
    }

    fn warn(&self, message: &str) {
        log::warning(AREA, message);
    }
}

/// The command line `CreateProcessWithTokenW` receives: the quoted program, then the arguments.
pub fn command_line(request: &Request) -> String {
    let mut line = quote_argument(request.program.as_os_str());
    for arg in &request.args {
        line.push(' ');
        line.push_str(&quote_argument(arg));
    }
    line
}

fn working_dir_or_parent(request: &Request) -> Option<&Path> {
    request
        .working_dir
        .as_deref()
        .or_else(|| request.program.parent())
        .filter(|dir| !dir.as_os_str().is_empty())
}

#[cfg(windows)]
mod sys {
    use super::{Request, ShellError, command_line};
    use std::{
        io,
        os::windows::{
            ffi::OsStrExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::HANDLE,
        Security::{
            DuplicateTokenEx, GetTokenInformation, SecurityImpersonation, TOKEN_ADJUST_DEFAULT,
            TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_ELEVATION,
            TOKEN_QUERY, TokenElevation, TokenPrimary,
        },
        System::{
            Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock},
            Threading::{
                CREATE_UNICODE_ENVIRONMENT, CreateProcessWithTokenW, GetCurrentProcess,
                OpenProcess, OpenProcessToken, PROCESS_INFORMATION,
                PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
            },
        },
        UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId},
    };

    fn last_error(step: &'static str) -> ShellError {
        ShellError::Step {
            step,
            error: io::Error::last_os_error(),
        }
    }

    /// Takes ownership of a handle returned by Win32; `None` for null. Dropping closes it.
    fn own(handle: HANDLE) -> Option<OwnedHandle> {
        // SAFETY: the handle was just returned by the API and has no other owner.
        (!handle.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    fn raw(handle: &OwnedHandle) -> HANDLE {
        handle.as_raw_handle()
    }

    /// `TokenElevation` of this process; unknown counts as elevated.
    pub fn is_elevated() -> bool {
        let mut token: HANDLE = ptr::null_mut();
        // SAFETY: the out pointers refer to locals; the token is owned (and closed) below.
        unsafe {
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return true;
            }
            let Some(token) = own(token) else {
                return true;
            };
            let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
            let mut returned = 0u32;
            let ok = GetTokenInformation(
                raw(&token),
                TokenElevation,
                ptr::from_mut(&mut elevation).cast(),
                u32::try_from(std::mem::size_of::<TOKEN_ELEVATION>()).unwrap_or(0),
                &mut returned,
            );
            ok == 0 || elevation.TokenIsElevated != 0
        }
    }

    /// A duplicate of the interactive shell's primary token. Every handle on the way (process,
    /// original token) is closed before this returns.
    pub fn shell_user_token() -> Result<OwnedHandle, ShellError> {
        // SAFETY: plain Win32 calls with out pointers to locals; handles are owned immediately.
        unsafe {
            let window = GetShellWindow();
            if window.is_null() {
                return Err(ShellError::NoShell);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(window, &mut pid);
            if pid == 0 {
                return Err(last_error("GetWindowThreadProcessId"));
            }
            let process = own(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid))
                .ok_or_else(|| last_error("OpenProcess"))?;
            let mut shell_token: HANDLE = ptr::null_mut();
            if OpenProcessToken(raw(&process), TOKEN_DUPLICATE, &mut shell_token) == 0 {
                return Err(last_error("OpenProcessToken"));
            }
            let shell_token = own(shell_token).ok_or_else(|| last_error("OpenProcessToken"))?;
            let mut primary: HANDLE = ptr::null_mut();
            if DuplicateTokenEx(
                raw(&shell_token),
                TOKEN_QUERY
                    | TOKEN_ASSIGN_PRIMARY
                    | TOKEN_DUPLICATE
                    | TOKEN_ADJUST_DEFAULT
                    | TOKEN_ADJUST_SESSIONID,
                ptr::null(),
                SecurityImpersonation,
                TokenPrimary,
                &mut primary,
            ) == 0
            {
                return Err(last_error("DuplicateTokenEx"));
            }
            own(primary).ok_or_else(|| last_error("DuplicateTokenEx"))
        }
    }

    /// The shell user's environment (`%LOCALAPPDATA%` and the rest), not the helper's.
    pub struct EnvironmentBlock(*mut core::ffi::c_void);

    impl EnvironmentBlock {
        pub fn new(token: &OwnedHandle) -> Result<Self, ShellError> {
            let mut block: *mut core::ffi::c_void = ptr::null_mut();
            // SAFETY: `block` receives a pointer that `Drop` destroys exactly once.
            if unsafe { CreateEnvironmentBlock(&mut block, raw(token), 0) } == 0 || block.is_null()
            {
                return Err(last_error("CreateEnvironmentBlock"));
            }
            Ok(Self(block))
        }
    }

    impl Drop for EnvironmentBlock {
        fn drop(&mut self) {
            // SAFETY: created by `CreateEnvironmentBlock`, destroyed once.
            unsafe {
                DestroyEnvironmentBlock(self.0);
            }
        }
    }

    fn wide(value: &std::ffi::OsStr) -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    }

    pub fn spawn_as_shell_user(request: &Request) -> Result<(), ShellError> {
        let token = shell_user_token()?;
        let environment = EnvironmentBlock::new(&token)?;
        let application = wide(request.program.as_os_str());
        let mut line = wide(command_line(request).as_ref());
        let directory = super::working_dir_or_parent(request).map(|d| wide(d.as_os_str()));
        // SAFETY: every buffer is NUL-terminated and outlives the call; the command line is
        // mutable as the API requires; the returned handles are owned and closed on drop.
        unsafe {
            let mut startup: STARTUPINFOW = std::mem::zeroed();
            startup.cb = u32::try_from(std::mem::size_of::<STARTUPINFOW>()).unwrap_or(0);
            let mut info: PROCESS_INFORMATION = std::mem::zeroed();
            let created = CreateProcessWithTokenW(
                raw(&token),
                0,
                application.as_ptr(),
                line.as_mut_ptr(),
                CREATE_UNICODE_ENVIRONMENT,
                environment.0,
                directory.as_ref().map_or(ptr::null(), |d| d.as_ptr()),
                &startup,
                &mut info,
            );
            if created == 0 {
                return Err(last_error("CreateProcessWithTokenW"));
            }
            drop(own(info.hProcess));
            drop(own(info.hThread));
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod sys {
    use super::{Request, ShellError};
    use std::io;

    pub fn is_elevated() -> bool {
        false
    }

    pub fn spawn_as_shell_user(_request: &Request) -> Result<(), ShellError> {
        Err(ShellError::Step {
            step: "shell token",
            error: io::Error::new(io::ErrorKind::Unsupported, "Windows only"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        elevated: bool,
        /// `None`: no shell window; `Some(false)`: a Win32 step fails.
        shell: Option<bool>,
        plain_fails: bool,
        calls: RefCell<Vec<&'static str>>,
        requests: RefCell<Vec<Request>>,
        warnings: RefCell<Vec<String>>,
    }

    impl Platform for Fake {
        fn is_elevated(&self) -> bool {
            self.elevated
        }
        fn spawn_plain(&self, request: &Request) -> io::Result<()> {
            self.calls.borrow_mut().push("plain");
            self.requests.borrow_mut().push(request.clone());
            if self.plain_fails {
                Err(io::Error::other("plain failed"))
            } else {
                Ok(())
            }
        }
        fn spawn_as_shell_user(&self, request: &Request) -> Result<(), ShellError> {
            self.calls.borrow_mut().push("shell");
            self.requests.borrow_mut().push(request.clone());
            match self.shell {
                Some(true) => Ok(()),
                Some(false) => Err(ShellError::Step {
                    step: "DuplicateTokenEx",
                    error: io::Error::from_raw_os_error(5),
                }),
                None => Err(ShellError::NoShell),
            }
        }
        fn warn(&self, message: &str) {
            self.warnings.borrow_mut().push(message.to_owned());
        }
    }

    fn request() -> Request {
        Request {
            program: PathBuf::from(r"C:\Games\genonline_launcher.exe"),
            args: vec!["--data-dir".into(), r"C:\Temp\my sandbox".into()],
            working_dir: Some(PathBuf::from(r"C:\Games")),
        }
    }

    #[test]
    fn elevated_with_a_shell_uses_the_shell_user_token() {
        let fake = Fake {
            elevated: true,
            shell: Some(true),
            ..Fake::default()
        };
        let launched = launch_unelevated(&fake, &request()).unwrap();
        assert_eq!(launched, Launched::AsShellUser);
        assert_eq!(*fake.calls.borrow(), ["shell"]);
        assert!(fake.warnings.borrow().is_empty());
    }

    #[test]
    fn elevated_without_a_shell_skips_and_never_starts_elevated() {
        let fake = Fake {
            elevated: true,
            shell: None,
            ..Fake::default()
        };
        let error = launch_unelevated(&fake, &request()).unwrap_err();
        assert_eq!(*fake.calls.borrow(), ["shell"], "no plain fallback");
        let warnings = fake.warnings.borrow();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("Explorer is not running"));
        assert!(warnings[0].contains("not started elevated"));
        assert_eq!(error.to_string(), warnings[0]);
    }

    #[test]
    fn elevated_with_a_failing_step_skips_and_names_the_step() {
        let fake = Fake {
            elevated: true,
            shell: Some(false),
            ..Fake::default()
        };
        assert!(launch_unelevated(&fake, &request()).is_err());
        assert_eq!(*fake.calls.borrow(), ["shell"]);
        assert!(fake.warnings.borrow()[0].contains("DuplicateTokenEx failed"));
    }

    #[test]
    fn not_elevated_spawns_plainly_without_touching_the_shell() {
        let fake = Fake::default();
        assert_eq!(
            launch_unelevated(&fake, &request()).unwrap(),
            Launched::Plain
        );
        assert_eq!(*fake.calls.borrow(), ["plain"]);
    }

    #[test]
    fn a_plain_spawn_failure_is_returned_not_logged_as_a_skip() {
        let fake = Fake {
            plain_fails: true,
            ..Fake::default()
        };
        assert!(launch_unelevated(&fake, &request()).is_err());
        assert!(fake.warnings.borrow().is_empty());
    }

    #[test]
    fn the_request_reaches_either_path_unchanged() {
        for elevated in [false, true] {
            let fake = Fake {
                elevated,
                shell: Some(true),
                ..Fake::default()
            };
            launch_unelevated(&fake, &request()).unwrap();
            assert_eq!(*fake.requests.borrow(), [request()]);
        }
    }

    #[test]
    fn the_command_line_quotes_the_program_and_keeps_every_argument() {
        assert_eq!(
            command_line(&request()),
            r#"C:\Games\genonline_launcher.exe --data-dir "C:\Temp\my sandbox""#
        );
        let spaced = Request {
            program: PathBuf::from(r"C:\Program Files\Gen\Launcher.exe"),
            args: vec![],
            working_dir: None,
        };
        assert_eq!(
            command_line(&spaced),
            r#""C:\Program Files\Gen\Launcher.exe""#
        );
    }

    #[test]
    fn the_working_directory_defaults_to_the_program_folder() {
        let mut r = request();
        r.working_dir = None;
        assert_eq!(working_dir_or_parent(&r), Some(Path::new(r"C:\Games")));
        r.program = PathBuf::from("cmd.exe");
        assert_eq!(working_dir_or_parent(&r), None);
    }

    #[cfg(windows)]
    mod windows {
        use super::*;
        use std::time::{Duration, Instant};
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};

        fn handle_count() -> u32 {
            let mut count = 0;
            // SAFETY: out pointer to a local.
            unsafe {
                GetProcessHandleCount(GetCurrentProcess(), &mut count);
            }
            count
        }

        /// Set in the child that runs one handle-count test alone.
        const ALONE: &str = "GENONLINE_HANDLE_TEST_ALONE";

        /// Runs `measure` in a child copy of this test binary that runs only the test `name`,
        /// so handles opened by other tests running in parallel do not count. The parent
        /// passes when the child does; the child runs `measure` itself.
        fn alone(name: &str, measure: impl FnOnce()) {
            if std::env::var_os(ALONE).is_some() {
                measure();
                return;
            }
            // `module_path!()` starts with the crate name; libtest names do not.
            let module = module_path!().split_once("::").map_or("", |(_, rest)| rest);
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([&format!("{module}::{name}"), "--exact", "--test-threads=1"])
                .env(ALONE, "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{name} failed when run alone:\n{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        /// Real API, never elevated: skipped when the test process itself is elevated.
        #[test]
        fn a_non_elevated_process_starts_through_the_plain_path() {
            if sys::is_elevated() {
                eprintln!("skipped: the test process is elevated");
                return;
            }
            let dir = tempfile::tempdir().unwrap();
            let marker = dir.path().join("ran.txt");
            let request = Request {
                program: PathBuf::from("cmd.exe"),
                args: vec!["/c".into(), "echo plain> ran.txt".into()],
                working_dir: Some(dir.path().to_path_buf()),
            };
            let launched = launch_unelevated(&SystemPlatform, &request).unwrap();
            assert_eq!(launched, Launched::Plain);
            let deadline = Instant::now() + Duration::from_secs(15);
            while !marker.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
            assert!(marker.exists(), "the plain spawn did not run the program");
        }

        /// The non-process half of the token path (shell lookup, token duplication,
        /// environment block) is safe without elevation and must not leak handles.
        #[test]
        fn the_shell_token_steps_close_their_handles() {
            alone("the_shell_token_steps_close_their_handles", || {
                // Warm up (loads userenv, first-use allocations).
                let _ = sys::shell_user_token().map(|t| sys::EnvironmentBlock::new(&t));
                let before = handle_count();
                for _ in 0..200 {
                    match sys::shell_user_token() {
                        Ok(token) => {
                            assert!(
                                sys::EnvironmentBlock::new(&token).is_ok(),
                                "no environment block for the shell user"
                            );
                        }
                        // No shell in this session: nothing more to exercise.
                        Err(_) => break,
                    }
                }
                let after = handle_count();
                assert!(
                    after < before + 100,
                    "handle count grew {before} -> {after}"
                );
            });
        }

        #[test]
        fn the_elevation_query_does_not_leak_handles() {
            alone("the_elevation_query_does_not_leak_handles", || {
                let _ = sys::is_elevated();
                let before = handle_count();
                for _ in 0..300 {
                    let _ = sys::is_elevated();
                }
                let after = handle_count();
                assert!(
                    after < before + 150,
                    "handle count grew {before} -> {after}"
                );
            });
        }
    }
}
