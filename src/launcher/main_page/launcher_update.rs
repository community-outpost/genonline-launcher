use crate::updater::selfupdate::{FailureKind, Version};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LauncherStage {
    Downloading {
        received: u64,
        total: u64,
    },
    /// Checking the signature and the version of the downloaded launcher.
    Verifying,
    /// The replacing copy started, and this launcher closes when `seconds` reaches 0.
    Restarting {
        seconds: u8,
    },
}

/// The seconds to wait after starting the replacing copy, which itself waits up to 60 s for this process to exit.
pub const RESTART_COUNTDOWN: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LauncherAction {
    Update,
    Retry,
    RestartNow,
}

/// The launcher's own update, which is required before any game update check, Repair, runtime install or Play.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LauncherUpdate {
    /// Not checked (before the first check, or skipped while the game runs).
    Idle,
    /// The release manifest is being read: everything else waits.
    Checking,
    UpToDate,
    /// The release manifest could not be loaded or is invalid, so nothing is blocked and the game's own offline rules apply.
    Unavailable,
    /// A newer launcher waits while the game runs, and starts with the next check or a click.
    Required(Version),
    Updating {
        version: Version,
        stage: LauncherStage,
    },
    /// The last attempt failed and is not retried automatically, so Retry starts it again.
    Failed {
        version: Version,
        reason: FailureKind,
    },
}
