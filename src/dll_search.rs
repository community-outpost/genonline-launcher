//! Where the elevated helper loads DLLs from (LAUNCHER_LIFECYCLE §1.1).
//!
//! The helper copy runs from a staging folder below `%LOCALAPPDATA%`, which the user (and any
//! program running as the user) can write to. Windows searches an executable's own folder for
//! DLLs first, so a DLL planted there would load with administrator rights. Two layers close that:
//!
//! - The exe's own imports: `/DEPENDENTLOADFLAG:0x800` (build.rs) makes Windows 10 1607 and later
//!   resolve them from System32 only, before `main` runs. Every DLL the exe imports lives there.
//! - Everything loaded later (`LoadLibrary`, delay-loaded DLLs, COM and WinVerifyTrust
//!   providers): [`restrict_to_system32`], called first thing in helper mode.
//!
//! On Windows 7 and 8 the first layer does not exist, and the second needs update KB2533623
//! (`SetDefaultDllDirectories` is looked up at run time so the exe still starts without it).

use std::io;

/// Limits every later DLL search in this process to System32. `Ok(false)` when Windows lacks
/// `SetDefaultDllDirectories` (Windows 7 without KB2533623).
#[cfg(windows)]
pub fn restrict_to_system32() -> io::Result<bool> {
    use windows_sys::Win32::System::LibraryLoader::{
        GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    type SetDefaultDllDirectories = unsafe extern "system" fn(u32) -> i32;
    let kernel32: Vec<u16> = "kernel32.dll\0".encode_utf16().collect();
    // SAFETY: kernel32 is always loaded; the name is NUL-terminated; the looked-up function has
    // the documented `BOOL SetDefaultDllDirectories(DWORD)` signature.
    unsafe {
        let module = GetModuleHandleW(kernel32.as_ptr());
        if module.is_null() {
            return Err(io::Error::last_os_error());
        }
        let Some(function) = GetProcAddress(module, c"SetDefaultDllDirectories".as_ptr().cast())
        else {
            return Ok(false);
        };
        let set: SetDefaultDllDirectories = std::mem::transmute(function);
        if set(LOAD_LIBRARY_SEARCH_SYSTEM32) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(true)
}

/// Not Windows: nothing to restrict.
#[cfg(not(windows))]
pub fn restrict_to_system32() -> io::Result<bool> {
    Ok(false)
}
