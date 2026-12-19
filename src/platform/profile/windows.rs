//! Windows.

#[path = "../folder_provider/known_folders.rs"]
mod known_folders;
#[path = "../file_drop/ole.rs"]
mod ole;
#[path = "../recycle_bin/sh_file_operation.rs"]
mod sh_file_operation;

use super::Profile;
use crate::platform::{
    file_drop::{DropHandler, FileDrop},
    folder_provider::FolderProvider,
    recycle_bin::RecycleBin,
};

pub struct Windows;

impl Profile for Windows {
    fn folder_provider() -> impl FolderProvider {
        known_folders::KnownFolderProvider
    }

    fn file_drop(handler: DropHandler) -> impl FileDrop {
        ole::OleFileDrop::new(handler)
    }

    fn recycle_bin() -> impl RecycleBin {
        sh_file_operation::ShFileOperationRecycleBin
    }
}
