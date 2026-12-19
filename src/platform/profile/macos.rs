//! macOS.

#[path = "../folder_provider/app_support.rs"]
mod app_support;
#[path = "../anticheat_runtime/app_bootstrapper.rs"]
mod app_bootstrapper;
#[path = "../exemeta/bundle_info.rs"]
mod bundle_info;
#[path = "../recycle_bin/file_manager.rs"]
mod file_manager;
#[path = "../processes/libproc.rs"]
mod libproc;
#[path = "../execute_permission/mode_bits.rs"]
mod mode_bits;
#[path = "../file_drop/winit_events.rs"]
mod winit_events;

use super::Profile;
use crate::platform::{
    anticheat_runtime::AntiCheatRuntime,
    client_feed::ClientFeed,
    execute_permission::ExecutePermission,
    exemeta::ExeMeta,
    file_drop::{DropHandler, FileDrop},
    folder_provider::FolderProvider,
    processes::Processes,
    recycle_bin::RecycleBin,
};

pub struct Macos;

impl Profile for Macos {
    const LIBRARY_SUFFIX: &'static str = ".dylib";
    const CLIENT_FEED: ClientFeed = ClientFeed::Platform("darwin");

    fn anticheat_runtime() -> impl AntiCheatRuntime {
        app_bootstrapper::AppBootstrapperAntiCheatRuntime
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
