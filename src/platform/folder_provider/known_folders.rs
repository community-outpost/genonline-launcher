//! The Windows shell's known folders: `SHGetKnownFolderPath` honours OneDrive-redirected and
//! non-ASCII Documents paths, unlike `%USERPROFILE%\Documents`. The game's registry key names its
//! folder in Documents.

use crate::platform::{
    folder_provider::FolderProvider,
    registry::{Hive, View, read_string},
    shortcut::known_folder,
};
use std::path::PathBuf;
use windows_sys::Win32::UI::Shell::{FOLDERID_Documents, FOLDERID_LocalAppData};

/// Where the game reads the name of its user data folder from: the current user's value first,
/// then the machine's (`GetStringFromRegistry` of the client).
const GAME_REGISTRY_KEY: &str =
    r"SOFTWARE\Electronic Arts\EA Games\Command and Conquer Generals Zero Hour";
const USER_DATA_LEAF_VALUE: &str = "UserDataLeafName";

pub struct KnownFolderProvider;

impl FolderProvider for KnownFolderProvider {
    fn documents(&self) -> Option<PathBuf> {
        if let Some(path) = known_folder(&FOLDERID_Documents) {
            return Some(path);
        }
        std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Documents"))
    }

    fn local_app_data(&self) -> Option<PathBuf> {
        if let Some(path) = known_folder(&FOLDERID_LocalAppData) {
            return Some(path);
        }
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    }

    fn user_data_leaf(&self) -> Option<String> {
        [Hive::CurrentUser, Hive::LocalMachine]
            .into_iter()
            .find_map(|hive| {
                read_string(
                    hive,
                    View::Registry32,
                    GAME_REGISTRY_KEY,
                    USER_DATA_LEAF_VALUE,
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "reads the real machine's known folders"]
    fn system_known_folders_resolve() {
        let docs = KnownFolderProvider.documents().unwrap();
        assert!(docs.is_absolute());
        assert!(KnownFolderProvider.local_app_data().unwrap().is_absolute());
    }
}
