//! Retires the installs this launcher replaces: the Velopack-installed C# launcher and the Inno
//! Setup game-client installer.
//!
//! Neither old uninstaller is ever run. Velopack's runs the C# cleanup hook, which deletes game
//! files, the Documents data folders and the launcher settings. Inno's deletes game files this
//! launcher now manages. So only their program files, shortcuts and uninstall entries go. Player
//! data stays where it is, because this launcher reads the same locations. The Inno install's
//! in-folder launcher (`GeneralsOnlineZH.exe`) goes at Install ([`remove_game_folder_launchers`]):
//! from the chosen Zero Hour folder when the player may write there, and from the folders the
//! machine's administrator-only records name in the `retire_old_launcher_machine` job. One that
//! cannot be deleted is left to the game update (`delete_before_update` in the embedded
//! configuration).
//!
//! Each step is idempotent. The uninstall entry is removed last, so a step that fails (a file in
//! use, a key that needs administrator rights) is retried on the next run.

use crate::registry::{Hive, View};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub const AREA: &str = "Legacy";

/// The Velopack app id of the C# launcher: its folder under Local AppData and its uninstall key.
pub const VELOPACK_ID: &str = "GeneralsOnline.Launcher";
/// The uninstall key of the Inno Setup game-client installer (per machine, 32-bit view).
pub const INNO_KEY: &str = "{F725F676-2538-4354-9AC3-44C7C968FCFF}_is1";
/// The shortcut name the Inno installer used for its Start menu and desktop links.
pub const INNO_SHORTCUT: &str = "GeneralsOnline.lnk";

const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
/// Velopack's own updater; its presence marks a folder as a Velopack install.
const VELOPACK_UPDATER: &str = "Update.exe";

/// The registry operations retirement needs, so tests never touch the machine.
pub trait Registry {
    fn exists(&self, hive: Hive, view: View, key: &str) -> bool;
    fn read_string(&self, hive: Hive, view: View, key: &str, value: &str) -> Option<String>;
    /// Deletes `key` and everything under it.
    fn delete_tree(&self, hive: Hive, view: View, key: &str) -> io::Result<()>;
}

/// The real registry.
pub struct SystemRegistry;

impl Registry for SystemRegistry {
    fn exists(&self, hive: Hive, view: View, key: &str) -> bool {
        crate::registry::key_exists(hive, view, key)
    }

    fn read_string(&self, hive: Hive, view: View, key: &str, value: &str) -> Option<String> {
        crate::registry::read_string(hive, view, key, value)
    }

    fn delete_tree(&self, hive: Hive, view: View, key: &str) -> io::Result<()> {
        crate::registry::delete_tree(hive, view, key)
    }
}

/// A registry with nothing in it, for a `--data-dir` sandbox: it finds no old install and deletes
/// nothing, so the real machine is never read for, or changed by, retirement.
pub struct NoRegistry;

impl Registry for NoRegistry {
    fn exists(&self, _hive: Hive, _view: View, _key: &str) -> bool {
        false
    }

    fn read_string(&self, _hive: Hive, _view: View, _key: &str, _value: &str) -> Option<String> {
        None
    }

    fn delete_tree(&self, _hive: Hive, _view: View, _key: &str) -> io::Result<()> {
        Ok(())
    }
}

/// The folder of the pinned taskbar shortcuts, below Roaming AppData.
pub const TASKBAR_PINS: &str = r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar";

/// The Inno install's own launcher in the game folder.
pub const GAME_FOLDER_LAUNCHER: &str = "GeneralsOnlineZH.exe";

/// Deletes the Inno install's own launcher, exactly `<folder>\GeneralsOnlineZH.exe` and only a
/// regular file, from each of `folders`. A missing file is fine; one that cannot be deleted (in
/// use, no rights) is logged and left to the game update (`delete_before_update`). Returns the
/// files deleted.
pub fn remove_game_folder_launchers(folders: &[PathBuf]) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    for folder in folders {
        let exe = folder.join(GAME_FOLDER_LAUNCHER);
        if !fs::symlink_metadata(&exe).is_ok_and(|meta| meta.is_file()) {
            continue;
        }
        match fs::remove_file(&exe) {
            Ok(()) => {
                crate::log::info(AREA, &format!("Removed the old launcher {}", exe.display()));
                removed.push(exe);
            }
            Err(error) => crate::log::warning(
                AREA,
                &format!(
                    "Could not remove the old launcher {} ({error}); the game update removes it",
                    exe.display()
                ),
            ),
        }
    }
    removed
}

