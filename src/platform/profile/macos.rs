//! macOS.

#[path = "../folder_provider/app_support.rs"]
mod app_support;
#[path = "../file_drop/winit_events.rs"]
mod winit_events;

use super::Profile;
use crate::platform::{
    file_drop::{DropHandler, FileDrop},
    folder_provider::FolderProvider,
};

pub struct Macos;

impl Profile for Macos {
    fn folder_provider() -> impl FolderProvider {
        app_support::AppSupportFolderProvider
    }

    fn file_drop(handler: DropHandler) -> impl FileDrop {
        winit_events::WinitFileDrop::new(handler)
    }
}
