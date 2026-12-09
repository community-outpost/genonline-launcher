//! Per-user shortcuts to the launcher: the desktop and the Start menu entry "Generals Online"
//! (setup's Ready switches), and the old launcher's shortcuts an
//! upgrade points at the new exe.
//!
//! Writing and reading go through [`ShortcutWriter`], so tests never touch the real desktop or
//! Start menu. The platform profile gives the writer for the folders it is handed: the user's
//! known folders, or stand-ins below a `--data-dir` sandbox.

mod null;

pub use null::NullShortcuts;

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
    /// Writes a shell link at `link`, in any folder, that starts `target` in its own folder.
    fn write_link(&self, link: &Path, target: &Path) -> io::Result<()>;
    /// The folders whose links an upgrade takes over and uninstall removes by their target: the
    /// desktop, the Start menu `Programs` folder and the pinned taskbar.
    fn link_folders(&self) -> Vec<PathBuf>;

    /// Whether setup has a place for a new shortcut: the desktop or the Start menu.
    fn has_places(&self) -> bool {
        [Place::Desktop, Place::StartMenu]
            .into_iter()
            .any(|place| self.path(place).is_some())
    }
}
