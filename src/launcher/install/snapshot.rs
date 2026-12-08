use super::AREA;
use crate::platform::{fsutil, log};
use std::{fs, io, path::PathBuf};

/// Keeps each file's bytes, or its absence, so a failed step can put it back.
pub(super) struct Snapshot(Vec<(PathBuf, Option<Vec<u8>>)>);

impl Snapshot {
    pub(super) fn take(files: &[PathBuf]) -> io::Result<Self> {
        let mut saved = Vec::new();
        for path in files {
            let bytes = match fs::read(path) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            saved.push((path.clone(), bytes));
        }
        Ok(Self(saved))
    }

    pub(super) fn restore(&self) {
        for (path, bytes) in &self.0 {
            let restored = match bytes {
                Some(bytes) => fsutil::atomic_write(path, bytes),
                None => match fs::remove_file(path) {
                    Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                    _ => Ok(()),
                },
            };
            if let Err(error) = restored {
                log::error(
                    AREA,
                    &format!("Could not restore {}", path.display()),
                    &error,
                );
            }
        }
    }
}
