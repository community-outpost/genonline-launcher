//! The folders the launcher and the game keep their data in. The platform profile
//! ([`crate::platform::profile`]) picks the adapter.

mod null;

pub use null::NullFolderProvider;

use std::path::PathBuf;

/// Source of the redirected Documents and Local AppData folders.
pub trait FolderProvider {
    fn documents(&self) -> Option<PathBuf>;
    fn local_app_data(&self) -> Option<PathBuf>;
    /// The `UserDataLeafName` the game's registry key holds, the name of its folder in Documents.
    fn user_data_leaf(&self) -> Option<String> {
        None
    }
}
