//! Per-user shortcuts to the launcher: the desktop and the Start menu entry "Generals Online"
//! (setup's Ready switches), and the old launcher's shortcuts an
//! upgrade points at the new exe.
//!
//! Writing and reading go through [`ShortcutWriter`], so tests never touch the real desktop or
//! Start menu. The real writer creates and reads shell links (`IShellLinkW` + `IPersistFile`) in
//! the folders it was given: the user's known folders, or stand-ins below a `--data-dir` sandbox.

use std::{
    io,
    path::{Path, PathBuf},
};

/// The folder of the pinned taskbar shortcuts, below Roaming AppData.
const TASKBAR_PINS: &str = r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar";

/// The shell folders retirement looks in. A folder that could not be resolved is `None` and
/// skipped.
#[derive(Clone, Debug, Default)]
pub struct Folders {
    pub local_app_data: Option<PathBuf>,
    pub desktop: Option<PathBuf>,
    pub programs: Option<PathBuf>,
    /// The user's pinned taskbar shortcuts ([`TASKBAR_PINS`] under Roaming AppData).
    pub taskbar: Option<PathBuf>,
    pub common_desktop: Option<PathBuf>,
    pub common_programs: Option<PathBuf>,
}

impl Folders {
    pub fn system() -> Self {
        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::Shell::{
                FOLDERID_CommonPrograms, FOLDERID_Desktop, FOLDERID_LocalAppData,
                FOLDERID_Programs, FOLDERID_PublicDesktop, FOLDERID_RoamingAppData,
            };
            Self {
                local_app_data: known_folder(&FOLDERID_LocalAppData),
                desktop: known_folder(&FOLDERID_Desktop),
                programs: known_folder(&FOLDERID_Programs),
                taskbar: known_folder(&FOLDERID_RoamingAppData).map(|dir| dir.join(TASKBAR_PINS)),
                common_desktop: known_folder(&FOLDERID_PublicDesktop),
                common_programs: known_folder(&FOLDERID_CommonPrograms),
            }
        }
        #[cfg(not(windows))]
        Self::default()
    }

    /// Stand-ins below a `--data-dir` sandbox, which must not touch the real machine: the
    /// sandbox's `LocalAppData` and `Shortcuts\Desktop`, `Programs`, `TaskBar`, `PublicDesktop`
    /// and `CommonPrograms`.
    pub fn sandbox(root: &Path) -> Self {
        let shortcuts = root.join("Shortcuts");
        Self {
            local_app_data: Some(root.join("LocalAppData")),
            desktop: Some(shortcuts.join("Desktop")),
            programs: Some(shortcuts.join("Programs")),
            taskbar: Some(shortcuts.join("TaskBar")),
            common_desktop: Some(shortcuts.join("PublicDesktop")),
            common_programs: Some(shortcuts.join("CommonPrograms")),
        }
    }
}

#[cfg(windows)]
pub(crate) fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::{System::Com::CoTaskMemFree, UI::Shell::SHGetKnownFolderPath};
    let mut raw: *mut u16 = std::ptr::null_mut();
    // SAFETY: `raw` is a valid out pointer that, on success, holds a NUL-terminated wide string
    // allocated by the shell, which is copied and then released with `CoTaskMemFree`.
    unsafe {
        let hr = SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut raw);
        if hr < 0 || raw.is_null() {
            if !raw.is_null() {
                CoTaskMemFree(raw.cast());
            }
            return None;
        }
        let mut len = 0;
        while *raw.add(len) != 0 {
            len += 1;
        }
        let path = OsString::from_wide(std::slice::from_raw_parts(raw, len));
        CoTaskMemFree(raw.cast());
        Some(PathBuf::from(path))
    }
}

pub const NAME: &str = "Generals Online";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Desktop,
    StartMenu,
}

