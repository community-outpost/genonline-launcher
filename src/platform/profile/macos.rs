//! macOS.

#[path = "../folder_provider/app_support.rs"]
mod app_support;

use super::Profile;
use crate::platform::folder_provider::FolderProvider;

pub struct Macos;

impl Profile for Macos {
    fn folder_provider() -> impl FolderProvider {
        app_support::AppSupportFolderProvider
    }
}
