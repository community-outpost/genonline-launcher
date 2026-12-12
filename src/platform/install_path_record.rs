//! Where the launcher records the Zero Hour folder that setup chose.

/// The record of the Zero Hour folder on this system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallPathRecord {
    /// `install-path.txt` in the data root.
    DataRootFile,
    /// The `InstallPath` value of `HKCU\Software\GeneralsOnline`.
    RegistryValue,
}
