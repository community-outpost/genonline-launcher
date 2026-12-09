//! macOS.

#[path = "../folder_provider/app_support.rs"]
mod app_support;
#[path = "../recycle_bin/file_manager.rs"]
mod file_manager;
#[path = "../file_drop/winit_events.rs"]
mod winit_events;

use super::Profile;
use crate::platform::{
    file_drop::{DropHandler, FileDrop},
    folder_provider::FolderProvider,
    recycle_bin::RecycleBin,
};

pub struct Macos;

impl Profile for Macos {
    fn folder_provider() -> impl FolderProvider {
        app_support::AppSupportFolderProvider
    }

    fn file_drop(handler: DropHandler) -> impl FileDrop {
        winit_events::WinitFileDrop::new(handler)
    }

    fn recycle_bin() -> impl RecycleBin {
        file_manager::FileManagerRecycleBin
    }
}
