//! Easy Anti-Cheat service wrapper.
//!
//! The vendor setup is driven through an `EacRunner`, so tests never run it. Installing and
//! uninstalling elevate through `runas` (a UAC prompt) and are only started by an explicit user
//! click. Verification runs hidden, without elevation, with a 10 s timeout.
//!
//! When no setup exists, an install first downloads it through the hook set with
//! `with_setup_download` (the updater downloads and verifies the release package and extracts the
//! setup to `EacLocations::cached_installer`). Without a hook an install reports
//! `EacError::SetupMissing`.

use crate::{
    anticheat::restart,
    platform::{log, shell::ERROR_CANCELLED},
};
use chrono::Utc;
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

/// The Authenticode signer `EasyAntiCheat_EOS_Setup.exe` must carry before it runs elevated: the
/// simple display name (the CN) of the primary signer's leaf certificate. Read from a real
/// setup: CN and O `EasyAntiCheat Oy`, issued by GlobalSign GCC R45 EV CodeSigning CA 2020
/// (GlobalSign Code Signing Root R45), timestamped by DigiCert.
pub const SETUP_SIGNER: &str = "EasyAntiCheat Oy";
/// The signers of the installed service `EasyAntiCheat_EOS.exe`, which takes the setup's
/// arguments (Repair, and the helper when the service exists). A current service is signed by
/// CN `Epic Games Inc.` (issued by DigiCert Trusted G4 Code Signing RSA4096 SHA384 2021 CA1), an
/// older one by the signer of the setup, `EasyAntiCheat Oy`. Both are genuine.
pub const SERVICE_SIGNERS: [&str; 2] = ["Epic Games Inc.", SETUP_SIGNER];
const SETUP_FILE: &str = "EasyAntiCheat_EOS_Setup.exe";
const SERVICE_FILE: &str = "EasyAntiCheat_EOS.exe";
pub const SETUP_NOT_VERIFIED: &str = "The Easy Anti-Cheat setup failed verification.";

pub use crate::platform::fsutil::open_locked;

/// Called after [`open_locked`], before the setup is verified or run: `setup` lies strictly
/// below `root`, and neither `root`, any folder between them, nor `setup` is a junction or
/// symbolic link. A locked file's plain parent folders cannot be renamed or deleted while it is
/// open, but a junction on the path can be removed and recreated to point at other bytes under
/// the same path, which is then what a start by path would run.
pub fn plain_below(root: &Path, setup: &Path) -> bool {
    crate::platform::fsutil::is_strictly_within(root, setup)
        && !crate::platform::fsutil::is_reparse_point(root).unwrap_or(true)
        && crate::platform::fsutil::ensure_no_reparse_below(root, setup).is_ok()
        && !crate::platform::fsutil::is_reparse_point(setup).unwrap_or(true)
}

/// Checks the Authenticode signature of the opened setup (`WinVerifyTrust`, no UI) and that its
/// signer is the one its file kind must have ([`check_signer`]). The file is verified through the
/// locked handle, so the bytes checked are the bytes that run. Revocation is not checked, because
/// no other launcher code checks it and a machine without a network connection would fail.
#[cfg(windows)]
pub fn verify_setup_signature(setup: &std::fs::File, path: &Path) -> Result<(), String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Security::{
        Cryptography::{CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW},
        WinTrust::{
            WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_FILE_INFO, WTD_CHOICE_FILE,
            WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
            WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
        },
    };
    let refused = |detail: String| {
        log::warning(
            "Anti-cheat",
            &format!("Setup refused ({}): {detail}", path.display()),
        );
        Err(SETUP_NOT_VERIFIED.to_owned())
    };
    let wide = crate::platform::fsutil::to_wide(path);
    // SAFETY: the structures are zero-initialised and filled as WinVerifyTrust documents, the path
    // buffer and the file handle outlive both calls, and the state is closed with
    // WTD_STATEACTION_CLOSE, so the signer pointers are read only while it is open.
    unsafe {
        let mut file = WINTRUST_FILE_INFO {
            cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
            pcwszFilePath: wide.as_ptr(),
            hFile: setup.as_raw_handle(),
            ..Default::default()
        };
        let mut data = WINTRUST_DATA {
            cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
            dwUIChoice: WTD_UI_NONE,
            fdwRevocationChecks: WTD_REVOKE_NONE,
            dwUnionChoice: WTD_CHOICE_FILE,
            dwStateAction: WTD_STATEACTION_VERIFY,
            ..Default::default()
        };
        data.Anonymous.pFile = &mut file;
        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let status = WinVerifyTrust(
            std::ptr::null_mut(),
            &mut action,
            (&mut data as *mut WINTRUST_DATA).cast(),
        );
        let mut signer_name = None;
        if status == 0 {
            let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
            let signer = if provider.is_null() {
                std::ptr::null_mut()
            } else {
                WTHelperGetProvSignerFromChain(provider, 0, 0, 0)
            };
            if !signer.is_null() && (*signer).csCertChain > 0 && !(*signer).pasCertChain.is_null() {
                let cert = (*(*signer).pasCertChain).pCert;
                if !cert.is_null() {
                    let mut buffer = [0u16; 256];
                    let len = CertGetNameStringW(
                        cert,
                        CERT_NAME_SIMPLE_DISPLAY_TYPE,
                        0,
                        std::ptr::null(),
                        buffer.as_mut_ptr(),
                        buffer.len() as u32,
                    );
                    if len > 1 {
                        signer_name = Some(String::from_utf16_lossy(&buffer[..len as usize - 1]));
                    }
                }
            }
        }
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(
            std::ptr::null_mut(),
            &mut action,
            (&mut data as *mut WINTRUST_DATA).cast(),
        );
        if status != 0 {
            return refused(format!("WinVerifyTrust returned {status:#010x}"));
        }
        check_signer(signer_name.as_deref(), path).or_else(refused)
    }
}

