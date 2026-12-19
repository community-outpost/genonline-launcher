//! The runtime the client needs from the system, which the launcher checks and installs.

mod null;

pub use null::NullClientRuntime;

use crate::platform::vcruntime::{RuntimeReading, RuntimeVersion};
use std::path::Path;

pub trait ClientRuntime {
    /// `None` when the client needs no runtime on this system: there is nothing to check, offer or show.
    /// `game_dir` is the folder of the client exe, whose own runtime files the system loads first.
    fn reading(&self, minimum: RuntimeVersion, game_dir: Option<&Path>) -> Option<RuntimeReading>;
}
