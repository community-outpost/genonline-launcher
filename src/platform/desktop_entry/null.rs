//! No entry: the system takes the window's icon and name from the installed program.

use super::DesktopEntry;
use std::{io, path::Path};

pub struct NullDesktopEntry;

impl DesktopEntry for NullDesktopEntry {
    fn write(&self, _program: &Path, _listed: bool) -> io::Result<()> {
        Ok(())
    }

    fn remove(&self) -> io::Result<()> {
        Ok(())
    }
}
