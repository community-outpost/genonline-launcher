//! No execute permission on this system: any file may run, so there is nothing to read or grant.

use super::ExecutePermission;
use std::{io, path::Path};

pub struct NullExecutePermission;

impl ExecutePermission for NullExecutePermission {
    fn is_executable(&self, _path: &Path) -> io::Result<bool> {
        Ok(false)
    }

    fn allow_execute(&self, _path: &Path) -> io::Result<()> {
        Ok(())
    }
}
