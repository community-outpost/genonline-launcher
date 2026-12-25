//! Linux.

#[path = "../folder_provider/xdg.rs"]
mod xdg;

use super::Profile;
use crate::platform::folder_provider::FolderProvider;

pub struct Linux;

impl Profile for Linux {
    fn folder_provider() -> impl FolderProvider {
        xdg::XdgFolderProvider
    }
}
