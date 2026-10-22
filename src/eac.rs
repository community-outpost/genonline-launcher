//! Easy Anti-Cheat service wrapper (`EasyAntiCheatService`, porting spec section 7).
//!
//! The vendor setup is driven through an `EacRunner`, so tests never run it. Installing and
//! uninstalling elevate through `runas` (a UAC prompt) and are only started by an explicit user
//! click; verification runs hidden, without elevation, with a 10 s timeout.
//!
//! When no setup exists, an install first downloads it (spec 4.7) through the hook set with
//! `with_setup_download` (the updater downloads and verifies the release package and extracts the
//! setup to `EacLocations::cached_installer`). Without a hook an install reports
//! `EacError::SetupMissing`.

use crate::{log, restart};
use chrono::Utc;
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

/// Component name stored in the pending-restart marker.
pub const COMPONENT: &str = "Easy Anti-Cheat";
pub const RESTART_REQUIRED_EXIT_CODE: i32 = 3010;
pub const RESTART_INITIATED_EXIT_CODE: i32 = 1641;
pub const VERIFY_TIMEOUT: Duration = Duration::from_secs(10);
/// `ERROR_CANCELLED`: the user declined the UAC prompt.
pub const ERROR_CANCELLED: i32 = 1223;

pub fn requires_restart(exit_code: i32) -> bool {
    matches!(
        exit_code,
        RESTART_REQUIRED_EXIT_CODE | RESTART_INITIATED_EXIT_CODE
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Install,
    Uninstall,
    Verify,
}

impl Operation {
    fn argument(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Uninstall => "uninstall",
            Self::Verify => "verify-installation",
        }
    }

    /// Install and uninstall change the system and elevate.
    fn changes_system(self) -> bool {
        self != Self::Verify
    }
}

/// A fully resolved setup invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EacCommand {
    pub program: PathBuf,
    pub working_dir: PathBuf,
    pub args: [String; 2],
    /// `UseShellExecute=true` with the `runas` verb.
    pub elevated: bool,
}

/// A product id must be 32 hex digits ("N" GUID format).
fn is_guid_n(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn create_command(
    setup: &Path,
    product_id: &str,
    operation: Operation,
) -> Result<EacCommand, EacError> {
    if !is_guid_n(product_id) {
        return Err(EacError::InvalidProductId);
    }
    Ok(EacCommand {
        program: setup.to_path_buf(),
        working_dir: setup.parent().map(Path::to_path_buf).unwrap_or_default(),
        args: [operation.argument().to_owned(), product_id.to_owned()],
        elevated: operation.changes_system(),
    })
}

/// Where a setup executable may live besides the game folder.
#[derive(Clone, Debug)]
pub struct EacLocations {
    /// `%ProgramFiles(x86)%`.
    pub program_files_x86: Option<PathBuf>,
    /// `%LOCALAPPDATA%\GeneralsOnline\EasyAntiCheat\EasyAntiCheat_EOS_Setup.exe`.
    pub cached_installer: PathBuf,
}

impl EacLocations {
    pub fn system(local_root: &Path) -> Self {
        Self {
            program_files_x86: std::env::var_os("ProgramFiles(x86)").map(PathBuf::from),
            cached_installer: local_root
                .join("EasyAntiCheat")
                .join("EasyAntiCheat_EOS_Setup.exe"),
        }
    }

    /// First existing candidate, in the C# order. The first one is the service executable
    /// itself and takes the same arguments.
    pub fn find_setup(&self, game_dir: &Path) -> Option<PathBuf> {
        let mut candidates = Vec::new();
        if let Some(pf) = &self.program_files_x86 {
            candidates.push(pf.join("EasyAntiCheat_EOS").join("EasyAntiCheat_EOS.exe"));
        }
        candidates.push(game_dir.join("EasyAntiCheat_EOS_Setup.exe"));
        candidates.push(
            game_dir
                .join("EasyAntiCheat")
                .join("EasyAntiCheat_EOS_Setup.exe"),
        );
        candidates.push(self.cached_installer.clone());
        candidates.into_iter().find(|p| p.is_file())
    }
}

/// `EasyAntiCheatState`: `installed()` is the C# `bool?`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EacStatus {
    Installed,
    NotInstalled,
    /// No setup executable exists yet; it is downloaded when needed.
    NotInstalledNoSetup,
    RestartRequired {
        component: String,
    },
    CheckTimedOut,
    CheckFailed,
}

