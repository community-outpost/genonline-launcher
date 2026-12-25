//! Linux.

#[path = "../folder_provider/xdg.rs"]
mod xdg;

use super::Profile;
use crate::platform::folder_provider::FolderProvider;

pub struct Linux;

impl Profile for Linux {
    /// The native client, whose folder differs between distributions, then Flatpak and Snap.
    const STEAM_CLIENT_FOLDERS: &'static [&'static str] = &[
        ".steam/root",
        ".steam/steam",
        ".local/share/Steam",
        ".var/app/com.valvesoftware.Steam/.local/share/Steam",
        "snap/steam/common/.local/share/Steam",
    ];

    fn folder_provider() -> impl FolderProvider {
        xdg::XdgFolderProvider
    }
}
