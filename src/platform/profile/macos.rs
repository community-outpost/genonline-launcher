//! macOS.

#[path = "../folder_provider/app_support.rs"]
mod app_support;
#[path = "../anticheat_runtime/app_bootstrapper.rs"]
mod app_bootstrapper;
#[path = "../exemeta/bundle_info.rs"]
mod bundle_info;
#[path = "../display/core_graphics.rs"]
mod core_graphics;
#[path = "../recycle_bin/file_manager.rs"]
mod file_manager;
#[path = "../processes/libproc.rs"]
mod libproc;
#[path = "../execute_permission/mode_bits.rs"]
mod mode_bits;
#[path = "../binary_translation/rosetta.rs"]
mod rosetta;
#[path = "../file_drop/winit_events.rs"]
mod winit_events;

use super::Profile;
use crate::platform::{
    anticheat_runtime::AntiCheatRuntime,
    binary_translation::BinaryTranslation,
    client_feed::ClientFeed,
    default_window::DefaultWindow,
    display::Display,
    execute_permission::ExecutePermission,
    exemeta::ExeMeta,
    file_drop::{DropHandler, FileDrop},
    folder_provider::FolderProvider,
    processes::Processes,
    recycle_bin::RecycleBin,
    steam_cmd::SteamCmd,
};

pub struct Macos;

impl Profile for Macos {
    const LIBRARY_SUFFIX: &'static str = ".dylib";
    const CLIENT_FEED: ClientFeed = ClientFeed::Platform("darwin");
    /// macOS shrinks a window that does not fit beside the menu bar, and the client keeps the
    /// larger game size.
    const DEFAULT_WINDOW: DefaultWindow = DefaultWindow::DisplayShare(0.8);
    /// The games have no Steam client build for macOS, so SteamCMD downloads their Windows depots.
    const STEAM_CMD: Option<SteamCmd> = Some(SteamCmd {
        archive: "https://steamcdn-a.akamaihd.net/client/installer/steamcmd_osx.tar.gz",
        program: "steamcmd",
    });

    fn anticheat_runtime() -> impl AntiCheatRuntime {
        app_bootstrapper::AppBootstrapperAntiCheatRuntime
    }

    /// The SteamCMD of the archive is an Intel program until its first run updates it.
    fn binary_translation() -> impl BinaryTranslation {
        rosetta::RosettaBinaryTranslation
    }

    fn display() -> impl Display {
        core_graphics::CoreGraphicsDisplay
    }

    fn execute_permission() -> impl ExecutePermission {
        mode_bits::ModeBitsExecutePermission
    }

    fn exe_meta() -> impl ExeMeta {
        bundle_info::BundleInfoExeMeta
    }

    fn folder_provider() -> impl FolderProvider {
        app_support::AppSupportFolderProvider
    }

    fn file_drop(handler: DropHandler) -> impl FileDrop {
        winit_events::WinitFileDrop::new(handler)
    }

    fn processes() -> impl Processes {
        libproc::LibprocProcesses
    }

    fn recycle_bin() -> impl RecycleBin {
        file_manager::FileManagerRecycleBin
    }
}
