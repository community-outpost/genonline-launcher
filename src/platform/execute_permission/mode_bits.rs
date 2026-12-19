//! POSIX mode bits: a file runs when one of its execute bits is set.

use crate::platform::execute_permission::ExecutePermission;
use std::{fs, io, os::unix::fs::PermissionsExt, path::Path};

const EXECUTE_BITS: u32 = 0o111;
const READ_BITS: u32 = 0o444;
/// From a read bit to the execute bit of the same class: owner, group, others.
const READ_TO_EXECUTE_SHIFT: u32 = 2;

pub struct ModeBitsExecutePermission;

impl ExecutePermission for ModeBitsExecutePermission {
    fn is_executable(&self, path: &Path) -> io::Result<bool> {
        Ok(fs::metadata(path)?.permissions().mode() & EXECUTE_BITS != 0)
    }

    /// Every class that may read the file may also run it, the way `chmod +x` does under the usual umask.
    fn allow_execute(&self, path: &Path) -> io::Result<()> {
        let mut permissions = fs::metadata(path)?.permissions();
        let mode = permissions.mode();
        permissions.set_mode(mode | ((mode & READ_BITS) >> READ_TO_EXECUTE_SHIFT));
        fs::set_permissions(path, permissions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_with_mode(dir: &tempfile::TempDir, mode: u32) -> std::path::PathBuf {
        let path = dir.path().join("client");
        fs::write(&path, b"program").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    fn permission_bits(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn a_plain_file_does_not_run_until_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let path = file_with_mode(&dir, 0o644);
        let permission = ModeBitsExecutePermission;

        assert!(!permission.is_executable(&path).unwrap());
        permission.allow_execute(&path).unwrap();

        assert!(permission.is_executable(&path).unwrap());
        assert_eq!(permission_bits(&path), 0o755);
    }

    #[test]
    fn only_the_classes_that_read_the_file_may_run_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = file_with_mode(&dir, 0o600);

        ModeBitsExecutePermission.allow_execute(&path).unwrap();

        assert_eq!(permission_bits(&path), 0o700);
    }

    #[test]
    fn a_missing_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");

        assert!(ModeBitsExecutePermission.is_executable(&missing).is_err());
        assert!(ModeBitsExecutePermission.allow_execute(&missing).is_err());
    }
}