/// Creates (or replaces) one shortcut to `target` and returns the shortcut's path.
pub trait ShortcutWriter: Send + Sync {
    fn write(&self, place: Place, target: &Path) -> io::Result<PathBuf>;
    /// Where the shortcut at `place` is written, so a failed install can put back what was there.
    fn path(&self, place: Place) -> Option<PathBuf>;
    /// The program the shell link at `link` starts, or `None` when it names no file.
    fn target(&self, link: &Path) -> io::Result<Option<PathBuf>>;
    /// Rewrites the existing shell link at `link` (same name and folder) to start `target`, with
    /// its icon.
    fn write_at(&self, link: &Path, target: &Path) -> io::Result<()>;
    /// The folders whose links an upgrade takes over and uninstall removes by their target: the
    /// desktop, the Start menu `Programs` folder and the pinned taskbar.
    fn link_folders(&self) -> Vec<PathBuf>;
}

/// The real writer for the given folders (the user's desktop, Start menu `Programs` and pinned
/// taskbar). Only the first two receive new shortcuts.
#[derive(Clone, Debug, Default)]
pub struct SystemShortcuts {
    pub desktop: Option<PathBuf>,
    pub programs: Option<PathBuf>,
    pub taskbar: Option<PathBuf>,
}

impl SystemShortcuts {
    pub fn user() -> Self {
        let folders = Folders::system();
        Self {
            desktop: folders.desktop,
            programs: folders.programs,
            taskbar: folders.taskbar,
        }
    }

    /// Stand-ins below a `--data-dir` sandbox, which must not touch the real machine (the same
    /// folders as `Folders::sandbox`).
    pub fn sandbox(root: &Path) -> Self {
        let folders = Folders::sandbox(root);
        Self {
            desktop: folders.desktop,
            programs: folders.programs,
            taskbar: folders.taskbar,
        }
    }

    pub fn path(&self, place: Place) -> Option<PathBuf> {
        let folder = match place {
            Place::Desktop => self.desktop.as_ref(),
            Place::StartMenu => self.programs.as_ref(),
        }?;
        Some(folder.join(format!("{NAME}.lnk")))
    }

    /// Only a link directly in one of this writer's folders may be rewritten, so a sandbox never
    /// writes outside its stand-ins.
    fn owns(&self, link: &Path) -> bool {
        let folder = link.parent();
        [&self.desktop, &self.programs, &self.taskbar]
            .into_iter()
            .flatten()
            .any(|own| folder == Some(own.as_path()))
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

    fn target(&self, link: &Path) -> io::Result<Option<PathBuf>> {
        read_link(link)
    }

    fn write_at(&self, link: &Path, target: &Path) -> io::Result<()> {
        if !self.owns(link) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} is not in the shortcut folders", link.display()),
            ));
        }
        // An existing link keeps its arguments, description, hotkey and window state. Only a
        // missing one is created from scratch.
        if link.is_file() {
            retarget_link(link, target)
        } else {
            write_link(link, target)
        }
    }

    fn link_folders(&self) -> Vec<PathBuf> {
        [&self.desktop, &self.programs, &self.taskbar]
            .into_iter()
            .flatten()
            .cloned()
            .collect()
    }
}

#[cfg(windows)]
mod com {
    //! The two COM interfaces of a shell link, used through their vtables.

    use std::{ffi::c_void, io};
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
    pub struct Unknown {
        pub query_interface:
            unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
        pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        pub release: unsafe extern "system" fn(*mut c_void) -> u32,
    }
    #[repr(C)]
    pub struct ShellLinkW {
        pub base: Unknown,
        pub get_path:
            unsafe extern "system" fn(*mut c_void, *mut u16, i32, *mut c_void, u32) -> HRESULT,
        pub get_id_list: usize,
        pub set_id_list: usize,
        pub get_description: usize,
        pub set_description: unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT,
        pub get_working_directory: usize,
        pub set_working_directory: unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT,
        pub get_arguments: unsafe extern "system" fn(*mut c_void, *mut u16, i32) -> HRESULT,
        pub set_arguments: unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT,
        pub get_hotkey: usize,
        pub set_hotkey: usize,
        pub get_show_cmd: usize,
        pub set_show_cmd: usize,
        pub get_icon_location: usize,
        pub set_icon_location: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> HRESULT,
        pub set_relative_path: usize,
        pub resolve: usize,
        pub set_path: unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT,
    }
    #[repr(C)]
    pub struct PersistFile {
        pub base: Unknown,
        pub get_class_id: usize,
        pub is_dirty: usize,
        pub load: unsafe extern "system" fn(*mut c_void, *const u16, u32) -> HRESULT,
        pub save: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> HRESULT,
    }
    const IID_ISHELLLINKW: GUID = GUID::from_u128(0x000214F9_0000_0000_C000_000000000046);
    const IID_IPERSISTFILE: GUID = GUID::from_u128(0x0000010B_0000_0000_C000_000000000046);

