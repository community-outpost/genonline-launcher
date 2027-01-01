//! The platform profiles: which adapter serves each port. The target OS is checked only here.
//! Every port of [`Profile`] has its `Null` adapter unless the profile sets its own.

mod root;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

pub use root::Root;

use crate::platform::{
    anticheat_runtime::{AntiCheatRuntime, NullAntiCheatRuntime},
    binary_translation::{BinaryTranslation, NullBinaryTranslation},
    client_feed::ClientFeed,
    client_runtime::{ClientRuntime, NullClientRuntime},
    default_window::DefaultWindow,
    display::{Display, NullDisplay},
    execute_permission::{ExecutePermission, NullExecutePermission},
    exemeta::{ExeMeta, NullExeMeta},
    file_drop::{DropHandler, FileDrop, NullFileDrop},
    folder_provider::{FolderProvider, NullFolderProvider},
    install_path_record::InstallPathRecord,
    launcher_install::LauncherInstall,
    processes::{NullProcesses, Processes},
    recycle_bin::{NullRecycleBin, RecycleBin},
    shortcut::{Folders, NullShortcuts, ShortcutWriter},
    single_instance::{Held, Instances, NullInstances},
    steam_cmd::SteamCmd,
};
use std::path::PathBuf;

pub trait Profile {
    /// The end of a program's file name after its stem.
    const PROGRAM_SUFFIX: &'static str = "";
    /// The end of a loadable library's file name, which the plugins of the client carry. Empty
    /// when the client of this system loads no plugins.
    const LIBRARY_SUFFIX: &'static str = "";
    /// The documents of the delivery feed that carry the client of this system.
    const CLIENT_FEED: ClientFeed = ClientFeed::Absent;
    /// The entry of this system in the launcher release manifest, such as `windows-i686`. `None`
    /// when the launcher releases carry no launcher for this system, and the launcher does not
    /// update itself.
    const LAUNCHER_RELEASE: Option<&'static str> = None;
    /// Where the installed launcher runs from: where the player keeps it, or a copy that setup
    /// puts into the data root.
    const LAUNCHER_INSTALL: LauncherInstall = LauncherInstall::InPlace;
    /// Where the launcher records the Zero Hour folder that setup chose.
    const INSTALL_PATH_RECORD: InstallPathRecord = InstallPathRecord::DataRootFile;
    /// How much of the display a windowed game takes while the player has chosen no resolution.
    const DEFAULT_WINDOW: DefaultWindow = DefaultWindow::WholeDisplay;
    /// The SteamCMD that downloads the games from Steam on this system, which the Games step of
    /// setup then offers beside Browse. `None` where the player installs the games with a Steam
    /// client or another store.
    const STEAM_CMD: Option<SteamCmd> = None;

    fn anticheat_runtime() -> impl AntiCheatRuntime {
        NullAntiCheatRuntime
    }

    fn binary_translation() -> impl BinaryTranslation {
        NullBinaryTranslation
    }

    fn client_runtime() -> impl ClientRuntime {
        NullClientRuntime
    }

    fn display() -> impl Display {
        NullDisplay
    }

    fn execute_permission() -> impl ExecutePermission {
        NullExecutePermission
    }

    fn exe_meta() -> impl ExeMeta {
        NullExeMeta
    }

    fn folder_provider() -> impl FolderProvider {
        NullFolderProvider
    }

    fn file_drop(_handler: DropHandler) -> impl FileDrop {
        NullFileDrop
    }

    /// The single-instance check for `name`, whose owner is recorded in `record` on a system that
    /// finds it that way.
    fn instances(_name: String, _record: PathBuf) -> impl Instances<Guard = Box<dyn Held>> {
        NullInstances
    }

    fn processes() -> impl Processes {
        NullProcesses
    }

    fn recycle_bin() -> impl RecycleBin {
        NullRecycleBin
    }

    fn shortcuts(_folders: &Folders) -> impl ShortcutWriter + 'static {
        NullShortcuts
    }
}

#[cfg(target_os = "linux")]
pub type Active = linux::Linux;
#[cfg(target_os = "macos")]
pub type Active = macos::Macos;
#[cfg(windows)]
pub type Active = windows::Windows;
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub type Active = Root;
