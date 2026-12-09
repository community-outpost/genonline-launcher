//! The permission to run a file as a program. A release marks its programs in the manifest, the
//! publisher reads the mark from the stage folder and the install grants it.

mod null;

pub use null::NullExecutePermission;

use std::{io, path::Path};

pub trait ExecutePermission {
    /// Whether `path` may run as a program.
    fn is_executable(&self, path: &Path) -> io::Result<bool>;

    /// Lets `path` run as a program.
    fn allow_execute(&self, path: &Path) -> io::Result<()>;
}