    pub fn check(hr: HRESULT, what: &str) -> io::Result<()> {
        if hr < 0 {
            Err(io::Error::other(format!(
                "{what} failed (HRESULT {hr:#010x})"
            )))
        } else {
            Ok(())
        }
    }

    /// Runs `f` with a new shell link object and its `IPersistFile`, COM initialised on this
    /// thread for the duration (and uninitialised only when this call initialised it).
    pub fn with_shell_link<T>(
        f: impl FnOnce(*mut c_void, &ShellLinkW, *mut c_void, &PersistFile) -> io::Result<T>,
    ) -> io::Result<T> {
        // SAFETY: every interface pointer comes from CoCreateInstance or QueryInterface, is used through
        // the vtable layout declared above and is released exactly once, and `f` only gets them for this call.
        unsafe {
            let init = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
            let uninit = init >= 0;
            if init < 0 && init != RPC_E_CHANGED_MODE {
                // A failed HRESULT: always an error.
                check(init, "CoInitializeEx")?;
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
                    let mut file_obj: *mut c_void = std::ptr::null_mut();
                    check(
                        (vtbl.base.query_interface)(link_obj, &IID_IPERSISTFILE, &mut file_obj),
                        "QueryInterface(IPersistFile)",
                    )?;
                    let file_vtbl = &**(file_obj as *mut *const PersistFile);
                    let done = f(link_obj, vtbl, file_obj, file_vtbl);
                    (file_vtbl.base.release)(file_obj);
                    done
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
}

fn wide(value: &std::ffi::OsStr) -> Vec<u16> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        value.encode_wide().chain(std::iter::once(0)).collect()
    }
    #[cfg(not(windows))]
    {
        value
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect()
    }
}

/// Writes a shell link at `link` that starts `target` in its own folder, with its icon.
#[cfg(windows)]
pub fn write_link(link: &Path, target: &Path) -> io::Result<()> {
    use com::check;

    let target_w = wide(target.as_os_str());
    let folder_w = wide(target.parent().unwrap_or(target).as_os_str());
    let description_w = wide(NAME.as_ref());
    let link_w = wide(link.as_os_str());
    com::with_shell_link(|link_obj, vtbl, file_obj, file_vtbl| {
        // SAFETY: the pointers and vtables come from `with_shell_link`, and every string is a
        // NUL-terminated buffer that outlives the call using it.
        unsafe {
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
            check((file_vtbl.save)(file_obj, link_w.as_ptr(), 1), "Save")
        }
    })
}

/// The file the shell link at `link` starts (`IShellLinkW::GetPath`, without resolving the link).
/// It is `None` when the link names no file, such as a link to a shell item.
#[cfg(windows)]
pub fn read_link(link: &Path) -> io::Result<Option<PathBuf>> {
    use com::check;
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};