/// What of an old Generals Online install is on this machine. Any of it makes setup offer the
/// upgrade (LAUNCHER_LIFECYCLE §2.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OldInstall {
    /// The Velopack C# launcher: its folder (with Velopack's updater) or its per-user uninstall
    /// entry.
    pub velopack: bool,
    /// The Inno Setup install's per-machine uninstall entry: removing its pieces needs
    /// administrator rights (the `retire_old_launcher_machine` job).
    pub inno: bool,
    /// `GeneralsOnlineZH.exe` in one of the game folders looked at.
    pub game_folder: bool,
}

impl OldInstall {
    pub fn found(&self) -> bool {
        self.velopack || self.inno || self.game_folder
    }
}

/// Looks for the old launchers (read-only): the Velopack folder and entry, the Inno entry, and
/// `GeneralsOnlineZH.exe` in `game_folders`.
pub fn find_old_install(
    folders: &Folders,
    registry: &dyn Registry,
    game_folders: &[PathBuf],
) -> OldInstall {
    let velopack_key = format!(r"{UNINSTALL}\{VELOPACK_ID}");
    let inno_key = format!(r"{UNINSTALL}\{INNO_KEY}");
    // The same rule as `retire_velopack`: only a folder with Velopack's updater is Velopack's.
    let velopack_folder = folders
        .local_app_data
        .as_ref()
        .is_some_and(|dir| dir.join(VELOPACK_ID).join(VELOPACK_UPDATER).is_file());
    OldInstall {
        velopack: velopack_folder
            || !registered_views(registry, Hive::CurrentUser, &velopack_key).is_empty(),
        inno: !registered_views(registry, Hive::LocalMachine, &inno_key).is_empty(),
        game_folder: game_folders
            .iter()
            .any(|folder| folder.join(GAME_FOLDER_LAUNCHER).is_file()),
    }
}

/// Whether a shortcut target starts an old launcher: an exe in the Velopack app folder, or the
/// Inno install's `GeneralsOnlineZH.exe` (case-insensitive).
pub fn is_old_launcher_target(target: &Path) -> bool {
    let is_exe = target
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    let named_game_launcher = target
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case(GAME_FOLDER_LAUNCHER));
    let in_velopack_folder = target.components().any(|part| {
        part.as_os_str()
            .to_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(VELOPACK_ID))
    });
    is_exe && (named_game_launcher || in_velopack_folder)
}

/// The shell folders retirement looks in. A folder that could not be resolved is `None` and
/// skipped.
#[derive(Clone, Debug, Default)]
pub struct Folders {
    pub local_app_data: Option<PathBuf>,
    /// The user's desktop.
    pub desktop: Option<PathBuf>,
    /// The user's Start menu `Programs` folder.
    pub programs: Option<PathBuf>,
    /// The user's pinned taskbar shortcuts ([`TASKBAR_PINS`] under Roaming AppData).
    pub taskbar: Option<PathBuf>,
    /// The all-users desktop.
    pub common_desktop: Option<PathBuf>,
    /// The all-users Start menu `Programs` folder.
    pub common_programs: Option<PathBuf>,
}

