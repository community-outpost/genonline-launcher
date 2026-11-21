//! The elevated helper loads DLLs only from System32 (LAUNCHER_LIFECYCLE §1.1): its copy runs
//! from a user-writable staging folder, where a planted DLL must never load with admin rights.
//!
//! Its own test binary: `restrict_to_system32` changes the whole process.
#![cfg(windows)]

use generals_online_prototype::dll_search;
use std::{ffi::OsStr, os::windows::ffi::OsStrExt, path::Path};
use windows_sys::Win32::{
    Foundation::{ERROR_BAD_EXE_FORMAT, ERROR_MOD_NOT_FOUND, FreeLibrary, GetLastError},
    System::LibraryLoader::LoadLibraryW,
};

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(Some(0)).collect()
}

/// Loads `name` by bare name and returns the error code (0 when it loaded).
fn load_error(name: &str) -> u32 {
    // SAFETY: NUL-terminated name; a loaded module is freed right away.
    unsafe {
        let module = LoadLibraryW(wide(name).as_ptr());
        if module.is_null() {
            GetLastError()
        } else {
            FreeLibrary(module);
            0
        }
    }
}

#[test]
fn a_dll_planted_next_to_the_exe_no_longer_loads() {
    let exe_dir = std::env::current_exe().unwrap();
    let exe_dir = exe_dir.parent().unwrap();
    let name = format!("go_planted_probe_{}.dll", std::process::id());
    let planted = exe_dir.join(&name);
    std::fs::write(&planted, b"not a real DLL").unwrap();
    let _cleanup = Remove(&planted);

    // Before: the loader finds the planted file next to the exe (and rejects its contents).
    assert_eq!(load_error(&name), ERROR_BAD_EXE_FORMAT);

    assert!(dll_search::restrict_to_system32().unwrap());

    // After: the exe's folder is no longer searched at all.
    assert_eq!(load_error(&name), ERROR_MOD_NOT_FOUND);
    // System DLLs still load.
    assert_eq!(load_error("wintrust.dll"), 0);
}

/// The exe's own imports are resolved from System32 only (Windows 10 1607 and later), before
/// `main` runs: `/DEPENDENTLOADFLAG:0x800` sets the load config's `DependentLoadFlags`.
#[test]
fn the_exe_resolves_its_imports_from_system32_only() {
    let image = std::fs::read(env!("CARGO_BIN_EXE_genonline_launcher")).unwrap();
    assert_eq!(dependent_load_flags(&image), Some(0x800));
}

fn u16_at(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

/// `IMAGE_LOAD_CONFIG_DIRECTORY.DependentLoadFlags` of a PE image.
fn dependent_load_flags(image: &[u8]) -> Option<u16> {
    let pe = u32_at(image, 0x3c) as usize;
    let sections = u16_at(image, pe + 6) as usize;
    let optional_size = u16_at(image, pe + 20) as usize;
    let optional = pe + 24;
    let pe32_plus = u16_at(image, optional) == 0x20b;
    let directories = optional + if pe32_plus { 112 } else { 96 };
    // Directory 10: load configuration.
    let config_rva = u32_at(image, directories + 10 * 8);
    if config_rva == 0 {
        return None;
    }
    let table = optional + optional_size;
    let config = (0..sections).find_map(|index| {
        let section = table + index * 40;
        let virtual_size = u32_at(image, section + 8);
        let address = u32_at(image, section + 12);
        let raw_size = u32_at(image, section + 16);
        let raw = u32_at(image, section + 20);
        (address..address + virtual_size.max(raw_size))
            .contains(&config_rva)
            .then(|| (config_rva - address + raw) as usize)
    })?;
    let offset = if pe32_plus { 78 } else { 54 };
    (u32_at(image, config) as usize >= offset + 2).then(|| u16_at(image, config + offset))
}

struct Remove<'a>(&'a Path);

impl Drop for Remove<'_> {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0);
    }
}