    /// `STGM_READ`.
    const READ: u32 = 0;
    /// Room for the longest path a link can hold.
    const CAPACITY: usize = 32 * 1024;
    let link_w = wide(link.as_os_str());
    com::with_shell_link(|link_obj, vtbl, file_obj, file_vtbl| {
        let mut buffer = vec![0u16; CAPACITY];
        // SAFETY: the pointers and vtables come from `with_shell_link`, `link_w` is
        // NUL-terminated, and `buffer` holds `CAPACITY` characters, the size passed to GetPath.
        let hr = unsafe {
            check((file_vtbl.load)(file_obj, link_w.as_ptr(), READ), "Load")?;
            (vtbl.get_path)(
                link_obj,
                buffer.as_mut_ptr(),
                CAPACITY as i32,
                std::ptr::null_mut(),
                0,
            )
        };
        check(hr, "GetPath")?;
        let len = buffer.iter().position(|&c| c == 0).unwrap_or(0);
        // S_FALSE or an empty path: the link names no file.
        Ok((hr == 0 && len > 0).then(|| PathBuf::from(OsString::from_wide(&buffer[..len]))))
    })
}

/// Points the existing shell link at `link` at `target` (its folder as the working directory,
/// its icon) and keeps everything else the link holds: the command-line arguments (`-win`,
/// `-quickstart`, …), the description, the hotkey and the window state.
#[cfg(windows)]
pub fn retarget_link(link: &Path, target: &Path) -> io::Result<()> {
    use com::check;

    /// `STGM_READWRITE`.
    const READ_WRITE: u32 = 2;
    let target_w = wide(target.as_os_str());
    let folder_w = wide(target.parent().unwrap_or(target).as_os_str());
    let link_w = wide(link.as_os_str());
    com::with_shell_link(|link_obj, vtbl, file_obj, file_vtbl| {
        // SAFETY: the pointers and vtables come from `with_shell_link`, and every string is a
        // NUL-terminated buffer that outlives the call using it.
        unsafe {
            check(
                (file_vtbl.load)(file_obj, link_w.as_ptr(), READ_WRITE),
                "Load",
            )?;
            check((vtbl.set_path)(link_obj, target_w.as_ptr()), "SetPath")?;
            check(
                (vtbl.set_working_directory)(link_obj, folder_w.as_ptr()),
                "SetWorkingDirectory",
            )?;
            check(
                (vtbl.set_icon_location)(link_obj, target_w.as_ptr(), 0),
                "SetIconLocation",
            )?;
            check((file_vtbl.save)(file_obj, link_w.as_ptr(), 1), "Save")
        }
    })
}

/// The command-line arguments the shell link at `link` passes (`IShellLinkW::GetArguments`).
#[cfg(windows)]
pub fn link_arguments(link: &Path) -> io::Result<String> {
    use com::check;

    /// `STGM_READ`.
    const READ: u32 = 0;
    /// `INFOTIPSIZE`, the most a link's arguments hold.
    const CAPACITY: usize = 1024;
    let link_w = wide(link.as_os_str());
    com::with_shell_link(|link_obj, vtbl, file_obj, file_vtbl| {
        let mut buffer = vec![0u16; CAPACITY];
        // SAFETY: as in `read_link`, `buffer` holds `CAPACITY` characters, the size passed.
        unsafe {
            check((file_vtbl.load)(file_obj, link_w.as_ptr(), READ), "Load")?;
            check(
                (vtbl.get_arguments)(link_obj, buffer.as_mut_ptr(), CAPACITY as i32),
                "GetArguments",
            )?;
        }
        let len = buffer.iter().position(|&c| c == 0).unwrap_or(0);
        Ok(String::from_utf16_lossy(&buffer[..len]))
    })
}

/// Sets the command-line arguments of the existing shell link at `link`.
#[cfg(windows)]
pub fn set_link_arguments(link: &Path, arguments: &str) -> io::Result<()> {
    use com::check;

    const READ_WRITE: u32 = 2;
    let link_w = wide(link.as_os_str());
    let arguments_w = wide(std::ffi::OsStr::new(arguments));
    com::with_shell_link(|link_obj, vtbl, file_obj, file_vtbl| {
        // SAFETY: as in `retarget_link`.
        unsafe {
            check(
                (file_vtbl.load)(file_obj, link_w.as_ptr(), READ_WRITE),
                "Load",
            )?;
            check(
                (vtbl.set_arguments)(link_obj, arguments_w.as_ptr()),
                "SetArguments",
            )?;
            check((file_vtbl.save)(file_obj, link_w.as_ptr(), 1), "Save")
        }
    })
}