impl Folders {
    /// The real known folders.
    pub fn system() -> Self {
        #[cfg(windows)]
        {
            use crate::paths::known_folder;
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

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing of that install was found.
    NotFound,
    /// Its files, shortcuts and uninstall entry are gone.
    Retired,
    /// A step failed; the uninstall entry was kept so the next run tries again.
    Failed(String),
}

/// Removes the Velopack-installed C# launcher: its folder under Local AppData, the shortcuts that
/// point into it and its per-user uninstall entry. Needs no administrator rights.
pub fn retire_velopack(folders: &Folders, registry: &dyn Registry) -> Outcome {
    let key = format!(r"{UNINSTALL}\{VELOPACK_ID}");
    let registered = registered_views(registry, Hive::CurrentUser, &key);
    let root = folders
        .local_app_data
        .as_ref()
        .map(|dir| dir.join(VELOPACK_ID));
    // A folder without Velopack's updater is not one Velopack made: never delete it.
    let installed = root
        .as_ref()
        .is_some_and(|root| root.join(VELOPACK_UPDATER).is_file());
    if registered.is_empty() && !installed {
        return Outcome::NotFound;
    }
    if installed
        && let Some(root) = &root
        && let Err(error) = fs::remove_dir_all(root)
    {
        return Outcome::Failed(format!("Could not remove {}: {error}", root.display()));
    }
    let marker = format!(r"\{VELOPACK_ID}\");
    for dir in [&folders.desktop, &folders.programs].into_iter().flatten() {
        if let Err(error) = remove_shortcuts_pointing_into(dir, &marker) {
            return Outcome::Failed(format!(
                "Could not remove the old shortcuts in {}: {error}",
                dir.display()
            ));
        }
    }
    delete_keys(registry, Hive::CurrentUser, &key, &registered)
}

/// Removes what the Inno Setup game-client installer left besides the game files: its uninstaller
/// folder, its Start menu and desktop shortcuts and its per-machine uninstall entry. Needs
/// administrator rights; without them the entry stays and this is retried later.
pub fn retire_inno(folders: &Folders, registry: &dyn Registry) -> Outcome {
    let key = format!(r"{UNINSTALL}\{INNO_KEY}");
    let registered = registered_views(registry, Hive::LocalMachine, &key);
    if registered.is_empty() {
        return Outcome::NotFound;
    }
    for view in &registered {
        let uninstaller = registry
            .read_string(Hive::LocalMachine, *view, &key, "UninstallString")
            .and_then(|command| inno_uninstaller_path(&command));
        if let Some(uninstaller) = uninstaller
            && let Err(error) = remove_inno_uninstaller(&uninstaller)
        {
            return Outcome::Failed(format!(
                "Could not remove the old uninstaller {}: {error}",
                uninstaller.display()
            ));
        }
    }
    for dir in [&folders.common_programs, &folders.common_desktop]
        .into_iter()
        .flatten()
    {
        if let Err(error) = remove_file_if_present(&dir.join(INNO_SHORTCUT)) {
            return Outcome::Failed(format!(
                "Could not remove the old shortcut in {}: {error}",
                dir.display()
            ));
        }
    }
    delete_keys(registry, Hive::LocalMachine, &key, &registered)
}

/// Retires the per-user install at startup. Never call this with a `--data-dir` sandbox: it acts
/// on the real machine.
pub fn retire_user_installs() {
    retire_user_installs_in(&Folders::system(), &SystemRegistry);
}

/// [`retire_user_installs`] in the given folders and registry (setup's Install step passes the
/// sandbox stand-ins under `--data-dir`).
pub fn retire_user_installs_in(folders: &Folders, registry: &dyn Registry) {
    report(
        "the old Velopack launcher",
        retire_velopack(folders, registry),
    );
}

/// Retires the per-machine install from the elevated update helper. Never call this with a
/// `--data-dir` sandbox: it acts on the real machine.
pub fn retire_machine_installs() {
    report(
        "the old Inno Setup install",
        retire_inno(&Folders::system(), &SystemRegistry),
    );
}

fn report(what: &str, outcome: Outcome) {
    match outcome {
        Outcome::NotFound => {}
        Outcome::Retired => crate::log::info(AREA, &format!("Removed {what}")),
        Outcome::Failed(message) => crate::log::warning(
            AREA,
            &format!("Could not remove {what}, retrying next time: {message}"),
        ),
    }
}

fn registered_views(registry: &dyn Registry, hive: Hive, key: &str) -> Vec<View> {
    [View::Registry64, View::Registry32]
        .into_iter()
        .filter(|view| registry.exists(hive, *view, key))
        .collect()
}

fn delete_keys(registry: &dyn Registry, hive: Hive, key: &str, views: &[View]) -> Outcome {
    for view in views {
        // Both views can name the same key (HKCU is shared): check again before each delete.
        if registry.exists(hive, *view, key)
            && let Err(error) = registry.delete_tree(hive, *view, key)
        {
            return Outcome::Failed(format!(
                "Could not remove the uninstall entry {key}: {error}"
            ));
        }
    }
    Outcome::Retired
}

/// The uninstaller an `UninstallString` names (`"C:\...\unins000.exe" /SILENT`, quoted or not),
/// but only an absolute path whose file name is an Inno uninstaller (`unins###.exe`). Anything
/// else is `None`: the entry is still removed, the files are left alone.
fn inno_uninstaller_path(command: &str) -> Option<PathBuf> {
    let command = command.trim();
    let path = match command.strip_prefix('"') {
        Some(rest) => &rest[..rest.find('"')?],
        None => command.split_once(' ').map_or(command, |(path, _)| path),
    };
    let path = PathBuf::from(path);
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    (path.is_absolute() && name.ends_with(".exe") && is_inno_uninstaller(&name)).then_some(path)
}

/// Deletes exactly that uninstaller with its `.dat` and `.msg`, then its folder if nothing else is
/// left. Another app's uninstaller in a shared folder (`unins000` next to ours) is kept.
fn remove_inno_uninstaller(exe: &Path) -> io::Result<()> {
    for extension in ["exe", "dat", "msg"] {
        remove_file_if_present(&exe.with_extension(extension))?;
    }
    if let Some(dir) = exe.parent() {
        // Not empty: something else lives there, so the folder stays.
        let _ = fs::remove_dir(dir);
    }
    Ok(())
}

fn is_inno_uninstaller(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return false;
    };
    matches!(extension, "exe" | "dat" | "msg")
        && stem.len() == 8
        && stem.starts_with("unins")
        && stem[5..].bytes().all(|b| b.is_ascii_digit())
}

/// Deletes the `.lnk` files directly in `dir` whose stored target path contains `marker`
/// (case-insensitive, ANSI or UTF-16).
fn remove_shortcuts_pointing_into(dir: &Path, marker: &str) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let is_link = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
        if is_link && entry.file_type()?.is_file() && link_mentions(&fs::read(&path)?, marker) {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

fn link_mentions(bytes: &[u8], marker: &str) -> bool {
    let haystack = bytes.to_ascii_lowercase();
    let ansi = marker.to_ascii_lowercase().into_bytes();
    let wide: Vec<u8> = ansi.iter().flat_map(|b| [*b, 0]).collect();
    contains(&haystack, &ansi) || contains(&haystack, &wide)
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

fn remove_file_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::HashMap};

    type Values = HashMap<String, String>;

    /// Keys are case-insensitive, like the real registry.
    #[derive(Default)]
    struct FakeRegistry {
        keys: RefCell<HashMap<(Hive, View, String), Values>>,
        deny_deletes: bool,
    }

    impl FakeRegistry {
        fn with_key(self, hive: Hive, view: View, key: &str, values: &[(&str, &str)]) -> Self {
            self.keys.borrow_mut().insert(
                (hive, view, key.to_ascii_lowercase()),
                values
                    .iter()
                    .map(|(n, v)| (n.to_string(), v.to_string()))
                    .collect(),
            );
            self
        }

        fn has(&self, hive: Hive, view: View, key: &str) -> bool {
            self.exists(hive, view, key)
        }
    }

    impl Registry for FakeRegistry {
        fn exists(&self, hive: Hive, view: View, key: &str) -> bool {
            self.keys
                .borrow()
                .contains_key(&(hive, view, key.to_ascii_lowercase()))
        }
        fn read_string(&self, hive: Hive, view: View, key: &str, value: &str) -> Option<String> {
            self.keys
                .borrow()
                .get(&(hive, view, key.to_ascii_lowercase()))?
                .get(value)
                .cloned()
        }
        fn delete_tree(&self, hive: Hive, view: View, key: &str) -> io::Result<()> {
            if self.deny_deletes {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            self.keys
                .borrow_mut()
                .remove(&(hive, view, key.to_ascii_lowercase()));
            Ok(())
        }
    }

    fn velopack_key() -> String {
        format!(r"{UNINSTALL}\{VELOPACK_ID}")
    }

    fn inno_key() -> String {
        // The real entry lives under the upper-case `SOFTWARE` spelling.
        format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{INNO_KEY}")
    }

    struct Machine {
        _dir: tempfile::TempDir,
        root: PathBuf,
        folders: Folders,
    }

    fn machine() -> Machine {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let folders = Folders {
            local_app_data: Some(root.join("LocalAppData")),
            desktop: Some(root.join("Desktop")),
            programs: Some(root.join("Programs")),
            taskbar: Some(root.join("TaskBar")),
            common_desktop: Some(root.join("PublicDesktop")),
            common_programs: Some(root.join("CommonPrograms")),
        };
        for dir in [
            &folders.local_app_data,
            &folders.desktop,
            &folders.programs,
            &folders.common_desktop,
            &folders.common_programs,
        ] {
            fs::create_dir_all(dir.as_ref().unwrap()).unwrap();
        }
        Machine {
            _dir: dir,
            root,
            folders,
        }
    }

    fn write(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    /// A stand-in for a shell link: binary noise around the target stored as UTF-16, the way a
    /// real `.lnk` keeps its relative path and working directory.
    fn link_to(target: &Path) -> Vec<u8> {
        let mut bytes = vec![0x4c, 0, 0, 0, 1, 0x14, 2, 0];
        bytes.extend(
            target
                .to_string_lossy()
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        bytes.extend([0, 0, 0xff]);
        bytes
    }

    fn velopack_install(m: &Machine) -> PathBuf {
        let root = m.folders.local_app_data.as_ref().unwrap().join(VELOPACK_ID);
        write(&root.join("Update.exe"), b"velopack");
        write(&root.join("current").join("Launcher.exe"), b"old launcher");
        write(&root.join("packages").join("x.nupkg"), b"package");
        root
    }

    #[test]
    fn velopack_removes_the_folder_its_shortcuts_and_the_uninstall_entry() {
        let m = machine();
        let root = velopack_install(&m);
        let desktop = m.folders.desktop.clone().unwrap();
        let programs = m.folders.programs.clone().unwrap();
        // Velopack links point at the stub in the app folder; a different case must still match.
        let old_target = PathBuf::from(
            root.to_string_lossy()
                .replace(VELOPACK_ID, "generalsonline.launcher"),
        )
        .join("Launcher.exe");
        write(&desktop.join("GeneralsOnline.lnk"), &link_to(&old_target));
        write(&programs.join("GeneralsOnline.lnk"), &link_to(&old_target));
        // The new launcher's own links and unrelated links stay.
        let new_target = m
            .root
            .join("Generals Online")
            .join("genonline_launcher.exe");
        write(&desktop.join("Generals Online.lnk"), &link_to(&new_target));
        write(
            &programs.join("Other.lnk"),
            &link_to(&m.root.join("other.exe")),
        );
        // Player data the new launcher reads stays.
        let data = m
            .folders
            .local_app_data
            .as_ref()
            .unwrap()
            .join("GeneralsOnline")
            .join("community-patch-versions.json");
        write(&data, b"{}");
        let registry = FakeRegistry::default().with_key(
            Hive::CurrentUser,
            View::Registry64,
            &velopack_key(),
            &[],
        );

        assert_eq!(retire_velopack(&m.folders, &registry), Outcome::Retired);

        assert!(!root.exists());
        assert!(!desktop.join("GeneralsOnline.lnk").exists());
        assert!(!programs.join("GeneralsOnline.lnk").exists());
        assert!(desktop.join("Generals Online.lnk").exists());
        assert!(programs.join("Other.lnk").exists());
        assert!(data.exists());
        assert!(!registry.has(Hive::CurrentUser, View::Registry64, &velopack_key()));
    }

    #[test]
    fn velopack_entry_alone_is_still_removed() {
        let m = machine();
        let registry = FakeRegistry::default()
            .with_key(Hive::CurrentUser, View::Registry64, &velopack_key(), &[])
            .with_key(Hive::CurrentUser, View::Registry32, &velopack_key(), &[]);

        assert_eq!(retire_velopack(&m.folders, &registry), Outcome::Retired);

        assert!(!registry.has(Hive::CurrentUser, View::Registry64, &velopack_key()));
        assert!(!registry.has(Hive::CurrentUser, View::Registry32, &velopack_key()));
    }

    #[test]
    fn velopack_not_installed_touches_nothing() {
        let m = machine();
        // A folder with that name but without Velopack's updater is not Velopack's.
        let foreign = m.folders.local_app_data.as_ref().unwrap().join(VELOPACK_ID);
        write(&foreign.join("notes.txt"), b"keep");

        assert_eq!(
            retire_velopack(&m.folders, &FakeRegistry::default()),
            Outcome::NotFound
        );

        assert!(foreign.join("notes.txt").exists());
    }

    #[cfg(windows)]
    #[test]
    fn velopack_keeps_the_entry_when_the_folder_is_in_use() {
        let m = machine();
        let root = velopack_install(&m);
        let registry = FakeRegistry::default().with_key(
            Hive::CurrentUser,
            View::Registry64,
            &velopack_key(),
            &[],
        );
        // An open handle without delete sharing blocks the removal, like a running old launcher.
        let _held = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(root.join("current").join("Launcher.exe"))
                .unwrap()
        };

        let outcome = retire_velopack(&m.folders, &registry);

        assert!(matches!(outcome, Outcome::Failed(_)), "{outcome:?}");
        assert!(registry.has(Hive::CurrentUser, View::Registry64, &velopack_key()));
    }

    fn uninstall_string(dir: &Path, stem: &str) -> String {
        format!("\"{}\" /SILENT", dir.join(format!("{stem}.exe")).display())
    }

    fn inno_install(m: &Machine) -> (PathBuf, PathBuf) {
        let install = m.root.join("Program Files (x86)").join("GeneralsOnline");
        for name in ["unins000.exe", "unins000.dat", "unins000.msg"] {
            write(&install.join(name), b"inno");
        }
        let game = m.root.join("Zero Hour");
        write(&game.join("GeneralsOnlineZH.exe"), b"game");
        write(
            &game
                .join("plugins")
                .join("easyanticheat")
                .join("easyanticheat.dll"),
            b"eac",
        );
        (install, game)
    }

    /// LAUNCHER_LIFECYCLE 2.3: exactly the in-folder launcher goes, nothing else in the folder; a
    /// folder without it, or with a folder of that name, is left as it is.
    #[test]
    fn only_the_game_folders_old_launcher_is_removed() {
        let m = machine();
        let (_, game) = inno_install(&m);
        write(&game.join("GeneralsOnlineZH_60.exe"), b"client");
        let empty = m.root.join("Empty");
        fs::create_dir_all(&empty).unwrap();
        let squatter = m.root.join("Squatter");
        fs::create_dir_all(squatter.join(GAME_FOLDER_LAUNCHER)).unwrap();

        let removed = remove_game_folder_launchers(&[game.clone(), empty, squatter.clone()]);

        assert_eq!(removed, [game.join(GAME_FOLDER_LAUNCHER)]);
        assert!(!game.join(GAME_FOLDER_LAUNCHER).exists());
        assert!(game.join("GeneralsOnlineZH_60.exe").exists());
        assert!(
            game.join("plugins")
                .join("easyanticheat")
                .join("easyanticheat.dll")
                .exists()
        );
        assert!(squatter.join(GAME_FOLDER_LAUNCHER).is_dir());
        // Idempotent.
        assert!(remove_game_folder_launchers(&[game]).is_empty());
    }

    #[test]
    fn inno_removes_its_uninstaller_shortcuts_and_entry_but_never_game_files() {
        let m = machine();
        let (install, game) = inno_install(&m);
        let programs = m.folders.common_programs.clone().unwrap();
        let desktop = m.folders.common_desktop.clone().unwrap();
        write(&programs.join(INNO_SHORTCUT), b"link");
        write(&desktop.join(INNO_SHORTCUT), b"link");
        write(&programs.join("Steam.lnk"), b"link");
        let registry = FakeRegistry::default().with_key(
            Hive::LocalMachine,
            View::Registry32,
            &inno_key(),
            &[("UninstallString", &uninstall_string(&install, "unins000"))],
        );

        assert_eq!(retire_inno(&m.folders, &registry), Outcome::Retired);

        assert!(!install.exists());
        assert!(!programs.join(INNO_SHORTCUT).exists());
        assert!(!desktop.join(INNO_SHORTCUT).exists());
        assert!(programs.join("Steam.lnk").exists());
        assert!(game.join("GeneralsOnlineZH.exe").exists());
        assert!(
            game.join("plugins")
                .join("easyanticheat")
                .join("easyanticheat.dll")
                .exists()
        );
        assert!(!registry.has(Hive::LocalMachine, View::Registry32, &inno_key()));
    }

    #[test]
    fn inno_removes_only_the_uninstaller_its_entry_names() {
        let m = machine();
        let (install, _) = inno_install(&m);
        // Another Inno app shares the folder: its uninstaller is unins000, ours is unins001.
        for name in ["unins001.exe", "unins001.dat", "unins001.msg"] {
            write(&install.join(name), b"ours");
        }
        write(&install.join("readme.txt"), b"keep");
        let registry = FakeRegistry::default().with_key(
            Hive::LocalMachine,
            View::Registry32,
            &inno_key(),
            &[("UninstallString", &uninstall_string(&install, "unins001"))],
        );

        assert_eq!(retire_inno(&m.folders, &registry), Outcome::Retired);

        for name in ["unins001.exe", "unins001.dat", "unins001.msg"] {
            assert!(!install.join(name).exists(), "{name}");
        }
        for name in ["unins000.exe", "unins000.dat", "unins000.msg", "readme.txt"] {
            assert!(install.join(name).exists(), "{name}");
        }
        assert!(!registry.has(Hive::LocalMachine, View::Registry32, &inno_key()));
    }

    #[test]
    fn inno_ignores_an_uninstall_string_that_is_not_an_absolute_inno_uninstaller() {
        for command in [
            "",
            "unins000.exe",
            r"..\unins000.exe",
            r"C:\Games\Zero Hour\generals.exe",
            r"C:\Games\unins000.dll",
            r"C:\Games\unins000.dat",
            r"C:\Games\",
            r#""C:\Games\unins000.exe"#,
        ] {
            assert_eq!(inno_uninstaller_path(command), None, "{command}");
        }
        assert_eq!(
            inno_uninstaller_path(
                r#""C:\Program Files (x86)\GeneralsOnline\unins000.exe" /SILENT"#
            ),
            Some(PathBuf::from(
                r"C:\Program Files (x86)\GeneralsOnline\unins000.exe"
            ))
        );
        assert_eq!(
            inno_uninstaller_path(r"C:\GO\UNINS002.EXE /SILENT"),
            Some(PathBuf::from(r"C:\GO\UNINS002.EXE"))
        );
    }

    #[test]
    fn inno_with_an_unusable_uninstall_string_removes_only_the_entry_and_shortcuts() {
        let m = machine();
        let (install, _) = inno_install(&m);
        let registry = FakeRegistry::default().with_key(
            Hive::LocalMachine,
            View::Registry32,
            &inno_key(),
            &[("UninstallString", "unins000.exe")],
        );

        assert_eq!(retire_inno(&m.folders, &registry), Outcome::Retired);

        assert!(install.join("unins000.exe").exists());
        assert!(!registry.has(Hive::LocalMachine, View::Registry32, &inno_key()));
    }

    #[test]
    fn inno_without_rights_keeps_its_entry_for_a_later_try() {
        let m = machine();
        let (install, _) = inno_install(&m);
        let registry = FakeRegistry {
            deny_deletes: true,
            ..FakeRegistry::default()
        }
        .with_key(
            Hive::LocalMachine,
            View::Registry32,
            &inno_key(),
            &[("UninstallString", &uninstall_string(&install, "unins000"))],
        );

        let outcome = retire_inno(&m.folders, &registry);

        assert!(matches!(outcome, Outcome::Failed(_)), "{outcome:?}");
        assert!(registry.has(Hive::LocalMachine, View::Registry32, &inno_key()));
    }

    #[test]
    fn inno_not_installed_touches_nothing() {
        let m = machine();
        let programs = m.folders.common_programs.clone().unwrap();
        write(&programs.join(INNO_SHORTCUT), b"link");

        assert_eq!(
            retire_inno(&m.folders, &FakeRegistry::default()),
            Outcome::NotFound
        );

        assert!(programs.join(INNO_SHORTCUT).exists());
    }

    /// T6 (S3): each old install setup recognises makes it offer the upgrade.
    #[test]
    fn each_old_install_is_found_and_nothing_means_a_fresh_install() {
        let m = machine();
        let none = find_old_install(&m.folders, &FakeRegistry::default(), &[]);
        assert_eq!(none, OldInstall::default());
        assert!(!none.found());

        // The Velopack folder (with its updater).
        velopack_install(&m);
        let found = find_old_install(&m.folders, &FakeRegistry::default(), &[]);
        assert_eq!(
            found,
            OldInstall {
                velopack: true,
                ..OldInstall::default()
            }
        );
        assert!(found.found());

        // The Velopack entry alone.
        let m = machine();
        let registry = FakeRegistry::default().with_key(
            Hive::CurrentUser,
            View::Registry32,
            &velopack_key(),
            &[],
        );
        assert!(find_old_install(&m.folders, &registry, &[]).velopack);

        // The Inno entry (per machine).
        let registry = FakeRegistry::default().with_key(
            Hive::LocalMachine,
            View::Registry32,
            &inno_key(),
            &[],
        );
        let found = find_old_install(&m.folders, &registry, &[]);
        assert_eq!(
            found,
            OldInstall {
                inno: true,
                ..OldInstall::default()
            }
        );

        // GeneralsOnlineZH.exe in a game folder; a game folder without it is no old install.
        let (_, game) = inno_install(&m);
        let plain = m.root.join("Plain Zero Hour");
        fs::create_dir_all(&plain).unwrap();
        assert!(
            !find_old_install(
                &m.folders,
                &FakeRegistry::default(),
                std::slice::from_ref(&plain)
            )
            .found()
        );
        let found = find_old_install(&m.folders, &FakeRegistry::default(), &[plain, game]);
        assert_eq!(
            found,
            OldInstall {
                game_folder: true,
                ..OldInstall::default()
            }
        );
    }

    #[test]
    fn a_folder_without_velopacks_updater_is_no_old_install() {
        let m = machine();
        let foreign = m.folders.local_app_data.as_ref().unwrap().join(VELOPACK_ID);
        write(&foreign.join("notes.txt"), b"keep");
        assert!(!find_old_install(&m.folders, &FakeRegistry::default(), &[]).found());
    }

    #[test]
    fn old_launcher_targets_are_the_velopack_folder_and_the_game_folder_launcher() {
        for target in [
            r"C:\Users\p\AppData\Local\GeneralsOnline.Launcher\GeneralsOnline.exe",
            r"C:\Users\p\AppData\Local\generalsonline.launcher\current\Launcher.exe",
            r"C:\Games\Zero Hour\GeneralsOnlineZH.exe",
            r"D:\Steam\steamapps\common\ZH\generalsonlinezh.EXE",
        ] {
            assert!(is_old_launcher_target(Path::new(target)), "{target}");
        }
        for target in [
            r"C:\Users\p\AppData\Local\GeneralsOnline\genonline_launcher.exe",
            r"C:\Games\Zero Hour\generals.exe",
            r"C:\Games\GeneralsOnline.Launcher.txt",
            r"C:\Program Files\Steam\steam.exe",
        ] {
            assert!(!is_old_launcher_target(Path::new(target)), "{target}");
        }
    }

    #[test]
    fn the_sandbox_folders_stay_below_the_sandbox() {
        let root = Path::new(r"C:\Sandbox");
        let folders = Folders::sandbox(root);
        for folder in [
            &folders.local_app_data,
            &folders.desktop,
            &folders.programs,
            &folders.common_desktop,
            &folders.common_programs,
        ] {
            assert!(folder.as_ref().unwrap().starts_with(root), "{folder:?}");
        }
        // The same stand-ins setup writes its shortcuts to.
        let shortcuts = crate::shortcut::SystemShortcuts::sandbox(root);
        assert_eq!(shortcuts.desktop, folders.desktop);
        assert_eq!(shortcuts.programs, folders.programs);
        assert!(!NoRegistry.exists(Hive::CurrentUser, View::Registry64, &velopack_key()));
    }

    #[test]
    fn only_numbered_inno_uninstaller_files_match() {
        for name in ["unins000.exe", "UNINS001.DAT", "unins123.msg"] {
            assert!(is_inno_uninstaller(name), "{name}");
        }
        for name in [
            "unins00.exe",
            "unins000x.exe",
            "unins000.dll",
            "uninsabc.exe",
            "setup.exe",
        ] {
            assert!(!is_inno_uninstaller(name), "{name}");
        }
    }
}
