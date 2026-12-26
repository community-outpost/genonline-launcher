//! Linux.

#[path = "../folder_provider/xdg.rs"]
mod xdg;
#[path = "../desktop_entry/xdg.rs"]
mod xdg_desktop_entry;

use super::Profile;
use crate::platform::{desktop_entry::DesktopEntry, folder_provider::FolderProvider};

pub struct Linux;

impl Profile for Linux {
    fn desktop_entry() -> impl DesktopEntry {
        xdg_desktop_entry::XdgDesktopEntry::new(Self::folder_provider().local_app_data())
    }

    fn folder_provider() -> impl FolderProvider {
        xdg::XdgFolderProvider
    }
}
