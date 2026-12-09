//! Windows.

#[path = "../folder_provider/known_folders.rs"]
mod known_folders;

use super::Profile;
use crate::platform::folder_provider::FolderProvider;

pub struct Windows;

impl Profile for Windows {
    fn folder_provider() -> impl FolderProvider {
        known_folders::KnownFolderProvider
    }
}