/// The signer check. The name must be exactly the signer of `path`'s file kind, the setup
/// ([`SETUP_SIGNER`]) or the installed service ([`SERVICE_SIGNERS`]), and any other file name is
/// refused. The name passed is the primary signer's leaf certificate
/// (`WTHelperGetProvSignerFromChain(provider, 0, FALSE, 0)`, then `pasCertChain[0]`), never the
/// timestamp counter-signer or an intermediate certificate.
pub fn check_signer(name: Option<&str>, path: &Path) -> Result<(), String> {
    let file = path
        .file_name()
        .and_then(|file| file.to_str())
        .unwrap_or("");
    let expected: &[&str] = if file.eq_ignore_ascii_case(SETUP_FILE) {
        &[SETUP_SIGNER]
    } else if file.eq_ignore_ascii_case(SERVICE_FILE) {
        &SERVICE_SIGNERS
    } else {
        return Err(format!("{file:?} is not an Easy Anti-Cheat setup"));
    };
    match name {
        Some(name) if expected.contains(&name) => Ok(()),
        Some(name) => Err(format!("signed by {name:?}, not {}", expected.join(" or "))),
        None => Err("the signer is unknown".to_owned()),
    }
}

#[cfg(not(windows))]
pub fn verify_setup_signature(_setup: &std::fs::File, _path: &Path) -> Result<(), String> {
    Err(SETUP_NOT_VERIFIED.to_owned())
}

/// The Easy Anti-Cheat product of the old client, which setup uninstalls.
pub const LEGACY_PRODUCT: &str = "fc1cc0d936424212b645105f084d08b0";

/// The Easy Anti-Cheat product of the new client.
pub const CLIENT_PRODUCT: &str = "6a6ba716bf3844a5a45346bf68acaf0c";

/// Component name stored in the pending-restart marker.
pub const COMPONENT: &str = "Easy Anti-Cheat";
pub const RESTART_REQUIRED_EXIT_CODE: i32 = 3010;
pub const RESTART_INITIATED_EXIT_CODE: i32 = 1641;
pub const VERIFY_TIMEOUT: Duration = Duration::from_secs(10);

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
    /// Started through the shell with the `runas` verb (a UAC prompt).
    pub elevated: bool,
}

