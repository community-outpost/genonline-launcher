//! Per-user shortcuts to the launcher: the desktop and the Start menu entry "Generals Online"
//! (setup's Ready switches, LAUNCHER_LIFECYCLE §2.1 and §2.2).
//!
//! Writing goes through [`ShortcutWriter`], so tests never touch the real desktop or Start menu.
//! The real writer creates a shell link (`IShellLinkW` + `IPersistFile`) in the folders it was
//! given: the user's known folders, or stand-ins below a `--data-dir` sandbox.

use std::{
    io,
    path::{Path, PathBuf},
};

/// The name of both shortcuts.
pub const NAME: &str = "Generals Online";

/// Where a shortcut goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Desktop,
    StartMenu,
}

/// Creates (or replaces) one shortcut to `target`; returns the shortcut's path.
pub trait ShortcutWriter: Send + Sync {
    fn write(&self, place: Place, target: &Path) -> io::Result<PathBuf>;
    /// Where the shortcut at `place` is written, so a failed install can put back what was there.
    fn path(&self, place: Place) -> Option<PathBuf>;
}

/// The real writer for the given folders (the user's desktop and Start menu `Programs`).
#[derive(Clone, Debug, Default)]
pub struct SystemShortcuts {
    pub desktop: Option<PathBuf>,
    pub programs: Option<PathBuf>,
}

impl SystemShortcuts {
    /// The user's own desktop and Start menu.
    pub fn user() -> Self {
        let folders = crate::legacy::Folders::system();
        Self {
            desktop: folders.desktop,
            programs: folders.programs,
        }
    }

    /// Stand-ins below a `--data-dir` sandbox, which must not touch the real machine.
    pub fn sandbox(root: &Path) -> Self {
        Self {
            desktop: Some(root.join("Shortcuts").join("Desktop")),
            programs: Some(root.join("Shortcuts").join("Programs")),
        }
    }

    /// The path of the shortcut at `place`.
    pub fn path(&self, place: Place) -> Option<PathBuf> {
        let folder = match place {
            Place::Desktop => self.desktop.as_ref(),
            Place::StartMenu => self.programs.as_ref(),
        }?;
        Some(folder.join(format!("{NAME}.lnk")))
    }
}

impl ShortcutWriter for SystemShortcuts {
    fn write(&self, place: Place, target: &Path) -> io::Result<PathBuf> {
        let link = self.path(place).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "The shortcut folder is unknown")
        })?;
        if let Some(folder) = link.parent() {
            std::fs::create_dir_all(folder)?;
        }
        write_link(&link, target)?;
        Ok(link)
    }

    fn path(&self, place: Place) -> Option<PathBuf> {
        SystemShortcuts::path(self, place)
    }
}

