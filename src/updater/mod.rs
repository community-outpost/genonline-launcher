//! Game content updater (`LauncherUpdateService`).
//!
//! The flow is split between two processes:
//!
//! 1. The UI process (`asInvoker`) fetches the CDN manifest with fallback (`client`), asks the
//!    server version gate for the approved executable CRC, decides whether an update is required
//!    (`check`), downloads and verifies the package, extracts it safely into a staging folder and
//!    copies itself next to it as `helper\genonline_launcher.exe` (`prepare`), then starts that copy elevated
//!    through `runas` (`helper::Elevator`) and exits.
//! 2. The helper (`genonline_launcher.exe --apply-update ...`) waits for the UI to exit and applies the staged
//!    files (`apply`): delete rules, files a previous release owned, atomic copies, the optional Easy
//!    Anti-Cheat setup, `settings.json`, the inventory and the version marker last. It then
//!    relaunches the launcher.
//!
//! Deliberate deviation: every change the helper makes to the game folder and the Documents
//! folder goes through a write-ahead rollback journal (`journal`). A failure, or a helper that is
//! killed and restarted, restores the previous installation exactly.

pub mod apply;
pub mod check;
pub mod client;
pub mod diskspace;
pub mod extract;
pub mod helper;
pub mod inprocess;
pub mod jobpipe;
pub mod journal;
pub mod manifest;
pub mod pack;
pub mod plan;
pub mod prepare;
pub mod result;
pub mod runtime;
pub mod selfupdate;

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::Notify;

/// `<destination>.partial`, where a download is kept until it is verified.
pub(crate) fn partial_path(destination: &std::path::Path) -> std::path::PathBuf {
    let mut name = destination.as_os_str().to_owned();
    name.push(".partial");
    name.into()
}

pub use check::update_required;
pub use client::{ManifestCheck, Sources, UpdateClient};
pub use manifest::UpdateManifest;

pub const AREA: &str = "Updater";

/// Everything that can stop an update. The UI turns these into short sentences (`text`).
#[derive(Debug)]
pub enum UpdateError {
    /// None of the manifest sources answered with a valid manifest.
    ManifestUnavailable(String),
    InvalidManifest(String),
    /// The package could not be downloaded from any source.
    Download(String),
    /// Length or SHA-256 of the downloaded package does not match the manifest.
    Verification(String),
    /// The Visual C++ runtime files are damaged and the registry lists a newer runtime than the pinned package, which cannot repair them.
    RuntimeNewerThanPackage {
        installed: String,
        package: String,
    },
    /// The archive contains an entry that would leave its folder, a link, or a duplicate.
    UnsafeArchive(String),
    /// A destination is outside its root or passes through a file-system link.
    UnsafePath(String),
    /// The user cancelled the download.
    Cancelled,
    /// "Close Zero Hour before installing game files."
    GameRunning,
    /// The UAC prompt was declined (Win32 error 1223).
    UacCancelled,
    /// The elevated helper could not be started.
    HelperStart(io::Error),
    /// Another update is being applied right now (the update lock is held).
    Busy,
    /// The Easy Anti-Cheat setup failed during an update.
    AntiCheat(String),
    Io(io::Error),
    /// The helper was started with invalid arguments.
    InvalidArguments(String),
    /// The Zero Hour folder an update writes to is not known (an empty `--target`).
    NoGameFolder,
    /// The journal of an interrupted update cannot be used (corrupt, written for other folders,
    /// or refused): no recovery can undo it, only a repair that sets it aside.
    JournalUnusable(String),
    /// A volume ran full while downloading, extracting or applying.
    DiskFull(String),
    /// The free-space check before the download: `volume` (`C:`) has `free` of the `needed`
    /// bytes.
    NotEnoughSpace {
        volume: String,
        needed: u64,
        free: u64,
    },
}