#[cfg(not(windows))]
pub fn retarget_link(_link: &Path, _target: &Path) -> io::Result<()> {
    write_link(_link, _target)
}

#[cfg(not(windows))]
pub fn write_link(_link: &Path, _target: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Shortcuts are only available on Windows",
    ))
}

#[cfg(not(windows))]
pub fn read_link(_link: &Path) -> io::Result<Option<PathBuf>> {
    let _ = wide;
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
            .join("genonline_launcher.exe");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, b"inert test fixture").unwrap();
        let shortcuts = SystemShortcuts::sandbox(dir.path());
        let link = shortcuts.write(Place::StartMenu, &target).unwrap();
        let bytes = std::fs::read(&link).unwrap();
        // The shell link header (HeaderSize 0x4C) and the target path in the link.
        assert_eq!(&bytes[..4], &[0x4C, 0, 0, 0]);
        let wide: Vec<u8> = "genonline_launcher.exe"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let ascii = b"genonline_launcher.exe";
        assert!(
            bytes.windows(wide.len()).any(|w| w == wide.as_slice())
                || bytes.windows(ascii.len()).any(|w| w == ascii),
            "the link does not name the launcher"
        );
        shortcuts.write(Place::StartMenu, &target).unwrap();
    }

    /// An old launcher's link is read (its target) and rewritten in place, in a
    /// temporary folder only.
    #[cfg(windows)]
    #[test]
    fn a_real_shell_link_is_read_and_rewritten_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("Zero Hour").join("GeneralsOnlineZH.exe");
        let new = dir
            .path()
            .join("LocalAppData")
            .join("GeneralsOnline")
            .join("genonline_launcher.exe");
        for exe in [&old, &new] {
            std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
            std::fs::write(exe, b"inert test fixture").unwrap();
        }
        let shortcuts = SystemShortcuts::sandbox(dir.path());
        let desktop = shortcuts.desktop.clone().unwrap();
        std::fs::create_dir_all(&desktop).unwrap();
        let link = desktop.join("GeneralsOnline.lnk");
        write_link(&link, &old).unwrap();
        // GetPath gives the long form of a short (8.3) temporary path: compare the files.
        let same = |found: Option<PathBuf>, expected: &Path| {
            let found = found.expect("the link names a file");
            assert_eq!(
                std::fs::canonicalize(found).unwrap(),
                std::fs::canonicalize(expected).unwrap()
            );
        };
        same(shortcuts.target(&link).unwrap(), &old);

        // The old shortcut's command-line flags (windowed mode, quick start) are the player's:
        // the takeover keeps every one of them.
        set_link_arguments(&link, "-win -quickstart").unwrap();
        shortcuts.write_at(&link, &new).unwrap();
        assert_eq!(link_arguments(&link).unwrap(), "-win -quickstart");
        assert!(link.is_file());
        same(shortcuts.target(&link).unwrap(), &new);
        // A pinned taskbar link is one of its folders.
        let taskbar = shortcuts.taskbar.clone().unwrap();
        std::fs::create_dir_all(&taskbar).unwrap();
        let pin = taskbar.join("GeneralsOnline.lnk");
        write_link(&pin, &old).unwrap();
        shortcuts.write_at(&pin, &new).unwrap();
        same(shortcuts.target(&pin).unwrap(), &new);
        assert_eq!(
            shortcuts.link_folders(),
            [
                desktop.clone(),
                shortcuts.programs.clone().unwrap(),
                taskbar
            ]
        );
        // A link outside its folders is never written.
        let outside = dir.path().join("elsewhere.lnk");
        assert!(shortcuts.write_at(&outside, &new).is_err());
        assert!(!outside.exists());
        // Not a link: an error, not a target.
        let text = desktop.join("notes.lnk");
        std::fs::write(&text, b"not a shell link").unwrap();
        assert!(shortcuts.target(&text).is_err());
    }
}