impl EacStatus {
    pub fn installed(&self) -> Option<bool> {
        match self {
            Self::Installed => Some(true),
            Self::NotInstalled | Self::NotInstalledNoSetup => Some(false),
            _ => None,
        }
    }

    pub fn restart_required(&self) -> bool {
        matches!(self, Self::RestartRequired { .. })
    }
}

#[derive(Debug)]
pub enum EacError {
    InvalidProductId,
    /// "Close Zero Hour before changing Easy Anti-Cheat."
    GameRunning,
    /// An install was requested but no setup executable exists and none can be downloaded.
    SetupMissing,
    /// Downloading the setup failed (spec 4.7).
    SetupDownload(String),
    /// The setup could not be started.
    Start(io::Error),
    /// The UAC prompt was declined (Win32 error 1223).
    UacCancelled,
    ExitCode(i32),
    /// Setup finished but the service state does not match what was requested.
    NotVerified,
}

impl std::fmt::Display for EacError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidProductId => write!(
                f,
                "The configured Easy Anti-Cheat product identifier is invalid."
            ),
            Self::GameRunning => write!(f, "Close Zero Hour before changing Easy Anti-Cheat."),
            Self::SetupMissing => write!(f, "The Easy Anti-Cheat setup is not available."),
            Self::SetupDownload(detail) => {
                write!(
                    f,
                    "The Easy Anti-Cheat setup could not be downloaded: {detail}"
                )
            }
            Self::Start(e) => write!(f, "Could not start Easy Anti-Cheat setup: {e}"),
            Self::UacCancelled => write!(f, "Administrator permission was declined."),
            Self::ExitCode(code) => {
                write!(f, "Easy Anti-Cheat setup returned exit code {code}.")
            }
            Self::NotVerified => write!(
                f,
                "Setup finished, but the requested service state could not be verified."
            ),
        }
    }
}

impl std::error::Error for EacError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerifyOutcome {
    Exited(i32),
    TimedOut,
}

/// Starts the vendor executable. Fakes implement this in tests.
pub trait EacRunner: Send + Sync {
    /// Hidden, not elevated; kills the process when `timeout` passes.
    fn verify(&self, command: &EacCommand, timeout: Duration) -> io::Result<VerifyOutcome>;
    /// Elevated through `runas`, waits for the exit without any cancellation. A declined UAC
    /// prompt is an `io::Error` with `raw_os_error() == Some(1223)`.
    fn run_elevated(&self, command: &EacCommand) -> io::Result<i32>;
}

/// Downloads the setup when none exists and returns its path (blocking).
pub type SetupDownload = Arc<dyn Fn() -> Result<PathBuf, String> + Send + Sync>;

pub struct EacService {
    runner: Arc<dyn EacRunner>,
    setup_download: Option<SetupDownload>,
    locations: EacLocations,
    restart_marker: PathBuf,
    product_id: String,
    /// `ChangeGate`: one install or uninstall at a time.
    gate: Mutex<()>,
}

impl EacService {
    pub fn new(
        runner: Arc<dyn EacRunner>,
        locations: EacLocations,
        restart_marker: PathBuf,
        product_id: String,
    ) -> Self {
        Self {
            runner,
            setup_download: None,
            locations,
            restart_marker,
            product_id,
            gate: Mutex::new(()),
        }
    }

    /// Installs download the setup through `download` when none exists.
    pub fn with_setup_download(mut self, download: SetupDownload) -> Self {
        self.setup_download = Some(download);
        self
    }

    /// `InspectAsync`. Blocks for up to 10 s, so call it off the UI thread.
    pub fn inspect(&self, game_dir: &Path) -> EacStatus {
        if let Some(pending) = restart::pending_now(&self.restart_marker) {
            return EacStatus::RestartRequired {
                component: pending.component,
            };
        }
        let Some(setup) = self.locations.find_setup(game_dir) else {
            return EacStatus::NotInstalledNoSetup;
        };
        let outcome = create_command(&setup, &self.product_id, Operation::Verify)
            .map_err(|e| io::Error::other(e.to_string()))
            .and_then(|command| self.runner.verify(&command, VERIFY_TIMEOUT));
        match outcome {
            Ok(VerifyOutcome::Exited(0)) => EacStatus::Installed,
            Ok(VerifyOutcome::Exited(_)) => EacStatus::NotInstalled,
            Ok(VerifyOutcome::TimedOut) => EacStatus::CheckTimedOut,
            Err(error) => {
                log::global().warning(
                    "Anti-cheat",
                    "Service state verification failed",
                    Some(&error),
                );
                EacStatus::CheckFailed
            }
        }
    }

