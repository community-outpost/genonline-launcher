//! Windows.

#[path = "../display/gdi.rs"]
mod gdi;
#[path = "../folder_provider/known_folders.rs"]
mod known_folders;
#[path = "../file_drop/ole.rs"]
mod ole;
#[path = "../anticheat_runtime/service.rs"]
mod service;
#[path = "../recycle_bin/sh_file_operation.rs"]
mod sh_file_operation;
#[path = "../shortcut/shell_link.rs"]
mod shell_link;
#[path = "../processes/toolhelp.rs"]
mod toolhelp;
#[path = "../client_runtime/vc_registry.rs"]
mod vc_registry;
#[path = "../exemeta/version_resource.rs"]
mod version_resource;

use super::Profile;
use crate::platform::{
    anticheat_runtime::AntiCheatRuntime,
    client_feed::ClientFeed,
    client_runtime::ClientRuntime,
    display::Display,
    exemeta::ExeMeta,
    file_drop::{DropHandler, FileDrop},
    folder_provider::FolderProvider,
    install_path_record::InstallPathRecord,
    launcher_install::LauncherInstall,
    processes::Processes,
    recycle_bin::RecycleBin,
    shortcut::{Folders, ShortcutWriter},
};

pub struct Windows;

impl Profile for Windows {
    const PROGRAM_SUFFIX: &'static str = ".exe";
    const LIBRARY_SUFFIX: &'static str = ".dll";
    const CLIENT_FEED: ClientFeed = ClientFeed::Original;
    const LAUNCHER_RELEASE: Option<&'static str> = Some("windows-i686");
    const LAUNCHER_INSTALL: LauncherInstall = LauncherInstall::DataRootCopy;
    const INSTALL_PATH_RECORD: InstallPathRecord = InstallPathRecord::RegistryValue;

    fn anticheat_runtime() -> impl AntiCheatRuntime {
        service::ServiceAntiCheatRuntime
    }

    fn client_runtime() -> impl ClientRuntime {
        vc_registry::VcRegistryClientRuntime
    }

    fn display() -> impl Display {
        gdi::GdiDisplay
    }

    fn exe_meta() -> impl ExeMeta {
        version_resource::VersionResourceExeMeta
    }

    fn folder_provider() -> impl FolderProvider {
        known_folders::KnownFolderProvider
    }

    fn file_drop(handler: DropHandler) -> impl FileDrop {
        ole::OleFileDrop::new(handler)
    }

    fn processes() -> impl Processes {
        toolhelp::ToolhelpProcesses
    }

    fn recycle_bin() -> impl RecycleBin {
        sh_file_operation::ShFileOperationRecycleBin
    }

    fn shortcuts(folders: &Folders) -> impl ShortcutWriter + 'static {
        shell_link::ShellLinkShortcuts::new(folders)
    }
}
