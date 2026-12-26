//! The launcher's entry in the desktop's app menu. A Linux desktop takes a window's icon and name
//! from the entry named like the window's app id. Windows takes both from the program, and macOS
//! from its app bundle.

mod null;

pub use null::NullDesktopEntry;

use std::{io, path::Path};

/// The app id of the launcher's window (its class under X11), which names the entry.
pub const APP_ID: &str = "online.generals.Launcher";

pub trait DesktopEntry {
    /// Writes or replaces the entry that starts `program`. The app menu shows it when `listed`,
    /// and otherwise it only gives the window its icon and name.
    fn write(&self, program: &Path, listed: bool) -> io::Result<()>;

    /// Removes what [`write`](Self::write) wrote, where it is there.
    fn remove(&self) -> io::Result<()>;
}
