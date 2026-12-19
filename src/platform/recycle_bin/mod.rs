//! The system bin: deleted replays and maps go there, so the player can restore them.

mod null;

pub use null::NullRecycleBin;

use std::{fs, io, path::Path};

/// Moves files and folders to the system bin. Nothing is asked or shown, since the launcher asks
/// first.
pub trait RecycleBin {
    /// Moves the item at `path` to the bin. [`Self::recycle_file`] and [`Self::recycle_folder`]
    /// have already checked what it is.
    fn recycle(&self, path: &Path) -> io::Result<()>;

    /// Moves a file to the bin. Only a regular file is moved.
    fn recycle_file(&self, path: &Path) -> io::Result<()> {
        if !is_regular_file(path) {
            return Err(not_found("The file does not exist"));
        }
        self.recycle(path)
    }

    /// Moves a folder with everything in it to the bin. A link is never followed: only a real
    /// folder is moved.
    fn recycle_folder(&self, path: &Path) -> io::Result<()> {
        if !is_real_folder(path) {
            return Err(not_found("The folder does not exist"));
        }
        self.recycle(path)
    }
}

fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file())
}

fn is_real_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
        && !crate::platform::junction::is_link(path)
}

fn not_found(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, path::PathBuf};

    #[derive(Default)]
    struct RecordingBin {
        recycled: RefCell<Vec<PathBuf>>,
    }

    impl RecycleBin for RecordingBin {
        fn recycle(&self, path: &Path) -> io::Result<()> {
            self.recycled.borrow_mut().push(path.to_path_buf());
            Ok(())
        }
    }

    #[test]
    fn only_a_regular_file_reaches_the_bin_as_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Last Replay.rep");
        fs::write(&file, b"GENREP").unwrap();
        let bin = RecordingBin::default();

        bin.recycle_file(&file).unwrap();
        let missing = bin.recycle_file(&dir.path().join("nope.rep")).unwrap_err();
        let folder = bin.recycle_file(dir.path()).unwrap_err();

        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
        assert_eq!(folder.kind(), io::ErrorKind::NotFound);
        assert_eq!(*bin.recycled.borrow(), [file]);
    }

    #[test]
    fn only_a_real_folder_reaches_the_bin_as_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let map = dir.path().join("My Map");
        fs::create_dir(&map).unwrap();
        let file = dir.path().join("My Map.map");
        fs::write(&file, b"map").unwrap();
        let bin = RecordingBin::default();

        bin.recycle_folder(&map).unwrap();
        let missing = bin.recycle_folder(&dir.path().join("nope")).unwrap_err();
        let not_a_folder = bin.recycle_folder(&file).unwrap_err();

        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
        assert_eq!(not_a_folder.kind(), io::ErrorKind::NotFound);
        assert_eq!(*bin.recycled.borrow(), [map]);
    }

    #[test]
    fn the_null_bin_refuses_everything() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Last Replay.rep");
        fs::write(&file, b"GENREP").unwrap();

        let error = NullRecycleBin.recycle_file(&file).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert!(file.exists());
    }
}
