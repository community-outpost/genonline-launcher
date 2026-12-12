//! How the launcher's own program is installed on this system.

/// Where the installed launcher runs from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LauncherInstall {
    /// The program runs where the player keeps it, such as an app in Applications. Setup copies
    /// nothing and writes no uninstall entry, a start never hands off to another copy, and the
    /// launcher counts as installed once setup was completed.
    InPlace,
    /// Setup copies the running program into the data root (`AppPaths::installed_exe`) and writes
    /// the Apps & features entry. A start from anywhere else hands off to that copy or replaces it.
    DataRootCopy,
}
