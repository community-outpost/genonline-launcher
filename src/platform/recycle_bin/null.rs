//! No bin, so nothing is deleted.

use super::RecycleBin;
use std::{io, path::Path};

pub struct NullRecycleBin;

impl RecycleBin for NullRecycleBin {
    fn recycle(&self, _path: &Path) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "There is no bin on this system",
        ))
    }
}
