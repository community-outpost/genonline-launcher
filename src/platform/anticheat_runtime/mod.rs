//! How Easy Anti-Cheat protects the client on this system: what Play starts for a protected game,
//! and whether a system service has to be installed first.

mod null;

pub use null::NullAntiCheatRuntime;

use crate::game::detect::Game;
use std::{ffi::OsString, path::PathBuf};

/// The Easy Anti-Cheat bootstrapper beside the client, which starts the client with the
/// arguments that follow its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProtectedStart {
    /// The bootstrapper, relative to the client folder.
    pub program: PathBuf,
    /// The arguments of the bootstrapper itself, before the game arguments.
    pub args: Vec<OsString>,
}

pub trait AntiCheatRuntime {
    /// The protected start of `game`, or `None` when this system has no Easy Anti-Cheat.
    fn protected_start(&self, game: Game) -> Option<ProtectedStart>;

    /// Easy Anti-Cheat protects a start only after its service is installed on the system.
    fn needs_service(&self) -> bool;
}