/// A product id must be 32 hex digits ("N" GUID format).
fn is_guid_n(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The product id in `<folder>\EasyAntiCheat\Settings.json`, the file the client's own bootstrapper
/// reads. The new clients carry theirs there, the legacy client's is the configured one.
pub fn product_id_in(folder: &Path) -> Option<String> {
    let settings = folder.join("EasyAntiCheat").join("Settings.json");
    let bytes = crate::platform::fsutil::read_limited(&settings, 64 * 1024).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let id = value.get("productid")?.as_str()?.to_ascii_lowercase();
    is_guid_n(&id).then_some(id)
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
    pub program_files_x86: Option<PathBuf>,
    /// `%LOCALAPPDATA%\GeneralsOnline\EasyAntiCheat\EasyAntiCheat_EOS_Setup.exe`.
    pub cached_installer: PathBuf,
}

impl EacLocations {
    pub fn system(local_root: &Path) -> Self {
        Self {
            program_files_x86: crate::game::paths::program_files_x86(),
            cached_installer: local_root
                .join("EasyAntiCheat")
                .join("EasyAntiCheat_EOS_Setup.exe"),
        }
    }

    /// The installed Easy Anti-Cheat service executable (`%ProgramFiles(x86)%\EasyAntiCheat_EOS\
    /// EasyAntiCheat_EOS.exe`), when present. Only administrators can change it, so the elevated
    /// setup helper may run it. It takes the setup's arguments.
    pub fn service_setup() -> Option<PathBuf> {
        crate::game::paths::program_files_x86()
            .map(|pf| pf.join("EasyAntiCheat_EOS").join("EasyAntiCheat_EOS.exe"))
            .filter(|path| path.is_file())
    }

    /// The first existing setup of the game folder or the cached one, never the installed service.
    pub fn find_game_setup(&self, game_dir: &Path) -> Option<PathBuf> {
        [
            game_dir.join("EasyAntiCheat_EOS_Setup.exe"),
            game_dir
                .join("EasyAntiCheat")
                .join("EasyAntiCheat_EOS_Setup.exe"),
            self.cached_installer.clone(),
        ]
        .into_iter()
        .find(|path| path.is_file())
    }

    /// First existing candidate. The first one is the service executable itself and takes the
    /// same arguments.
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EacStatus {
    Installed,
    NotInstalled,
    /// No setup executable exists yet, and it is downloaded when needed.
    NotInstalledNoSetup,
    RestartRequired {
        component: String,
    },
    CheckTimedOut,
    CheckFailed,
}

impl EacStatus {
    /// `None` when the state could not be determined.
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

/// How long an elevated setup may run (10 minutes).
#[cfg(windows)]
const ELEVATED_PATIENCE_MS: u32 = 10 * 60 * 1000;

#[derive(Debug)]
pub enum EacError {
    InvalidProductId,
    GameRunning,
    /// An install was requested but no setup executable exists and none can be downloaded.
    SetupMissing,
    SetupDownload(String),
    Start(io::Error),
    /// The UAC prompt was declined (Win32 error 1223).
    UacCancelled,
    ExitCode(i32),
    /// Setup finished but the service state does not match what was requested.
    NotVerified,
    /// The setup was not run elevated: it could not be staged, is a link, or failed the
    /// signature check (the reason).
    SetupRefused(String),
    /// A file of the client's EasyAntiCheat folder is open, so it could not be put back.
    FilesInUse,
    /// The installed version's EasyAntiCheat files are missing or damaged, so Repair downloads them.
    FilesMissing,
    /// The client's EasyAntiCheat folder could not be put back.
    Files(io::Error),
}

impl std::fmt::Display for EacError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidProductId => write!(
                f,
                "The configured Easy Anti-Cheat product identifier is invalid."
            ),
            Self::GameRunning => write!(f, "Close the game before changing Easy Anti-Cheat."),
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
            Self::SetupRefused(detail) => write!(f, "{SETUP_NOT_VERIFIED} {detail}"),
            Self::FilesInUse => write!(f, "An Easy Anti-Cheat file of the game is in use."),
            Self::FilesMissing => write!(
                f,
                "The game's Easy Anti-Cheat files are missing or damaged."
            ),
            Self::Files(e) => write!(f, "Could not restore the game's Easy Anti-Cheat files: {e}"),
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
    /// Runs hidden and not elevated, and kills the process when `timeout` passes.
    fn verify(&self, command: &EacCommand, timeout: Duration) -> io::Result<VerifyOutcome>;
    /// Elevated through `runas`, waits for the exit without any cancellation. A declined UAC
    /// prompt is an `io::Error` with `raw_os_error() == Some(1223)`.
    fn run_elevated(&self, command: &EacCommand) -> io::Result<i32>;
}

/// Downloads the setup when none exists and returns its path (blocking).
pub type SetupDownload = Arc<dyn Fn() -> Result<PathBuf, String> + Send + Sync>;

/// Checks an opened setup before it runs elevated ([`verify_setup_signature`]). Tests substitute
/// their own.
pub type SetupVerifier = Arc<dyn Fn(&std::fs::File, &Path) -> Result<(), String> + Send + Sync>;

/// The setup an elevated install or uninstall runs: locked against changes until it exits, and
/// in a staging folder of its own unless it is the installed service under Program Files (the
/// caller deletes that folder after the setup exited).
struct PreparedSetup {
    path: PathBuf,
    _lock: std::fs::File,
    staging: Option<(PathBuf, PathBuf)>,
}

pub struct EacService {
    runner: Arc<dyn EacRunner>,
    setup_download: Option<SetupDownload>,
    verifier: SetupVerifier,
    /// Where an elevated setup that is not the installed service is copied to and run from
    /// in a fresh `genonline-<token>` folder (`AppPaths::temp_root`), never in a game folder.
    staging_root: PathBuf,
    locations: EacLocations,
    restart_marker: PathBuf,
    product_id: String,
    /// One install or uninstall at a time.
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
            verifier: Arc::new(verify_setup_signature),
            staging_root: std::env::temp_dir(),
            locations,
            restart_marker,
            product_id,
            gate: Mutex::new(()),
        }
    }

    /// The folder elevated setups are staged in (`AppPaths::temp_root`).
    pub fn with_staging_root(mut self, root: PathBuf) -> Self {
        self.staging_root = root;
        self
    }

    /// Replaces the signature check (tests).
    pub fn with_verifier(mut self, verifier: SetupVerifier) -> Self {
        self.verifier = verifier;
        self
    }

    /// The installed service under Program Files, which only administrators can change.
    fn is_service_setup(&self, setup: &Path) -> bool {
        self.locations.program_files_x86.as_ref().is_some_and(|pf| {
            crate::platform::fsutil::is_within_or_equal(
                &pf.join("EasyAntiCheat_EOS").join("EasyAntiCheat_EOS.exe"),
                setup,
            )
        })
    }

    /// Makes `setup` safe to run elevated. The
    /// installed service runs where it is. Any other setup (a game folder's, the cached or
    /// downloaded one) is copied into a fresh staging folder in the temp folder and runs
    /// from there, never from a game folder. Either way it is opened with read sharing only,
    /// refused when it is a link, and its signature is checked through that handle, which stays
    /// open until the setup exits.
    fn prepare_elevated(&self, setup: &Path) -> Result<PreparedSetup, EacError> {
        let refused = |detail: String| {
            log::warning("Anti-cheat", &format!("Setup refused: {detail}"));
            EacError::SetupRefused(detail)
        };
        let (path, staging) = if self.is_service_setup(setup) {
            (setup.to_path_buf(), None)
        } else {
            let staging = crate::updater::prepare::new_staging(&self.staging_root);
            std::fs::create_dir_all(&staging)
                .map_err(|e| refused(format!("the staging folder: {e}")))?;
            if crate::platform::fsutil::has_reparse_ancestor(&staging).unwrap_or(true) {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(refused("the staging folder passes through a link".into()));
            }
            let copy = staging.join(
                setup
                    .file_name()
                    .unwrap_or_else(|| std::ffi::OsStr::new("EasyAntiCheat_EOS_Setup.exe")),
            );
            if let Err(error) = std::fs::copy(setup, &copy) {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(refused(format!("could not be copied: {error}")));
            }
            (copy, Some((self.staging_root.clone(), staging)))
        };
        let cleanup = |staging: &Option<(PathBuf, PathBuf)>| {
            if let Some((root, folder)) = staging {
                crate::updater::prepare::delete_staging(root, folder);
            }
        };
        let lock = match open_locked(&path) {
            Ok(lock) => lock,
            Err(error) => {
                cleanup(&staging);
                return Err(refused(format!("could not be opened: {error}")));
            }
        };
        let root = match (&staging, &self.locations.program_files_x86) {
            (Some((_, folder)), _) => folder.clone(),
            (None, Some(program_files)) => program_files.clone(),
            (None, None) => PathBuf::new(),
        };
        if !plain_below(&root, &path) {
            drop(lock);
            cleanup(&staging);
            return Err(refused("it or a folder on its path is a link".into()));
        }
        if let Err(detail) = (self.verifier)(&lock, &path) {
            drop(lock);
            cleanup(&staging);
            return Err(refused(detail));
        }
        Ok(PreparedSetup {
            path,
            _lock: lock,
            staging,
        })
    }

    /// Installs download the setup through `download` when none exists.
    pub fn with_setup_download(mut self, download: SetupDownload) -> Self {
        self.setup_download = Some(download);
        self
    }

    /// The product the client in `game_dir` runs under: the one its own Easy Anti-Cheat settings
    /// name, else the configured one of the legacy client. The service is shared by every product,
    /// so each client is checked, installed and repaired by its own id and never by another's.
    pub fn product_for(&self, game_dir: &Path) -> String {
        product_id_in(game_dir).unwrap_or_else(|| self.product_id.clone())
    }

    /// Blocks for up to 10 s, so call it off the UI thread.
    pub fn inspect(&self, game_dir: &Path) -> EacStatus {
        if let Some(pending) = restart::pending_now(&self.restart_marker) {
            return EacStatus::RestartRequired {
                component: pending.component,
            };
        }
        // A setup answers for the product even when the installed service is too old to know the command.
        let Some(setup) = self
            .locations
            .find_game_setup(game_dir)
            .or_else(|| self.locations.find_setup(game_dir))
        else {
            return EacStatus::NotInstalledNoSetup;
        };
        let outcome = create_command(&setup, &self.product_for(game_dir), Operation::Verify)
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

    /// Installs (also used to repair) or uninstalls, then verifies the result.
    /// Blocks until the elevated setup exits. Call it off the UI thread and only from a user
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
        // An install runs a setup before the installed service: an outdated service only marks the
        // product as installed and stays outdated, while a setup updates it.
        let found = if install {
            self.locations.find_game_setup(game_dir)
        } else {
            self.locations.find_setup(game_dir)
        };
        let setup = match found {
            Some(setup) => setup,
            None if !install => return Ok(EacStatus::NotInstalled),
            None => {
                let downloaded = self.setup_download.as_ref().map(|download| {
                    log::info("Anti-cheat", "Downloading the Easy Anti-Cheat setup");
                    download()
                });
                match (downloaded, self.locations.find_setup(game_dir)) {
                    (Some(Ok(path)), _) => path,
                    (_, Some(service)) => service,
                    (Some(Err(detail)), None) => return Err(EacError::SetupDownload(detail)),
                    (None, None) => return Err(EacError::SetupMissing),
                }
            }
        };
        // Checked again right before the system change.
        if game_running() {
            return Err(EacError::GameRunning);
        }
        let operation = if install {
            Operation::Install
        } else {
            Operation::Uninstall
        };
        // Never from (or in) a game folder: staged, locked and verified first.
        let prepared = match self.prepare_elevated(&setup) {
            Ok(prepared) => prepared,
            // An installed service that fails verification is not trusted, but it is not the only
            // way to change the service: the setup of the game or a downloaded one does the same.
            Err(EacError::SetupRefused(detail)) if self.is_service_setup(&setup) => {
                log::warning(
                    "Anti-cheat",
                    &format!("The installed service was refused ({detail}), using a setup instead"),
                );
                let fallback = match self.locations.find_game_setup(game_dir) {
                    Some(found) => Some(found),
                    None if install => match &self.setup_download {
                        Some(download) => Some(download().map_err(EacError::SetupDownload)?),
                        None => None,
                    },
                    None => None,
                };
                let Some(fallback) = fallback else {
                    return Err(EacError::SetupRefused(detail));
                };
                self.prepare_elevated(&fallback)?
            }
            Err(error) => return Err(error),
        };
        let command = create_command(&prepared.path, &self.product_for(game_dir), operation)?;
        if self.run_prepared(prepared, &command)? {
            return Ok(EacStatus::RestartRequired {
                component: COMPONENT.to_owned(),
            });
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

impl EacService {
    /// Runs `command` elevated from `prepared`, deletes its staging folder and returns whether a
    /// Windows restart is required.
    fn run_prepared(
        &self,
        prepared: PreparedSetup,
        command: &EacCommand,
    ) -> Result<bool, EacError> {
        let ran = self.runner.run_elevated(command);
        let staging = prepared.staging.clone();
        drop(prepared);
        if let Some((root, folder)) = staging {
            crate::updater::prepare::delete_staging(&root, &folder);
        }
        let exit_code = ran.map_err(|error| {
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
            return Ok(true);
        }
        if exit_code != 0 {
            return Err(EacError::ExitCode(exit_code));
        }
        Ok(false)
    }

    /// Uninstalls `product_id` from the shared service when it is registered, and returns whether
    /// it was. Nothing runs elevated for a product that is not there, so no prompt appears.
    pub fn uninstall_product(
        &self,
        game_dir: &Path,
        product_id: &str,
        game_running: &dyn Fn() -> bool,
    ) -> Result<bool, EacError> {
        let _gate = self
            .gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(setup) = self.locations.find_setup(game_dir) else {
            return Ok(false);
        };
        let check = create_command(&setup, product_id, Operation::Verify)?;
        match self.runner.verify(&check, VERIFY_TIMEOUT) {
            Ok(VerifyOutcome::Exited(0)) => {}
            Ok(VerifyOutcome::Exited(_)) => return Ok(false),
            Ok(VerifyOutcome::TimedOut) => return Err(EacError::NotVerified),
            Err(error) => return Err(EacError::Start(error)),
        }
        if game_running() {
            return Err(EacError::GameRunning);
        }
        let prepared = self.prepare_elevated(&setup)?;
        let command = create_command(&prepared.path, product_id, Operation::Uninstall)?;
        self.run_prepared(prepared, &command)?;
        log::info("Anti-cheat", "Removed an old Easy Anti-Cheat product");
        Ok(true)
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
                // A signal-terminated process has no code, so it is treated as a failure.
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
        use crate::platform::fsutil::to_wide;
        use windows_sys::Win32::{
            Foundation::{CloseHandle, GetLastError, WAIT_TIMEOUT},
            System::Threading::{GetExitCodeProcess, WaitForSingleObject},
            UI::{
                Shell::{
                    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
                    ShellExecuteExW,
                },
                WindowsAndMessaging::SW_HIDE,
            },
        };
        let verb = to_wide("runas");
        let file = to_wide(&command.program);
        let directory = to_wide(&command.working_dir);
        let parameters = to_wide(command.args.join(" "));
        // SAFETY: a zeroed SHELLEXECUTEINFOW is valid once `cbSize` and the fields below are set, every
        // pointer refers to a NUL-terminated buffer that outlives the call, and the process handle is
        // closed exactly once.
        unsafe {
            let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
            info.cbSize = u32::try_from(std::mem::size_of::<SHELLEXECUTEINFOW>()).unwrap_or(0);
            // Without its own error dialog the shell reports the real error, and only a declined
            // prompt is ERROR_CANCELLED.
            info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI;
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
            // A hung setup must not keep the launcher busy (and Play closed) for good.
            if WaitForSingleObject(handle, ELEVATED_PATIENCE_MS) == WAIT_TIMEOUT {
                CloseHandle(handle);
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the setup did not finish within 10 minutes",
                ));
            }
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

    /// Records every command, and `installed` flips when an install runs.
    struct Fake {
        calls: Mutex<Vec<(Operation, bool)>>,
        /// Every elevated command, and whether its program existed when it ran.
        elevated_commands: Mutex<Vec<(EacCommand, bool)>>,
        verify_script: Mutex<VecDeque<io::Result<VerifyOutcome>>>,
        elevated: Mutex<VecDeque<io::Result<i32>>>,
        installed: AtomicBool,
    }

    impl Fake {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::default(),
                elevated_commands: Mutex::default(),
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
            self.elevated_commands
                .lock()
                .unwrap()
                .push((command.clone(), command.program.is_file()));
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

    /// Accepts every setup, as the fixtures are not signed, and records what it checked.
    fn accept_all() -> SetupVerifier {
        Arc::new(|_, _| Ok(()))
    }

    fn service(fx: &Fixture, fake: &Arc<Fake>) -> EacService {
        unverified_service(fx, fake).with_verifier(accept_all())
    }

    /// The service with the real signature check.
    fn unverified_service(fx: &Fixture, fake: &Arc<Fake>) -> EacService {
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
        .with_staging_root(fx.dir.path().join("Updates"))
    }

    /// The runner of a machine with one shared service that knows several products: a verify
    /// answers for the product it is given, an install adds that product and an uninstall removes
    /// it, and every command is recorded.
    struct SharedService {
        products: Mutex<Vec<String>>,
        commands: Mutex<Vec<(Operation, String)>>,
        programs: Mutex<Vec<PathBuf>>,
    }

    impl SharedService {
        fn with(products: &[&str]) -> Arc<Self> {
            Arc::new(Self {
                products: Mutex::new(products.iter().map(|id| (*id).to_owned()).collect()),
                commands: Mutex::default(),
                programs: Mutex::default(),
            })
        }

        fn record(&self, command: &EacCommand) -> (Operation, String) {
            self.programs.lock().unwrap().push(command.program.clone());
            let seen = (operation_of(command), command.args[1].clone());
            self.commands.lock().unwrap().push(seen.clone());
            seen
        }
    }

    impl EacRunner for SharedService {
        fn verify(&self, command: &EacCommand, _timeout: Duration) -> io::Result<VerifyOutcome> {
            let (_, product) = self.record(command);
            let known = self.products.lock().unwrap().contains(&product);
            Ok(VerifyOutcome::Exited(i32::from(!known)))
        }

        fn run_elevated(&self, command: &EacCommand) -> io::Result<i32> {
            let (operation, product) = self.record(command);
            let mut products = self.products.lock().unwrap();
            match operation {
                Operation::Install if !products.contains(&product) => products.push(product),
                Operation::Uninstall => products.retain(|known| *known != product),
                _ => {}
            }
            Ok(0)
        }
    }

    const NEW_PRODUCT: &str = "6a6ba716bf3844a5a45346bf68acaf0c";

    /// A new client's game folder: its own Easy Anti-Cheat settings name its product, and its
    /// setup is beside them.
    fn new_client_folder(root: &Path) -> PathBuf {
        let folder = root.join("zerohour");
        let eac = folder.join("EasyAntiCheat");
        fs::create_dir_all(&eac).unwrap();
        fs::write(
            eac.join("Settings.json"),
            format!(r#"{{"title":"Generals Online Zero Hour","productid":"{NEW_PRODUCT}"}}"#),
        )
        .unwrap();
        fs::write(eac.join("EasyAntiCheat_EOS_Setup.exe"), "inert").unwrap();
        folder
    }

    #[test]
    fn a_clients_product_comes_from_its_own_settings() {
        let dir = tempfile::tempdir().unwrap();
        let folder = new_client_folder(dir.path());
        assert_eq!(product_id_in(&folder).as_deref(), Some(NEW_PRODUCT));
        // Upper case is the same id, and a damaged or missing file or a bad id names none.
        let settings = folder.join("EasyAntiCheat").join("Settings.json");
        fs::write(
            &settings,
            format!(r#"{{"productid":"{}"}}"#, NEW_PRODUCT.to_uppercase()),
        )
        .unwrap();
        assert_eq!(product_id_in(&folder).as_deref(), Some(NEW_PRODUCT));
        for text in [
            "{not json",
            r#"{"productid":"short"}"#,
            r#"{"title":"x"}"#,
            r#"{"productid":7}"#,
        ] {
            fs::write(&settings, text).unwrap();
            assert_eq!(product_id_in(&folder), None, "{text}");
        }
        assert_eq!(product_id_in(&dir.path().join("nothing")), None);
    }

    /// The two clients share one service but not one product: each is checked and installed by
    /// its own id, the other's registration is never touched, and removing one leaves the other.
    #[test]
    fn each_client_is_checked_and_installed_under_its_own_product() {
        let dir = tempfile::tempdir().unwrap();
        let (marker, updates) = (dir.path().join("pending.json"), dir.path().join("Updates"));
        let legacy = dir.path().join("retail");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("EasyAntiCheat_EOS_Setup.exe"), "inert").unwrap();
        let new = new_client_folder(dir.path());
        // Only the legacy product is registered, as on a machine that played the legacy client.
        let runner = SharedService::with(&[PRODUCT]);
        let service = EacService::new(
            runner.clone(),
            EacLocations {
                program_files_x86: None,
                cached_installer: dir.path().join("cache").join("EasyAntiCheat_EOS_Setup.exe"),
            },
            marker,
            PRODUCT.to_owned(),
        )
        .with_staging_root(updates)
        .with_verifier(Arc::new(|_, _| Ok(())));

        assert_eq!(service.inspect(&legacy), EacStatus::Installed);
        assert_eq!(service.inspect(&new), EacStatus::NotInstalled);
        // Installing the new client's product leaves the legacy one registered.
        assert_eq!(
            service.change(&new, true, &never_running).unwrap(),
            EacStatus::Installed
        );
        assert_eq!(service.inspect(&legacy), EacStatus::Installed);
        assert_eq!(service.inspect(&new), EacStatus::Installed);
        // Removing the legacy product leaves the new client's working.
        service.change(&legacy, false, &never_running).unwrap();
        assert_eq!(service.inspect(&legacy), EacStatus::NotInstalled);
        assert_eq!(service.inspect(&new), EacStatus::Installed);

        // Every command of the new client named its product, every command of the legacy
        // client the configured one, and nothing mixed them.
        for (operation, product) in runner.commands.lock().unwrap().iter() {
            assert!(
                [PRODUCT, NEW_PRODUCT].contains(&product.as_str()),
                "{operation:?} {product}"
            );
        }
        let installs: Vec<_> = runner
            .commands
            .lock()
            .unwrap()
            .iter()
            .filter(|(operation, _)| *operation != Operation::Verify)
            .cloned()
            .collect();
        assert_eq!(
            installs,
            [
                (Operation::Install, NEW_PRODUCT.to_owned()),
                (Operation::Uninstall, PRODUCT.to_owned())
            ]
        );
    }

    #[test]
    fn the_configured_product_is_the_new_clients_and_not_the_old_one() {
        let configured = crate::settings::config::UpdaterSettings::load_validated().unwrap();
        assert_eq!(configured.easy_anticheat.product_id, NEW_PRODUCT);
        assert_ne!(configured.easy_anticheat.product_id, LEGACY_PRODUCT);
    }

    #[test]
    fn the_old_product_is_uninstalled_only_when_it_is_registered() {
        let fx = fixture(true);
        let runner = SharedService::with(&[LEGACY_PRODUCT, NEW_PRODUCT]);
        let service = EacService::new(
            runner.clone(),
            EacLocations {
                program_files_x86: None,
                cached_installer: fx
                    .dir
                    .path()
                    .join("cache")
                    .join("EasyAntiCheat_EOS_Setup.exe"),
            },
            fx.marker.clone(),
            NEW_PRODUCT.to_owned(),
        )
        .with_staging_root(fx.dir.path().join("Updates"))
        .with_verifier(accept_all());
        assert!(
            service
                .uninstall_product(&fx.game, LEGACY_PRODUCT, &|| false)
                .unwrap()
        );
        assert!(
            !service
                .uninstall_product(&fx.game, LEGACY_PRODUCT, &|| false)
                .unwrap()
        );
        let changes: Vec<_> = runner
            .commands
            .lock()
            .unwrap()
            .iter()
            .filter(|(operation, _)| *operation != Operation::Verify)
            .cloned()
            .collect();
        assert_eq!(changes, [(Operation::Uninstall, LEGACY_PRODUCT.to_owned())]);
        assert!(
            runner
                .products
                .lock()
                .unwrap()
                .contains(&NEW_PRODUCT.to_owned())
        );
    }

    /// A service that fails verification is not run, but the change goes on with the setup of the
    /// game, else a downloaded one: only when none exists is the refusal reported.
    #[test]
    fn a_service_that_fails_verification_gives_way_to_a_setup() {
        let dir = tempfile::tempdir().unwrap();
        let (marker, updates) = (dir.path().join("pending.json"), dir.path().join("Updates"));
        let program_files = dir.path().join("pf");
        let service_dir = program_files.join("EasyAntiCheat_EOS");
        fs::create_dir_all(&service_dir).unwrap();
        fs::write(service_dir.join("EasyAntiCheat_EOS.exe"), "inert").unwrap();
        let service_with = |runner: Arc<SharedService>| {
            EacService::new(
                runner,
                EacLocations {
                    program_files_x86: Some(program_files.clone()),
                    cached_installer: dir.path().join("cache").join("EasyAntiCheat_EOS_Setup.exe"),
                },
                marker.clone(),
                PRODUCT.to_owned(),
            )
            .with_staging_root(updates.clone())
            // The installed service is signed by someone else, every other file passes.
            .with_verifier(Arc::new(|_, path| {
                if path
                    .file_name()
                    .is_some_and(|name| name == "EasyAntiCheat_EOS.exe")
                {
                    Err("signed by Someone Else".to_owned())
                } else {
                    Ok(())
                }
            }))
        };

        // The game has a setup of its own: it runs, staged, and the service does not.
        let game = new_client_folder(dir.path());
        let runner = SharedService::with(&[]);
        let status = service_with(runner.clone())
            .change(&game, true, &never_running)
            .unwrap();
        assert_eq!(status, EacStatus::Installed);
        // The first command is the elevated install: it ran the staged setup, not the service.
        let programs = runner.programs.lock().unwrap().clone();
        assert_eq!(
            programs[0].file_name().unwrap(),
            "EasyAntiCheat_EOS_Setup.exe"
        );
        assert!(programs[0].starts_with(&updates), "{programs:?}");

        // No setup in the game folder and none to download: the refusal is the answer.
        let bare = dir.path().join("bare");
        fs::create_dir_all(&bare).unwrap();
        let runner = SharedService::with(&[]);
        let error = service_with(runner.clone())
            .change(&bare, true, &never_running)
            .unwrap_err();
        assert!(
            matches!(&error, EacError::SetupRefused(detail) if detail.contains("Someone Else"))
        );
        assert!(runner.programs.lock().unwrap().is_empty());

        // A download stands in for the missing setup when installing.
        let downloaded = dir
            .path()
            .join("downloaded")
            .join("EasyAntiCheat_EOS_Setup.exe");
        fs::create_dir_all(downloaded.parent().unwrap()).unwrap();
        fs::write(&downloaded, "inert").unwrap();
        let runner = SharedService::with(&[]);
        let fetched = downloaded.clone();
        let status = service_with(runner.clone())
            .with_setup_download(Arc::new(move || Ok(fetched.clone())))
            .change(&bare, true, &never_running)
            .unwrap();
        assert_eq!(status, EacStatus::Installed);
        // Removing has nothing to fall back on when the service is refused.
        let error = service_with(SharedService::with(&[PRODUCT]))
            .change(&bare, false, &never_running)
            .unwrap_err();
        assert!(matches!(error, EacError::SetupRefused(_)));
    }

    /// B1: without the installed service, a game folder's setup is copied
    /// into a fresh staging folder below Updates and runs from there, with its working folder
    /// there. The staging folder is gone afterwards.
    #[test]
    fn an_elevated_setup_never_runs_from_the_game_folder() {
        let fake = Fake::new();
        let fx = fixture(true);
        let status = service(&fx, &fake)
            .change(&fx.game, true, &never_running)
            .unwrap();
        assert_eq!(status, EacStatus::Installed);
        let commands = fake.elevated_commands.lock().unwrap().clone();
        assert_eq!(commands.len(), 1);
        let (command, existed) = &commands[0];
        let updates = fx.dir.path().join("Updates");
        assert!(*existed, "the staged setup existed while it ran");
        assert!(!command.program.starts_with(&fx.game), "{command:?}");
        assert!(!command.working_dir.starts_with(&fx.game), "{command:?}");
        assert!(command.program.starts_with(&updates), "{command:?}");
        assert_eq!(command.working_dir, command.program.parent().unwrap());
        assert!(
            !command.working_dir.exists(),
            "the staging folder is deleted"
        );
        // The game folder's setup itself is left as it was.
        assert!(fx.game.join("EasyAntiCheat_EOS_Setup.exe").is_file());
    }

    /// B1: an unsigned setup from the game folder is refused, and nothing runs elevated.
    #[test]
    fn an_unsigned_game_folder_setup_is_refused() {
        let fake = Fake::new();
        let fx = fixture(true);
        let result = unverified_service(&fx, &fake).change(&fx.game, true, &never_running);
        assert!(
            matches!(result, Err(EacError::SetupRefused(_))),
            "{result:?}"
        );
        assert!(fake.elevated_commands.lock().unwrap().is_empty());
        assert!(fake.calls().is_empty());
        let updates = fx.dir.path().join("Updates");
        assert!(fs::read_dir(&updates).map_or(true, |mut d| d.next().is_none()));
    }

    /// With no setup to run, the installed service runs in place (working folder beside it), after
    /// its signature was checked on that path. A failed check refuses.
    #[test]
    fn the_installed_service_runs_in_place_after_its_check() {
        let fake = Fake::new();
        let fx = fixture(false);
        let program_files = fx.dir.path().join("Program Files (x86)");
        let service_exe = program_files
            .join("EasyAntiCheat_EOS")
            .join("EasyAntiCheat_EOS.exe");
        fs::create_dir_all(service_exe.parent().unwrap()).unwrap();
        fs::write(&service_exe, "service").unwrap();
        let checked: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
        let seen = checked.clone();
        let mut svc = service(&fx, &fake).with_verifier(Arc::new(move |_, path| {
            seen.lock().unwrap().push(path.to_path_buf());
            Ok(())
        }));
        svc.locations.program_files_x86 = Some(program_files.clone());
        svc.change(&fx.game, true, &never_running).unwrap();
        let commands = fake.elevated_commands.lock().unwrap().clone();
        assert_eq!(commands[0].0.program, service_exe);
        assert_eq!(commands[0].0.working_dir, service_exe.parent().unwrap());
        assert_eq!(*checked.lock().unwrap(), std::slice::from_ref(&service_exe));
        let mut svc = service(&fx, &fake).with_verifier(Arc::new(|_, _| Err("unsigned".into())));
        svc.locations.program_files_x86 = Some(program_files);
        assert!(matches!(
            svc.change(&fx.game, true, &never_running),
            Err(EacError::SetupRefused(_))
        ));
        assert_eq!(fake.elevated_commands.lock().unwrap().len(), 1);
    }

    fn never_running() -> bool {
        false
    }

    /// An outdated installed service only marks a product as installed and does not know the
    /// verify command, so an install and the check after it run the setup of the game instead.
    #[test]
    fn an_install_runs_the_setup_before_an_outdated_service() {
        let fx = fixture(true);
        let program_files = fx.dir.path().join("Program Files (x86)");
        let service_exe = program_files
            .join("EasyAntiCheat_EOS")
            .join("EasyAntiCheat_EOS.exe");
        fs::create_dir_all(service_exe.parent().unwrap()).unwrap();
        fs::write(&service_exe, "outdated service").unwrap();
        let runner = SharedService::with(&[]);
        let mut svc = EacService::new(
            runner.clone(),
            EacLocations {
                program_files_x86: Some(program_files),
                cached_installer: fx
                    .dir
                    .path()
                    .join("cache")
                    .join("EasyAntiCheat_EOS_Setup.exe"),
            },
            fx.marker.clone(),
            PRODUCT.to_owned(),
        )
        .with_staging_root(fx.dir.path().join("Updates"));
        svc.verifier = accept_all();
        assert_eq!(
            svc.change(&fx.game, true, &never_running).unwrap(),
            EacStatus::Installed
        );
        let programs = runner.programs.lock().unwrap().clone();
        assert!(!programs.is_empty());
        for program in &programs {
            assert_eq!(
                program.file_name().unwrap(),
                "EasyAntiCheat_EOS_Setup.exe",
                "{programs:?}"
            );
        }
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

    /// The setup the elevated helper runs is held open so it cannot be changed, renamed or
    /// deleted, and an unsigned file fails verification.
    #[cfg(windows)]
    #[test]
    fn a_locked_setup_denies_writes_and_an_unsigned_one_fails_verification() {
        let dir = tempfile::tempdir().unwrap();
        let setup = dir.path().join("EasyAntiCheat_EOS_Setup.exe");
        std::fs::write(&setup, b"MZ inert test fixture, not signed").unwrap();
        let locked = open_locked(&setup).unwrap();
        let write = std::fs::OpenOptions::new().write(true).open(&setup);
        // ERROR_SHARING_VIOLATION.
        assert_eq!(write.unwrap_err().raw_os_error(), Some(32));
        assert!(std::fs::remove_file(&setup).is_err());
        assert_eq!(
            verify_setup_signature(&locked, &setup),
            Err(SETUP_NOT_VERIFIED.to_owned())
        );
        drop(locked);
        assert!(std::fs::OpenOptions::new().write(true).open(&setup).is_ok());
    }

    /// E1: after the lock, a junction anywhere from the root down to the setup refuses it. A junction
    /// could be recreated to point at other bytes under the same path. Plain paths pass, and a setup
    /// outside the root never does.
    #[test]
    fn a_junction_on_the_setup_path_is_refused_after_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging");
        let real = dir.path().join("real");
        fs::create_dir_all(staging.join("plain")).unwrap();
        fs::create_dir_all(&real).unwrap();
        fs::write(staging.join("plain").join("setup.exe"), "plain").unwrap();
        fs::write(real.join("setup.exe"), "behind a junction").unwrap();
        assert!(plain_below(
            &staging,
            &staging.join("plain").join("setup.exe")
        ));
        assert!(!plain_below(&staging, &real.join("setup.exe")));
        let payload = staging.join("payload");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&payload)
            .arg(&real)
            .output()
            .is_ok_and(|o| o.status.success());
        if !made {
            eprintln!("skipped: cannot create a directory junction here");
            return;
        }
        let setup = payload.join("setup.exe");
        let locked = open_locked(&setup).unwrap();
        assert!(!plain_below(&staging, &setup));
        // The junction itself as the root is refused too.
        assert!(!plain_below(&payload, &setup));
        drop(locked);
        fs::remove_dir(&payload).unwrap();
    }

    /// S-EAC: the setup's leaf signer is `EasyAntiCheat Oy` (read from a real setup). The
    /// comparison is exact, and the timestamp or issuing certificates' names never pass.
    #[test]
    fn the_expected_signer_is_easyanticheat_oy_exactly() {
        let setup = Path::new(r"C:\S\eac\EasyAntiCheat_EOS_Setup.exe");
        assert_eq!(SETUP_SIGNER, "EasyAntiCheat Oy");
        assert_eq!(check_signer(Some("EasyAntiCheat Oy"), setup), Ok(()));
        for other in [
            "Epic Games Inc.",
            "EasyAntiCheat Oy Ltd",
            " EasyAntiCheat Oy",
            "easyanticheat oy",
            "DigiCert SHA256 RSA4096 Timestamp Responder 2025 1",
            "GlobalSign GCC R45 EV CodeSigning CA 2020",
            "GlobalSign Code Signing Root R45",
            "",
        ] {
            assert!(check_signer(Some(other), setup).is_err(), "{other}");
        }
        assert!(check_signer(None, setup).is_err());
    }

    /// The installed service (`EasyAntiCheat_EOS.exe`, which Repair and the helper run when it
    /// exists) is signed by `Epic Games Inc.` (read from a real install, DigiCert Trusted G4 Code
    /// Signing CA), not by the setup's signer: each file kind has its own exact signer, neither
    /// accepts the other's, and any other file name is refused.
    #[test]
    fn the_installed_service_has_its_own_exact_signer() {
        let service = Path::new(r"C:\PF\EasyAntiCheat_EOS\EasyAntiCheat_EOS.exe");
        assert_eq!(SERVICE_SIGNERS, ["Epic Games Inc.", "EasyAntiCheat Oy"]);
        assert_eq!(check_signer(Some("Epic Games Inc."), service), Ok(()));
        // An older service is signed by the setup's signer, and is accepted all the same.
        assert_eq!(check_signer(Some("EasyAntiCheat Oy"), service), Ok(()));
        // The setup keeps its one signer: the service's other signer does not pass for it.
        let setup = Path::new(r"C:\S\eac\EasyAntiCheat_EOS_Setup.exe");
        assert!(check_signer(Some("Epic Games Inc."), setup).is_err());
        assert_eq!(
            check_signer(
                Some("Epic Games Inc."),
                &service.with_file_name("easyanticheat_eos.EXE")
            ),
            Ok(())
        );
        for other in [
            "Epic Games, Inc.",
            "epic games inc.",
            "easyanticheat oy",
            "EasyAntiCheat Oy Ltd",
            "Someone Else",
            "",
        ] {
            assert!(check_signer(Some(other), service).is_err(), "{other}");
        }
        assert!(
            check_signer(Some("Someone Else"), service)
                .unwrap_err()
                .contains("Epic Games Inc. or EasyAntiCheat Oy")
        );
        for name in [
            "Setup.exe",
            "EasyAntiCheat_EOS.exe.bak",
            "EpicGamesLauncher.exe",
        ] {
            let other = service.with_file_name(name);
            assert!(
                check_signer(Some("Epic Games Inc."), &other).is_err(),
                "{name}"
            );
            assert!(
                check_signer(Some("EasyAntiCheat Oy"), &other).is_err(),
                "{name}"
            );
        }
    }
}