/// Bytes as mebibytes with one decimal ("179.2").
fn mebibytes(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let value = bytes as f64 / 1024.0 / 1024.0;
    format!("{value:.1}")
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ManifestUnavailable(detail) => write!(
                f,
                "None of the configured update manifests could be loaded ({detail})"
            ),
            Self::InvalidManifest(detail) => {
                write!(f, "The update manifest contains invalid values ({detail})")
            }
            Self::Download(detail) => write!(
                f,
                "The update package could not be downloaded from any configured asset source ({detail})"
            ),
            Self::Verification(detail) => write!(f, "{detail}"),
            Self::RuntimeNewerThanPackage { installed, package } => write!(
                f,
                "The installed Visual C++ runtime {installed} is newer than the package {package} and its files are damaged"
            ),
            Self::UnsafeArchive(detail) => {
                write!(f, "The update archive contains an unsafe path: {detail}")
            }
            Self::UnsafePath(detail) => write!(f, "An update path is unsafe: {detail}"),
            Self::Cancelled => write!(f, "The update was cancelled"),
            Self::GameRunning => write!(f, "Close Zero Hour before installing game files."),
            Self::UacCancelled => write!(f, "Administrator permission was declined."),
            Self::HelperStart(error) => {
                write!(f, "The update helper could not be started: {error}")
            }
            Self::Busy => write!(f, "Another update is being installed."),
            Self::AntiCheat(detail) => write!(f, "{detail}"),
            Self::Io(error) => write!(f, "{error}"),
            Self::InvalidArguments(detail) => write!(f, "{detail}"),
            Self::NoGameFolder => write!(f, "The Zero Hour folder is not known."),
            Self::JournalUnusable(detail) => {
                write!(f, "The update journal cannot be used: {detail}")
            }
            Self::DiskFull(detail) => write!(f, "The disk is full: {detail}"),
            Self::NotEnoughSpace {
                volume,
                needed,
                free,
            } => write!(
                f,
                "Not enough free space on {volume}: {} MB needed, {} MB free",
                mebibytes(*needed),
                mebibytes(*free)
            ),
        }
    }
}

impl std::error::Error for UpdateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::HelperStart(error) | Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for UpdateError {
    fn from(error: io::Error) -> Self {
        if diskspace::is_disk_full(&error) {
            Self::DiskFull(error.to_string())
        } else {
            Self::Io(error)
        }
    }
}

/// A cancellation flag that async code can also wait on.
#[derive(Clone, Default)]
pub struct Cancel(Arc<CancelInner>);

#[derive(Default)]
struct CancelInner {
    flag: AtomicBool,
    notify: Notify,
}

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.flag.store(true, Ordering::SeqCst);
        self.0.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.flag.load(Ordering::SeqCst)
    }

    pub async fn cancelled(&self) {
        loop {
            // Registered before the check, so a concurrent `cancel` is never missed.
            let notified = self.0.notify.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }

    pub fn check(&self) -> Result<(), UpdateError> {
        if self.is_cancelled() {
            Err(UpdateError::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// What the UI shows while an update is prepared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    Downloading {
        received: u64,
        total: u64,
    },
    /// Hashing the package and extracting it.
    Verifying,
    /// The UAC prompt is open.
    WaitingForPermission,
}

/// `SanitizePathSegment`: characters that are invalid in a Windows file name become `_`.
pub fn sanitize_path_segment(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '"' | '<' | '>' | '|' | ':' | '*' | '?' | '\\' | '/') {
                '_'
            } else {
                c
            }
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod testkit;

#[cfg(test)]
mod flow_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_segments_are_sanitised() {
        assert_eq!(sanitize_path_segment("123456_QFE2"), "123456_QFE2");
        assert_eq!(
            sanitize_path_segment("a/b\\c:d*e?\"<>|\u{1}"),
            "a_b_c_d_e______"
        );
    }

    #[tokio::test]
    async fn cancel_wakes_waiters() {
        let cancel = Cancel::new();
        let waiter = {
            let cancel = cancel.clone();
            tokio::spawn(async move { cancel.cancelled().await })
        };
        tokio::task::yield_now().await;
        assert!(cancel.check().is_ok());
        cancel.cancel();
        waiter.await.unwrap();
        assert!(matches!(cancel.check(), Err(UpdateError::Cancelled)));
        cancel.cancelled().await;
    }

    #[test]
    fn a_full_disk_is_never_a_plain_io_error() {
        let full: UpdateError = io::Error::from_raw_os_error(112).into();
        assert!(matches!(full, UpdateError::DiskFull(_)), "{full:?}");
        assert!(full.to_string().starts_with("The disk is full: "));
        let handle_full: UpdateError = io::Error::from_raw_os_error(39).into();
        assert!(matches!(handle_full, UpdateError::DiskFull(_)));
        let denied: UpdateError = io::Error::from(io::ErrorKind::PermissionDenied).into();
        assert!(matches!(denied, UpdateError::Io(_)));
    }
}
