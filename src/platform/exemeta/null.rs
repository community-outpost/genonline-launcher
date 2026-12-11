//! The programs of this system carry no build identity the launcher can read.

use super::{ExeInfo, ExeMeta};
use std::{io, path::Path};

pub struct NullExeMeta;

impl ExeMeta for NullExeMeta {
    fn read(&self, _exe: &Path) -> io::Result<ExeInfo> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "The programs of this system carry no build identity",
        ))
    }
}
