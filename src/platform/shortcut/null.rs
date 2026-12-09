//! No shortcuts: setup offers none, and nothing is written or read.

use super::{Place, ShortcutWriter};
use std::{
    io,
    path::{Path, PathBuf},
};

pub struct NullShortcuts;

impl ShortcutWriter for NullShortcuts {
    fn write(&self, _place: Place, _target: &Path) -> io::Result<PathBuf> {
        Err(unsupported())
    }

    fn path(&self, _place: Place) -> Option<PathBuf> {
        None
    }

    fn target(&self, _link: &Path) -> io::Result<Option<PathBuf>> {
        Err(unsupported())
    }

    fn write_at(&self, _link: &Path, _target: &Path) -> io::Result<()> {
        Err(unsupported())
    }

    fn write_link(&self, _link: &Path, _target: &Path) -> io::Result<()> {
        Err(unsupported())
    }

    fn link_folders(&self) -> Vec<PathBuf> {
        Vec::new()
    }
}

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "There are no shortcuts on this system",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_place_is_offered_and_nothing_is_written() {
        let target = Path::new("genonline_launcher");
        assert!(!NullShortcuts.has_places());
        assert!(NullShortcuts.link_folders().is_empty());
        assert_eq!(
            NullShortcuts
                .write(Place::Desktop, target)
                .unwrap_err()
                .kind(),
            io::ErrorKind::Unsupported
        );
        assert!(NullShortcuts.write_link(Path::new("link"), target).is_err());
    }
}