/// Writes a shell link at `link` that starts `target` in its own folder, with its icon.
#[cfg(windows)]
pub fn write_link(link: &Path, target: &Path) -> io::Result<()> {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt};
    use windows_sys::{
        Win32::{
            Foundation::RPC_E_CHANGED_MODE,
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            UI::Shell::ShellLink,
        },
        core::{GUID, HRESULT},
    };

    // The vtables of the two interfaces used, in declaration order (ShObjIdl_core.h, ObjIdl.h).
    #[repr(C)]
    struct Unknown {
        query_interface:
            unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
    }
    #[repr(C)]
    struct ShellLinkW {
        base: Unknown,
        get_path: usize,
        get_id_list: usize,
        set_id_list: usize,
        get_description: usize,
        set_description: unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT,
        get_working_directory: usize,
        set_working_directory: unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT,
        get_arguments: usize,
        set_arguments: usize,
        get_hotkey: usize,
        set_hotkey: usize,
        get_show_cmd: usize,
        set_show_cmd: usize,
        get_icon_location: usize,
        set_icon_location: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> HRESULT,
        set_relative_path: usize,
        resolve: usize,
        set_path: unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT,
    }
    #[repr(C)]
    struct PersistFile {
        base: Unknown,
        get_class_id: usize,
        is_dirty: usize,
        load: usize,
        save: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> HRESULT,
    }
    const IID_ISHELLLINKW: GUID = GUID::from_u128(0x000214F9_0000_0000_C000_000000000046);
    const IID_IPERSISTFILE: GUID = GUID::from_u128(0x0000010B_0000_0000_C000_000000000046);

    fn wide(value: &std::ffi::OsStr) -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    }
    fn check(hr: HRESULT, what: &str) -> io::Result<()> {
        if hr < 0 {
            Err(io::Error::other(format!(
                "{what} failed (HRESULT {hr:#010x})"
            )))
        } else {
            Ok(())
        }
    }

    let target_w = wide(target.as_os_str());
    let folder_w = wide(target.parent().unwrap_or(target).as_os_str());
    let description_w = wide(NAME.as_ref());
    let link_w = wide(link.as_os_str());
    // SAFETY: COM is initialised on this thread for the duration of the calls (and uninitialised
    // only when this call initialised it). Every interface pointer comes from CoCreateInstance or
    // QueryInterface, is used through the vtable layout declared above and released exactly once;
    // every string is a NUL-terminated buffer that outlives the call using it.
    unsafe {
        let init = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let uninit = init >= 0;
        if init < 0 && init != RPC_E_CHANGED_MODE {
            return check(init, "CoInitializeEx");
        }
        let result = (|| {
            let mut link_obj: *mut c_void = std::ptr::null_mut();
            check(
                CoCreateInstance(
                    &ShellLink,
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_ISHELLLINKW,
                    &mut link_obj,
                ),
                "CoCreateInstance(ShellLink)",
            )?;
            let vtbl = &**(link_obj as *mut *const ShellLinkW);
            let outcome = (|| {
                check((vtbl.set_path)(link_obj, target_w.as_ptr()), "SetPath")?;
                check(
                    (vtbl.set_working_directory)(link_obj, folder_w.as_ptr()),
                    "SetWorkingDirectory",
                )?;
                check(
                    (vtbl.set_description)(link_obj, description_w.as_ptr()),
                    "SetDescription",
                )?;
                check(
                    (vtbl.set_icon_location)(link_obj, target_w.as_ptr(), 0),
                    "SetIconLocation",
                )?;
                let mut file_obj: *mut c_void = std::ptr::null_mut();
                check(
                    (vtbl.base.query_interface)(link_obj, &IID_IPERSISTFILE, &mut file_obj),
                    "QueryInterface(IPersistFile)",
                )?;
                let file_vtbl = &**(file_obj as *mut *const PersistFile);
                let saved = check((file_vtbl.save)(file_obj, link_w.as_ptr(), 1), "Save");
                (file_vtbl.base.release)(file_obj);
                saved
            })();
            (vtbl.base.release)(link_obj);
            outcome
        })();
        if uninit {
            CoUninitialize();
        }
        result
    }
}

#[cfg(not(windows))]
pub fn write_link(_link: &Path, _target: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Shortcuts are only available on Windows",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_are_named_generals_online_in_their_folders() {
        let shortcuts = SystemShortcuts::sandbox(Path::new(r"C:\Sandbox"));
        assert_eq!(
            shortcuts.path(Place::Desktop).unwrap(),
            Path::new(r"C:\Sandbox\Shortcuts\Desktop\Generals Online.lnk")
        );
        assert_eq!(
            shortcuts.path(Place::StartMenu).unwrap(),
            Path::new(r"C:\Sandbox\Shortcuts\Programs\Generals Online.lnk")
        );
        assert!(SystemShortcuts::default().path(Place::Desktop).is_none());
    }

    /// A real shell link, written into a temporary folder (never the real desktop or Start menu).
    #[cfg(windows)]
    #[test]
    fn a_real_shell_link_points_at_the_launcher() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir
            .path()
            .join("Generals Online")
            .join("GenOnlineLauncher.exe");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, b"inert test fixture").unwrap();
        let shortcuts = SystemShortcuts::sandbox(dir.path());
        let link = shortcuts.write(Place::StartMenu, &target).unwrap();
        let bytes = std::fs::read(&link).unwrap();
        // The shell link header (HeaderSize 0x4C) and the target path in the link.
        assert_eq!(&bytes[..4], &[0x4C, 0, 0, 0]);
        let wide: Vec<u8> = "GenOnlineLauncher.exe"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let ascii = b"GenOnlineLauncher.exe";
        assert!(
            bytes.windows(wide.len()).any(|w| w == wide.as_slice())
                || bytes.windows(ascii.len()).any(|w| w == ascii),
            "the link does not name the launcher"
        );
        // Writing again replaces it.
        shortcuts.write(Place::StartMenu, &target).unwrap();
    }
}
