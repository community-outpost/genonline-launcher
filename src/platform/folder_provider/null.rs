//! No known folders, so [`crate::game::paths::AppPaths`] falls back to its defaults.

use super::FolderProvider;
use std::path::PathBuf;

pub struct NullFolderProvider;

impl FolderProvider for NullFolderProvider {
    fn documents(&self) -> Option<PathBuf> {
        None
    }

    fn local_app_data(&self) -> Option<PathBuf> {
        None
    }
}
