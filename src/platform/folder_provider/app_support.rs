//! `~/Library/Application Support`, where the macOS game client keeps both its `genonline` folder
//! (`GenOnlineClientFile::RootFolder`) and its user data folder (`GlobalData::BuildUserDataPath`).
//! It stands in for Documents and Local AppData, so the launcher finds the files the client reads.

use crate::platform::folder_provider::FolderProvider;
use std::path::PathBuf;

pub struct AppSupportFolderProvider;

impl AppSupportFolderProvider {
    fn application_support() -> Option<PathBuf> {
        let home = std::env::var_os("HOME").filter(|home| !home.is_empty())?;
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Application Support"),
        )
    }
}

impl FolderProvider for AppSupportFolderProvider {
    fn documents(&self) -> Option<PathBuf> {
        Self::application_support()
    }

    fn local_app_data(&self) -> Option<PathBuf> {
        Self::application_support()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "reads the real machine's home folder"]
    fn application_support_resolves() {
        let folder = AppSupportFolderProvider.documents().unwrap();
        assert!(folder.is_absolute());
        assert!(folder.ends_with("Library/Application Support"));
        assert_eq!(AppSupportFolderProvider.local_app_data(), Some(folder));
    }
}