    /// `ChangeAsync`: installs (also used to repair) or uninstalls, then verifies the result.
    /// Blocks until the elevated setup exits; call it off the UI thread and only from a user
    /// action.
    pub fn change(
        &self,
        game_dir: &Path,
        install: bool,
        game_running: &dyn Fn() -> bool,
    ) -> Result<EacStatus, EacError> {
        let _gate = self
            .gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let result = self.change_locked(game_dir, install, game_running);
        if let Err(error) = &result {
            log::global().write(
                log::Level::Error,
                "Anti-cheat",
                &format!("Service change failed: {error}"),
                None,
            );
        }
        result
    }

    fn change_locked(
        &self,
        game_dir: &Path,
        install: bool,
        game_running: &dyn Fn() -> bool,
    ) -> Result<EacStatus, EacError> {
        log::info(
            "Anti-cheat",
            if install {
                "Install requested"
            } else {
                "Uninstall requested"
            },
        );
        if game_running() {
            return Err(EacError::GameRunning);
        }
        let setup = match self.locations.find_setup(game_dir) {
            Some(setup) => setup,
            None if !install => return Ok(EacStatus::NotInstalled),
            None => {
                let Some(download) = &self.setup_download else {
                    return Err(EacError::SetupMissing);
                };
                log::info("Anti-cheat", "Downloading the Easy Anti-Cheat setup");
                download().map_err(EacError::SetupDownload)?
            }
        };
        // Checked again right before the system change, like the C# service.
        if game_running() {
            return Err(EacError::GameRunning);
        }
        let operation = if install {
            Operation::Install
        } else {
            Operation::Uninstall
        };
        let command = create_command(&setup, &self.product_id, operation)?;
        let exit_code = self.runner.run_elevated(&command).map_err(|error| {
            if error.raw_os_error() == Some(ERROR_CANCELLED) {
                EacError::UacCancelled
            } else {
                EacError::Start(error)
            }
        })?;
        if requires_restart(exit_code) {
            if let Err(error) = restart::mark_required(
                &self.restart_marker,
                COMPONENT,
                Utc::now(),
                restart::uptime_millis(),
            ) {
                log::error("Restart", "Could not write the restart marker", &error);
            } else {
                log::warning("Restart", "Windows restart required for Easy Anti-Cheat");
            }
            return Ok(EacStatus::RestartRequired {
                component: COMPONENT.to_owned(),
            });
        }
        if exit_code != 0 {
            return Err(EacError::ExitCode(exit_code));
        }
        let state = self.inspect(game_dir);
        if state.installed() != Some(install) {
            return Err(EacError::NotVerified);
        }
        log::info(
            "Anti-cheat",
            if install {
                "Installation verified"
            } else {
                "Uninstallation verified"
            },
        );
        Ok(state)
    }
}

/// The real vendor setup runner.
pub struct SystemEacRunner;

