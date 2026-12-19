//! The Visual C++ runtime as the DLLs the game loads show it, and as the registry records it.

use crate::platform::{
    client_runtime::ClientRuntime,
    exemeta,
    vcruntime::{self, RuntimeFiles, RuntimeReading, RuntimeVersion},
};
use std::{
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::System::SystemInformation::{
    GetSystemDirectoryW, GetSystemWow64DirectoryW,
};

pub struct VcRegistryClientRuntime;

impl ClientRuntime for VcRegistryClientRuntime {
    fn reading(&self, minimum: RuntimeVersion, game_dir: Option<&Path>) -> Option<RuntimeReading> {
        Some(vcruntime::read(
            &vcruntime::SystemRegistry,
            &SystemFiles,
            minimum,
            game_dir,
        ))
    }
}

struct SystemFiles;

impl RuntimeFiles for SystemFiles {
    fn system_dir(&self) -> Option<PathBuf> {
        let mut buffer = [0u16; 260];
        let length = buffer.len() as u32;
        // SAFETY: the buffer holds `length` units. `GetSystemWow64DirectoryW` fails on 32-bit Windows, where the system folder is the 32-bit one.
        let written = unsafe {
            match GetSystemWow64DirectoryW(buffer.as_mut_ptr(), length) {
                0 => GetSystemDirectoryW(buffer.as_mut_ptr(), length),
                written => written,
            }
        };
        (written > 0 && written < length)
            .then(|| PathBuf::from(OsString::from_wide(&buffer[..written as usize])))
    }

    fn version(&self, path: &Path) -> Option<RuntimeVersion> {
        let [major, minor, build, _] = exemeta::read(path).ok()?.numeric;
        Some(RuntimeVersion::new(
            u32::from(major),
            u32::from(minor),
            u32::from(build),
        ))
    }
}
