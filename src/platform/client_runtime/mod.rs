//! The runtime the client needs from the system, which the launcher checks and installs.

mod null;

pub use null::NullClientRuntime;

use crate::platform::vcruntime::{RuntimeStatus, RuntimeVersion};

pub trait ClientRuntime {
    /// `None` when the client needs no runtime on this system: there is nothing to check, offer or show.
    fn status(&self, minimum: RuntimeVersion) -> Option<RuntimeStatus>;
}