impl EacRunner for SystemEacRunner {
    fn verify(&self, command: &EacCommand, timeout: Duration) -> io::Result<VerifyOutcome> {
        use std::process::{Command, Stdio};
        let mut process = Command::new(&command.program);
        process
            .args(&command.args)
            .current_dir(&command.working_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            process.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = process.spawn()?;
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if let Some(status) = child.try_wait()? {
                // A signal-terminated process has no code; treat it as a failure.
                return Ok(VerifyOutcome::Exited(status.code().unwrap_or(-1)));
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(VerifyOutcome::TimedOut);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[cfg(windows)]
    fn run_elevated(&self, command: &EacCommand) -> io::Result<i32> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::{
            Foundation::{CloseHandle, GetLastError},
            System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
            UI::{
                Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
                WindowsAndMessaging::SW_HIDE,
            },
        };
        fn wide(value: &std::ffi::OsStr) -> Vec<u16> {
            value.encode_wide().chain(std::iter::once(0)).collect()
        }
        let verb = wide("runas".as_ref());
        let file = wide(command.program.as_os_str());
        let directory = wide(command.working_dir.as_os_str());
        let parameters = wide(command.args.join(" ").as_ref());
        // SAFETY: a zeroed SHELLEXECUTEINFOW is valid once `cbSize` and the fields below are
        // set; every pointer refers to a NUL-terminated buffer that outlives the call, and the
        // process handle is closed exactly once.
        unsafe {
            let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
            info.cbSize = u32::try_from(std::mem::size_of::<SHELLEXECUTEINFOW>()).unwrap_or(0);
            info.fMask = SEE_MASK_NOCLOSEPROCESS;
            info.lpVerb = verb.as_ptr();
            info.lpFile = file.as_ptr();
            info.lpParameters = parameters.as_ptr();
            info.lpDirectory = directory.as_ptr();
            info.nShow = SW_HIDE;
            if ShellExecuteExW(&mut info) == 0 {
                return Err(io::Error::from_raw_os_error(
                    i32::try_from(GetLastError()).unwrap_or(i32::MAX),
                ));
            }
            let handle = info.hProcess;
            if handle.is_null() {
                return Err(io::Error::other("Windows did not return a process handle"));
            }
            WaitForSingleObject(handle, INFINITE);
            let mut code = 0u32;
            let ok = GetExitCodeProcess(handle, &mut code);
            CloseHandle(handle);
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(i32::from_ne_bytes(code.to_ne_bytes()))
        }
    }

    #[cfg(not(windows))]
    fn run_elevated(&self, _command: &EacCommand) -> io::Result<i32> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Elevation is only available on Windows",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::VecDeque,
        fs,
        sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    const PRODUCT: &str = "fc1cc0d936424212b645105f084d08b0";

    /// Records every command; `installed` flips when an install runs.
    struct Fake {
        calls: Mutex<Vec<(Operation, bool)>>,
        verify_script: Mutex<VecDeque<io::Result<VerifyOutcome>>>,
        elevated: Mutex<VecDeque<io::Result<i32>>>,
        installed: AtomicBool,
    }

    impl Fake {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::default(),
                verify_script: Mutex::default(),
                elevated: Mutex::default(),
                installed: AtomicBool::new(false),
            })
        }

