use crate::platform::vcruntime::RuntimeAction;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeStage {
    Downloading {
        received: u64,
        total: u64,
    },
    Verifying,
    /// The UAC prompt for the helper is open.
    WaitingForPermission,
    /// The helper runs the Microsoft installer, and the launcher is about to close.
    Applying,
}

/// The Visual C++ runtime part of the home, installed through the elevated helper only after a click.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeState {
    /// Not looked at yet: nothing is offered.
    Unknown,
    Ready,
    /// Missing, or older than the pinned minimum. `failure` is the last attempt's error text.
    Needed {
        outdated: bool,
        failure: Option<String>,
    },
    /// A runtime-only installation runs (started from the home or from Troubleshooting).
    Installing {
        stage: RuntimeStage,
        action: RuntimeAction,
        /// What the state was before, to go back to it when the attempt fails.
        outdated: bool,
    },
}

impl RuntimeState {
    pub fn needed(&self) -> bool {
        matches!(self, Self::Needed { .. })
    }

    pub fn installing(&self) -> bool {
        matches!(self, Self::Installing { .. })
    }
}
