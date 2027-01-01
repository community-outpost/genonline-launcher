//! Linux.

#[path = "../single_instance/lock_socket.rs"]
mod lock_socket;
#[path = "../folder_provider/xdg.rs"]
mod xdg;

use super::Profile;
use crate::platform::{
    folder_provider::FolderProvider,
    single_instance::{Held, Instances},
};
use std::path::PathBuf;

pub struct Linux;

impl Profile for Linux {
    fn folder_provider() -> impl FolderProvider {
        xdg::XdgFolderProvider
    }

    /// The owner needs no record: its socket is where a later start reaches it.
    fn instances(name: String, _record: PathBuf) -> impl Instances<Guard = Box<dyn Held>> {
        lock_socket::LockSocketInstances::new(xdg::runtime_dir(), name)
    }
}
