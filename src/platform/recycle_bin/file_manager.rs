//! The Trash through Foundation: `NSFileManager trashItemAtURL:resultingItemURL:error:`.

use crate::platform::recycle_bin::RecycleBin;
use objc2_foundation::{NSFileManager, NSURL};
use std::{io, path::Path};

pub struct FileManagerRecycleBin;

impl RecycleBin for FileManagerRecycleBin {
    fn recycle(&self, path: &Path) -> io::Result<()> {
        let url = if path.is_dir() {
            NSURL::from_directory_path(path)
        } else {
            NSURL::from_file_path(path)
        };
        let url = url.ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "The path is not a file URL")
        })?;
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|error| io::Error::other(error.localizedDescription().to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "moves a temporary file and folder into the real Trash of this machine"]
    fn a_file_and_a_folder_go_to_the_trash() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Last Replay.rep");
        std::fs::write(&file, b"GENREP").unwrap();
        let map = dir.path().join("My Map");
        std::fs::create_dir(&map).unwrap();
        std::fs::write(map.join("My Map.map"), b"map").unwrap();
        let bin = FileManagerRecycleBin;

        bin.recycle_file(&file).unwrap();
        bin.recycle_folder(&map).unwrap();

        assert!(!file.exists());
        assert!(!map.exists());
        assert_eq!(
            bin.recycle_file(&file).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
}