        fn calls(&self) -> Vec<(Operation, bool)> {
            self.calls.lock().unwrap().clone()
        }
    }

    fn operation_of(command: &EacCommand) -> Operation {
        match command.args[0].as_str() {
            "install" => Operation::Install,
            "uninstall" => Operation::Uninstall,
            _ => Operation::Verify,
        }
    }

    impl EacRunner for Fake {
        fn verify(&self, command: &EacCommand, _timeout: Duration) -> io::Result<VerifyOutcome> {
            self.calls
                .lock()
                .unwrap()
                .push((operation_of(command), command.elevated));
            if let Some(next) = self.verify_script.lock().unwrap().pop_front() {
                return next;
            }
            Ok(VerifyOutcome::Exited(i32::from(
                !self.installed.load(Ordering::SeqCst),
            )))
        }

        fn run_elevated(&self, command: &EacCommand) -> io::Result<i32> {
            let op = operation_of(command);
            self.calls.lock().unwrap().push((op, command.elevated));
            let result = self.elevated.lock().unwrap().pop_front().unwrap_or(Ok(0));
            if matches!(result, Ok(0)) {
                self.installed
                    .store(op == Operation::Install, Ordering::SeqCst);
            }
            result
        }
    }

    struct Fixture {
        dir: tempfile::TempDir,
        game: PathBuf,
        marker: PathBuf,
    }

    fn fixture(with_setup: bool) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game");
        fs::create_dir_all(&game).unwrap();
        if with_setup {
            fs::write(game.join("EasyAntiCheat_EOS_Setup.exe"), "inert").unwrap();
        }
        let marker = dir.path().join("pending-system-restart.json");
        Fixture { dir, game, marker }
    }

    fn service(fx: &Fixture, fake: &Arc<Fake>) -> EacService {
        EacService::new(
            fake.clone(),
            EacLocations {
                program_files_x86: None,
                cached_installer: fx
                    .dir
                    .path()
                    .join("cache")
                    .join("EasyAntiCheat_EOS_Setup.exe"),
            },
            fx.marker.clone(),
            PRODUCT.to_owned(),
        )
    }

    fn never_running() -> bool {
        false
    }

    #[test]
    fn commands_elevate_only_for_system_changes() {
        let setup = Path::new(r"C:\Game\EasyAntiCheat_EOS_Setup.exe");
        let install = create_command(setup, PRODUCT, Operation::Install).unwrap();
        assert!(install.elevated);
        assert_eq!(install.args, ["install", PRODUCT]);
        assert_eq!(install.working_dir, Path::new(r"C:\Game"));
        assert!(
            create_command(setup, PRODUCT, Operation::Uninstall)
                .unwrap()
                .elevated
        );
        let verify = create_command(setup, PRODUCT, Operation::Verify).unwrap();
        assert!(!verify.elevated);
        assert_eq!(verify.args[0], "verify-installation");
        for bad in [
            "",
            "nope",
            "fc1cc0d9-3642-4212-b645-105f084d08b0",
            &PRODUCT[1..],
        ] {
            assert!(matches!(
                create_command(setup, bad, Operation::Install),
                Err(EacError::InvalidProductId)
            ));
        }
    }

    #[test]
    fn setup_lookup_follows_the_documented_order() {
        let dir = tempfile::tempdir().unwrap();
        let (pf, game, cache) = (
            dir.path().join("pf"),
            dir.path().join("game"),
            dir.path().join("cache.exe"),
        );
        let locations = EacLocations {
            program_files_x86: Some(pf.clone()),
            cached_installer: cache.clone(),
        };
        assert!(locations.find_setup(&game).is_none());
        fs::write(&cache, "x").unwrap();
        assert_eq!(locations.find_setup(&game), Some(cache));
        fs::create_dir_all(game.join("EasyAntiCheat")).unwrap();
        fs::write(
            game.join("EasyAntiCheat")
                .join("EasyAntiCheat_EOS_Setup.exe"),
            "x",
        )
        .unwrap();
        assert!(
            locations
                .find_setup(&game)
                .unwrap()
                .ends_with("EasyAntiCheat/EasyAntiCheat_EOS_Setup.exe")
                || locations
                    .find_setup(&game)
                    .unwrap()
                    .ends_with(r"EasyAntiCheat\EasyAntiCheat_EOS_Setup.exe")
        );
        fs::write(game.join("EasyAntiCheat_EOS_Setup.exe"), "x").unwrap();
        assert_eq!(
            locations.find_setup(&game),
            Some(game.join("EasyAntiCheat_EOS_Setup.exe"))
        );
        fs::create_dir_all(pf.join("EasyAntiCheat_EOS")).unwrap();
        let service_exe = pf.join("EasyAntiCheat_EOS").join("EasyAntiCheat_EOS.exe");
        fs::write(&service_exe, "x").unwrap();
        assert_eq!(locations.find_setup(&game), Some(service_exe));
    }

    #[test]
    fn restart_exit_codes() {
        assert!(requires_restart(3010) && requires_restart(1641));
        assert!(!requires_restart(0) && !requires_restart(1));
    }

    #[test]
    fn inspect_reports_each_state() {
        let fake = Fake::new();
        let fx = fixture(false);
        let svc = service(&fx, &fake);
        assert_eq!(svc.inspect(&fx.game), EacStatus::NotInstalledNoSetup);
        assert!(fake.calls().is_empty());

        let fx = fixture(true);
        let svc = service(&fx, &fake);
        assert_eq!(svc.inspect(&fx.game), EacStatus::NotInstalled);
        fake.installed.store(true, Ordering::SeqCst);
        assert_eq!(svc.inspect(&fx.game), EacStatus::Installed);
        // Verification never elevates.
        assert!(
            fake.calls()
                .iter()
                .all(|(op, elevated)| *op == Operation::Verify && !elevated)
        );
        fake.verify_script
            .lock()
            .unwrap()
            .push_back(Ok(VerifyOutcome::TimedOut));
        assert_eq!(svc.inspect(&fx.game), EacStatus::CheckTimedOut);
        fake.verify_script
            .lock()
            .unwrap()
            .push_back(Err(io::Error::other("boom")));
        let failed = svc.inspect(&fx.game);
        assert_eq!(failed, EacStatus::CheckFailed);
        assert_eq!(failed.installed(), None);
    }

    #[test]
    fn a_pending_restart_wins_over_verification() {
        let fake = Fake::new();
        let fx = fixture(true);
        restart::mark_required(&fx.marker, COMPONENT, Utc::now(), restart::uptime_millis())
            .unwrap();
        let status = service(&fx, &fake).inspect(&fx.game);
        assert!(status.restart_required());
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn install_runs_elevated_then_verifies() {
        let fake = Fake::new();
        let fx = fixture(true);
        let status = service(&fx, &fake)
            .change(&fx.game, true, &never_running)
            .unwrap();
        assert_eq!(status, EacStatus::Installed);
        assert_eq!(
            fake.calls(),
            [(Operation::Install, true), (Operation::Verify, false)]
        );
    }

    #[test]
    fn uninstall_verifies_that_it_is_gone() {
        let fake = Fake::new();
        fake.installed.store(true, Ordering::SeqCst);
        let fx = fixture(true);
        let status = service(&fx, &fake)
            .change(&fx.game, false, &never_running)
            .unwrap();
        assert_eq!(status, EacStatus::NotInstalled);
    }

    #[test]
    fn a_running_game_blocks_the_change_and_is_checked_twice() {
        let fake = Fake::new();
        let fx = fixture(true);
        let svc = service(&fx, &fake);
        assert!(matches!(
            svc.change(&fx.game, true, &|| true),
            Err(EacError::GameRunning)
        ));
        assert!(fake.calls().is_empty());
        // Starts after the first check: still refused before the setup runs.
        let polls = AtomicUsize::new(0);
        let result = svc.change(&fx.game, true, &|| {
            polls.fetch_add(1, Ordering::SeqCst) >= 1
        });
        assert!(matches!(result, Err(EacError::GameRunning)));
        assert_eq!(polls.load(Ordering::SeqCst), 2);
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn restart_exit_codes_write_the_marker() {
        for code in [3010, 1641] {
            let fake = Fake::new();
            fake.elevated.lock().unwrap().push_back(Ok(code));
            let fx = fixture(true);
            let status = service(&fx, &fake)
                .change(&fx.game, true, &never_running)
                .unwrap();
            assert!(status.restart_required());
            assert!(restart::pending_now(&fx.marker).is_some());
            // No verification after a restart request.
            assert_eq!(fake.calls(), [(Operation::Install, true)]);
        }
    }

    #[test]
    fn other_exit_codes_and_unverified_results_are_errors() {
        let fake = Fake::new();
        fake.elevated.lock().unwrap().push_back(Ok(5));
        let fx = fixture(true);
        let svc = service(&fx, &fake);
        assert!(matches!(
            svc.change(&fx.game, true, &never_running),
            Err(EacError::ExitCode(5))
        ));
        assert!(restart::pending_now(&fx.marker).is_none());
        // Setup exits 0 but verification still says not installed.
        fake.elevated.lock().unwrap().push_back(Ok(0));
        fake.verify_script
            .lock()
            .unwrap()
            .push_back(Ok(VerifyOutcome::Exited(1)));
        assert!(matches!(
            svc.change(&fx.game, true, &never_running),
            Err(EacError::NotVerified)
        ));
    }

    #[test]
    fn a_declined_uac_prompt_is_reported_as_such() {
        let fake = Fake::new();
        fake.elevated
            .lock()
            .unwrap()
            .push_back(Err(io::Error::from_raw_os_error(ERROR_CANCELLED)));
        let fx = fixture(true);
        assert!(matches!(
            service(&fx, &fake).change(&fx.game, true, &never_running),
            Err(EacError::UacCancelled)
        ));
        fake.elevated
            .lock()
            .unwrap()
            .push_back(Err(io::Error::other("other")));
        assert!(matches!(
            service(&fx, &fake).change(&fx.game, true, &never_running),
            Err(EacError::Start(_))
        ));
    }

    #[test]
    fn without_a_setup_uninstall_is_a_no_op_and_install_is_unavailable() {
        let fake = Fake::new();
        let fx = fixture(false);
        let svc = service(&fx, &fake);
        assert_eq!(
            svc.change(&fx.game, false, &never_running).unwrap(),
            EacStatus::NotInstalled
        );
        assert!(matches!(
            svc.change(&fx.game, true, &never_running),
            Err(EacError::SetupMissing)
        ));
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn a_missing_setup_is_downloaded_to_the_cache_before_installing() {
        let fake = Fake::new();
        let fx = fixture(false);
        let cached = fx
            .dir
            .path()
            .join("cache")
            .join("EasyAntiCheat_EOS_Setup.exe");
        let target = cached.clone();
        let svc = service(&fx, &fake).with_setup_download(Arc::new(move || {
            fs::create_dir_all(target.parent().unwrap()).map_err(|e| e.to_string())?;
            fs::write(&target, "downloaded").map_err(|e| e.to_string())?;
            Ok(target.clone())
        }));
        assert_eq!(
            svc.change(&fx.game, true, &never_running).unwrap(),
            EacStatus::Installed
        );
        assert!(cached.is_file());
        assert_eq!(fake.calls()[0], (Operation::Install, true));

        let failing = service(&fixture(false), &Fake::new())
            .with_setup_download(Arc::new(|| Err("offline".to_owned())));
        assert!(matches!(
            failing.change(&fx.game, true, &never_running),
            Err(EacError::SetupDownload(_))
        ));
    }
}
