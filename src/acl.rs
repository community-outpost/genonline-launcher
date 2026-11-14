//! Game folder write access (LAUNCHER_LIFECYCLE §4.1, S17).
//!
//! In setup's one administrator prompt, the elevated helper's `grant_generals_folder_access` and
//! `grant_zero_hour_folder_access` jobs give the Windows `Users` group (`S-1-5-32-545`) Modify on the Generals and Zero Hour folders, so
//! later game updates and game-folder fixes (the INI fix) need no prompt. The rules that keep it
//! safe, all enforced here:
//!
//! 1. The folders come only from Windows' administrator-only install records
//!    (`detect::machine_game_folders`, `HKLM`), never from setup, the pipe or the command line.
//! 2. A folder is accepted only when it is absolute and local, not a drive root, not under the
//!    Windows folder, has no reparse point on it or any ancestor, and holds a game by its archives
//!    ([`refusal`]).
//! 3. A folder the `Users` group (or a broader group: Authenticated Users, Interactive,
//!    Everyone) can already modify is left alone ([`users_can_write`]).
//! 4. Exactly one inheritable entry is added: `Users`, Modify, `(OI)(CI)` ([`grant_users_modify`]).
//!    It is set on a handle opened without following links, after checking again that the handle
//!    is the plain folder that was checked. It is never undone (it stays after uninstall).
//!
//! Nothing elevated ever executes from those folders: the helper and every installer it runs come
//! from its own staging folder or Program Files (§4.1 rule 2, `updater::helper`).
//!
//! Setup's Ready step previews the same decision without elevation ([`preview`]).

use crate::{detect, fsutil};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
};

/// The `Users` group.
pub const USERS_SID: &str = "S-1-5-32-545";
/// Groups whose write access counts as "writable by Users": Users, Authenticated Users,
/// Interactive and Everyone.
const BROAD_SIDS: [&str; 4] = [USERS_SID, "S-1-5-11", "S-1-5-4", "S-1-1-0"];
/// Modify: read, write, execute and delete (`icacls` `M`).
pub const MODIFY: u32 = 0x0013_01BF;

/// What the helper did with one folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// `Users` got Modify, inheritable.
    Granted,
    /// `Users` (or a broader group) can already modify it: left alone.
    AlreadyWritable,
    /// Not a local absolute path.
    NotAbsolute,
    DriveRoot,
    /// Inside the Windows folder.
    UnderWindows,
    /// The folder or an ancestor is a junction or symbolic link.
    ReparsePoint,
    /// Holds no Generals or Zero Hour archives.
    NotGameFolder,
    /// Its owner is not Administrators, SYSTEM or TrustedInstaller (a folder a user created).
    NotAdminOwned,
    /// The access could not be read or changed.
    Failed(String),
}

impl Outcome {
    /// Every outcome but a failure: granted, or skipped for a rule.
    pub fn is_ok(&self) -> bool {
        !matches!(self, Outcome::Failed(_))
    }
}

/// One folder of the job's result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderGrant {
    pub path: PathBuf,
    pub outcome: Outcome,
}

/// The owners a folder may have to be opened: Administrators, SYSTEM and TrustedInstaller.
pub const ADMIN_OWNERS: [&str; 3] = [
    "S-1-5-32-544",
    "S-1-5-18",
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
];

/// The error [`grant_users_modify`] returns for a folder whose owner is not an administrator
/// owner (checked on the opened handle).
#[derive(Debug)]
pub struct NotAdminOwned;

impl std::fmt::Display for NotAdminOwned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the folder is not owned by Administrators, SYSTEM or TrustedInstaller")
    }
}

impl std::error::Error for NotAdminOwned {}

/// The machine, as far as folder access goes; faked in tests.
pub trait FolderAccess {
    /// `Users` (or a broader group) can already modify files in `folder` and its subfolders.
    fn users_can_write(&self, folder: &Path) -> io::Result<bool>;
    /// The folder's owner is one of [`ADMIN_OWNERS`].
    fn admin_owned(&self, folder: &Path) -> io::Result<bool>;
    /// Adds `Users`: Modify, `(OI)(CI)` to `folder` (refused with [`NotAdminOwned`] when the
    /// opened folder's owner is not an administrator owner).
    fn grant_users_modify(&self, folder: &Path) -> io::Result<()>;
    /// The Windows folder (`GetSystemWindowsDirectoryW`); `None` refuses every folder.
    fn windows_dir(&self) -> Option<PathBuf>;
}

/// The real machine.
pub struct SystemFolderAccess;

impl FolderAccess for SystemFolderAccess {
    fn users_can_write(&self, folder: &Path) -> io::Result<bool> {
        users_can_write(folder)
    }
    fn admin_owned(&self, folder: &Path) -> io::Result<bool> {
        Ok(ADMIN_OWNERS.contains(&owner(folder)?.as_str()))
    }
    fn grant_users_modify(&self, folder: &Path) -> io::Result<()> {
        grant_users_modify(folder)
    }
    fn windows_dir(&self) -> Option<PathBuf> {
        windows_dir()
    }
}

/// The rule a folder breaks (rule 2 of the module docs), or `None` when it may be opened.
pub fn refusal(folder: &Path, windows: Option<&Path>) -> Option<Outcome> {
    let text = folder.to_string_lossy();
    let trimmed = text.trim_end_matches('\\');
    if trimmed.len() <= 2 && trimmed.ends_with(':') {
        return Some(Outcome::DriveRoot);
    }
    if !detect::is_local_absolute_directory(trimmed) {
        return Some(Outcome::NotAbsolute);
    }
    match windows {
        Some(windows) if !fsutil::is_within_or_equal(windows, folder) => {}
        _ => return Some(Outcome::UnderWindows),
    }
    if fsutil::has_reparse_ancestor(folder).unwrap_or(true) {
        return Some(Outcome::ReparsePoint);
    }
    if detect::game_of_folder(folder).is_none() {
        return Some(Outcome::NotGameFolder);
    }
    None
}

/// Whether the helper opens `folder`: `Ok` to grant, else the outcome that skips it (a broken
/// rule, a non-administrator owner, already writable, or a failure to read).
fn decide(folder: &Path, windows: Option<&Path>, access: &dyn FolderAccess) -> Result<(), Outcome> {
    if let Some(outcome) = refusal(folder, windows) {
        return Err(outcome);
    }
    match access.admin_owned(folder) {
        Ok(true) => {}
        Ok(false) => return Err(Outcome::NotAdminOwned),
        Err(error) => return Err(Outcome::Failed(error.to_string())),
    }
    match access.users_can_write(folder) {
        Ok(false) => Ok(()),
        Ok(true) => Err(Outcome::AlreadyWritable),
        Err(error) => Err(Outcome::Failed(error.to_string())),
    }
}

/// `folders` without the second spelling of a folder already listed.
fn distinct(folders: &[PathBuf]) -> Vec<PathBuf> {
    let mut seen: Vec<PathBuf> = Vec::new();
    for folder in folders {
        if !seen.iter().any(|done| same_folder(done, folder)) {
            seen.push(folder.clone());
        }
    }
    seen
}

/// The helper's job: for each folder of the machine's records (deduplicated), checks the rules,
/// leaves a writable one alone and grants `Users` Modify on the rest. One folder failing never
/// stops the others.
pub fn grant_game_folders(folders: &[PathBuf], access: &dyn FolderAccess) -> Vec<FolderGrant> {
    let windows = access.windows_dir();
    distinct(folders)
        .into_iter()
        .map(|folder| {
            let outcome = match decide(&folder, windows.as_deref(), access) {
                Err(outcome) => outcome,
                Ok(()) => match access.grant_users_modify(&folder) {
                    Ok(()) => Outcome::Granted,
                    Err(error)
                        if error
                            .get_ref()
                            .is_some_and(|inner| inner.is::<NotAdminOwned>()) =>
                    {
                        Outcome::NotAdminOwned
                    }
                    Err(error) => Outcome::Failed(error.to_string()),
                },
            };
            FolderGrant {
                path: folder,
                outcome,
            }
        })
        .collect()
}

/// The folders [`grant_game_folders`] would grant, without changing anything (setup's preview,
/// listed on Ready).
pub fn would_grant(folders: &[PathBuf], access: &dyn FolderAccess) -> Vec<PathBuf> {
    let windows = access.windows_dir();
    distinct(folders)
        .into_iter()
        .filter(|folder| decide(folder, windows.as_deref(), access).is_ok())
        .collect()
}

/// What setup expects for one chosen folder, without elevation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preview {
    /// Already writable: no job.
    Writable,
    /// The helper will open it: the machine's records name it and it passes the rules.
    WillGrant,
    /// Not writable, and setup cannot change that (no administrator-only record names it, or it
    /// breaks a rule).
    CannotFix,
}

/// Setup's preview of [`grant_game_folders`] for `chosen`, given the recorded folders of its
/// game: [`Preview::WillGrant`] only when `chosen` is (canonically) one of the folders the helper
/// would grant.
pub fn preview(chosen: &Path, machine: &[PathBuf], access: &dyn FolderAccess) -> Preview {
    if access.users_can_write(chosen).unwrap_or(false) {
        return Preview::Writable;
    }
    if would_grant(machine, access)
        .iter()
        .any(|folder| same_folder(folder, chosen))
    {
        Preview::WillGrant
    } else {
        Preview::CannotFix
    }
}

/// Two spellings of one folder: equal ignoring case and a trailing separator, or the same
/// folder on disk (canonical paths).
pub fn same_folder(a: &Path, b: &Path) -> bool {
    let plain = |p: &Path| {
        p.to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_lowercase()
    };
    if plain(a) == plain(b) {
        return true;
    }
    matches!(
        (std::fs::canonicalize(a), std::fs::canonicalize(b)),
        (Ok(x), Ok(y)) if x == y
    )
}

/// The required rights, after mapping the generic bits: in the folder itself, create files and
/// folders; inherited to files and subfolders, write and delete.
const FOLDER_BITS: u32 = 0x0002 | 0x0004; // FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY
const FILE_BITS: u32 = 0x0002 | 0x0004 | 0x0001_0000; // WRITE_DATA | APPEND_DATA | DELETE

/// One access entry of a folder's DACL, for a well-known SID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub sid: String,
    pub allow: bool,
    pub flags: u8,
    pub mask: u32,
}

impl Entry {
    /// The entry is inherited by files (`OI`) and subfolders (`CI`).
    pub fn inheritable(&self) -> bool {
        self.flags & 0x03 == 0x03 && self.flags & 0x04 == 0
    }
    /// The entry came from the parent folder.
    pub fn inherited(&self) -> bool {
        self.flags & 0x10 != 0
    }
}

/// Maps `GENERIC_ALL` and `GENERIC_WRITE` to their file rights.
fn mapped(mask: u32) -> u32 {
    let mut out = mask & 0x01FF_FFFF;
    if mask & 0x1000_0000 != 0 {
        out |= 0x001F_01FF; // FILE_ALL_ACCESS
    }
    if mask & 0x4000_0000 != 0 {
        out |= 0x0012_0116; // FILE_GENERIC_WRITE
    }
    out
}

/// Whether the broad groups' entries let them modify the folder's files and subfolders: allowed
/// bits for the folder itself and inheritable bits for its contents, and no deny entry for any of
/// those bits.
pub fn broad_groups_can_write(entries: &[Entry]) -> bool {
    let broad: Vec<&Entry> = entries
        .iter()
        .filter(|entry| BROAD_SIDS.contains(&entry.sid.as_str()))
        .collect();
    let needed = FOLDER_BITS | FILE_BITS;
    if broad
        .iter()
        .any(|entry| !entry.allow && mapped(entry.mask) & needed != 0)
    {
        return false;
    }
    let allowed = |keep: &dyn Fn(&Entry) -> bool| {
        broad
            .iter()
            .filter(|entry| entry.allow && keep(entry))
            .fold(0, |bits, entry| bits | mapped(entry.mask))
    };
    let here = allowed(&|entry| entry.flags & 0x08 == 0); // not INHERIT_ONLY
    let below = allowed(&|entry| entry.inheritable());
    here & FOLDER_BITS == FOLDER_BITS && below & needed == needed
}

/// The broad groups can modify `folder` (rule 3).
pub fn users_can_write(folder: &Path) -> io::Result<bool> {
    Ok(broad_groups_can_write(&entries(folder)?))
}

#[cfg(windows)]
pub use imp::{entries, grant_users_modify, owner, windows_dir};

#[cfg(not(windows))]
pub fn owner(_folder: &Path) -> io::Result<String> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

#[cfg(not(windows))]
pub fn entries(_folder: &Path) -> io::Result<Vec<Entry>> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

#[cfg(not(windows))]
pub fn grant_users_modify(_folder: &Path) -> io::Result<()> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

#[cfg(not(windows))]
pub fn windows_dir() -> Option<PathBuf> {
    None
}

#[cfg(windows)]
mod imp {
    use super::{ADMIN_OWNERS, Entry, MODIFY, NotAdminOwned};
    use std::{
        ffi::OsString,
        io,
        os::windows::ffi::{OsStrExt, OsStringExt},
        path::{Path, PathBuf},
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, INVALID_HANDLE_VALUE, LocalFree},
        Security::{
            ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
            Authorization::{
                ConvertSidToStringSidW, EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW,
                GetSecurityInfo, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, SetEntriesInAclW,
                SetSecurityInfo, TRUSTEE_IS_SID, TRUSTEE_IS_WELL_KNOWN_GROUP, TRUSTEE_W,
            },
            CreateWellKnownSid, DACL_SECURITY_INFORMATION, GetAce, GetAclInformation,
            GetSecurityDescriptorControl, OWNER_SECURITY_INFORMATION,
            PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
            SECURITY_MAX_SID_SIZE, SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            UNPROTECTED_DACL_SECURITY_INFORMATION, WinBuiltinUsersSid,
        },
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_NAME_NORMALIZED, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            GetFileInformationByHandle, GetFinalPathNameByHandleW, OPEN_EXISTING, READ_CONTROL,
            VOLUME_NAME_DOS, WRITE_DAC,
        },
        System::SystemInformation::GetSystemWindowsDirectoryW,
    };

    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
    const ACCESS_DENIED_ACE_TYPE: u8 = 1;

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    fn win32(code: u32) -> io::Error {
        io::Error::from_raw_os_error(code as i32)
    }

    /// Frees a `LocalAlloc` block when dropped.
    struct Local(*mut core::ffi::c_void);

    impl Drop for Local {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the pointer came from a Windows function that allocates with LocalAlloc.
                unsafe { LocalFree(self.0) };
            }
        }
    }

    struct Handle(HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: a valid handle from CreateFileW, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    fn sid_string(sid: *mut core::ffi::c_void) -> Option<String> {
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: `sid` points into a valid ACE; the string is freed with LocalFree.
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return None;
        }
        let _free = Local(text.cast());
        // SAFETY: a NUL-terminated string returned by ConvertSidToStringSidW.
        let len = (0..).take_while(|&i| unsafe { *text.add(i) } != 0).count();
        // SAFETY: `len` u16s were just read.
        let slice = unsafe { std::slice::from_raw_parts(text, len) };
        Some(OsString::from_wide(slice).to_string_lossy().into_owned())
    }

    /// The allow and deny entries of `dacl` for the broad groups.
    fn read_entries(dacl: *const ACL) -> io::Result<Vec<Entry>> {
        if dacl.is_null() {
            // A NULL DACL grants everyone full access.
            return Ok(vec![Entry {
                sid: "S-1-1-0".to_owned(),
                allow: true,
                flags: 0x03,
                mask: 0x001F_01FF,
            }]);
        }
        let mut size = ACL_SIZE_INFORMATION::default();
        // SAFETY: `dacl` is a valid ACL from GetSecurityInfo; `size` is the right struct.
        let ok = unsafe {
            GetAclInformation(
                dacl,
                (&mut size as *mut ACL_SIZE_INFORMATION).cast(),
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut out = Vec::new();
        for index in 0..size.AceCount {
            let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
            // SAFETY: index below AceCount.
            if unsafe { GetAce(dacl, index, &mut ace) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: every ACE starts with an ACE_HEADER.
            let header = unsafe { *(ace as *const ACE_HEADER) };
            let allow = match header.AceType {
                ACCESS_ALLOWED_ACE_TYPE => true,
                ACCESS_DENIED_ACE_TYPE => false,
                _ => continue,
            };
            // SAFETY: allowed and denied ACEs share the ACCESS_ALLOWED_ACE layout.
            let typed = ace as *mut ACCESS_ALLOWED_ACE;
            let mask = unsafe { (*typed).Mask };
            // SAFETY: the SID starts at SidStart inside the ACE.
            let sid = unsafe { std::ptr::addr_of_mut!((*typed).SidStart) };
            let Some(sid) = sid_string(sid.cast()) else {
                continue;
            };
            out.push(Entry {
                sid,
                allow,
                flags: header.AceFlags,
                mask,
            });
        }
        Ok(out)
    }

    /// The DACL entries of `folder` (allow and deny, every SID).
    pub fn entries(folder: &Path) -> io::Result<Vec<Entry>> {
        let path = wide(folder);
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: valid NUL-terminated path; out pointers are valid.
        let code = unsafe {
            GetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut sd,
            )
        };
        if code != ERROR_SUCCESS {
            return Err(win32(code));
        }
        let _free = Local(sd);
        read_entries(dacl)
    }

    /// The owner SID of `folder` (string form).
    pub fn owner(folder: &Path) -> io::Result<String> {
        let path = wide(folder);
        let mut sid: PSID = std::ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: valid NUL-terminated path; out pointers are valid.
        let code = unsafe {
            GetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut sid,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut sd,
            )
        };
        if code != ERROR_SUCCESS {
            return Err(win32(code));
        }
        let _free = Local(sd);
        sid_string(sid).ok_or_else(|| io::Error::other("the owner SID cannot be read"))
    }

    /// The owner SID of an opened handle (string form).
    fn handle_owner(handle: HANDLE) -> io::Result<String> {
        let mut sid: PSID = std::ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: valid handle opened with READ_CONTROL; out pointers are valid.
        let code = unsafe {
            GetSecurityInfo(
                handle,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut sid,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut sd,
            )
        };
        if code != ERROR_SUCCESS {
            return Err(win32(code));
        }
        let _free = Local(sd);
        sid_string(sid).ok_or_else(|| io::Error::other("the owner SID cannot be read"))
    }

    /// `GetSystemWindowsDirectoryW`.
    pub fn windows_dir() -> Option<PathBuf> {
        let mut buffer = [0u16; 512];
        // SAFETY: the buffer holds `len` u16s.
        let len = unsafe { GetSystemWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
        if len == 0 || len as usize >= buffer.len() {
            return None;
        }
        Some(PathBuf::from(OsString::from_wide(&buffer[..len as usize])))
    }

    /// The path a handle refers to, without the `\\?\` prefix.
    fn final_path(handle: HANDLE) -> io::Result<String> {
        let mut buffer = vec![0u16; 1024];
        // SAFETY: the buffer holds `len` u16s.
        let len = unsafe {
            GetFinalPathNameByHandleW(
                handle,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
            )
        };
        if len == 0 || len as usize >= buffer.len() {
            return Err(io::Error::last_os_error());
        }
        let text = OsString::from_wide(&buffer[..len as usize])
            .to_string_lossy()
            .into_owned();
        Ok(text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned())
    }

    /// Adds `Users`: Modify, `(OI)(CI)` to `folder`'s DACL, keeping every other entry and the
    /// DACL's protection. The folder is opened without following a link; the handle must be a
    /// plain directory whose final path is the folder's final path as it was checked (so an
    /// 8.3 or other spelling works, and an ancestor swapped for a link meanwhile is refused), and
    /// its owner, read on the same handle, must be Administrators, SYSTEM or TrustedInstaller
    /// ([`NotAdminOwned`] otherwise).
    pub fn grant_users_modify(folder: &Path) -> io::Result<()> {
        grant(folder, true)
    }

    /// [`grant_users_modify`]; `require_admin_owner: false` only for tests on a folder the test
    /// created (owned by the user running it).
    pub(super) fn grant(folder: &Path, require_admin_owner: bool) -> io::Result<()> {
        // The final path of the folder as checked, before the handle that is changed is opened.
        let checked = std::fs::canonicalize(folder)?;
        let checked = checked.to_string_lossy();
        let checked = checked
            .strip_prefix(r"\\?\")
            .unwrap_or(&checked)
            .trim_end_matches('\\')
            .to_owned();
        let path = wide(folder);
        // SAFETY: valid NUL-terminated path; no security attributes or template.
        let raw = unsafe {
            CreateFileW(
                path.as_ptr(),
                READ_CONTROL | WRITE_DAC,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let handle = Handle(raw);
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: valid handle and out struct.
        if unsafe { GetFileInformationByHandle(handle.0, &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the folder is a link or not a folder",
            ));
        }
        let actual = final_path(handle.0)?;
        if !actual.trim_end_matches('\\').eq_ignore_ascii_case(&checked) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("the folder resolves to {actual}, not {checked}"),
            ));
        }
        if require_admin_owner && !ADMIN_OWNERS.contains(&handle_owner(handle.0)?.as_str()) {
            return Err(io::Error::other(NotAdminOwned));
        }
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: valid handle opened with READ_CONTROL; out pointers are valid.
        let code = unsafe {
            GetSecurityInfo(
                handle.0,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut sd,
            )
        };
        if code != ERROR_SUCCESS {
            return Err(win32(code));
        }
        let _sd = Local(sd);
        let mut control = 0u16;
        let mut revision = 0u32;
        // SAFETY: `sd` is the descriptor GetSecurityInfo returned.
        if unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut sid = [0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut sid_size = sid.len() as u32;
        // SAFETY: the buffer holds SECURITY_MAX_SID_SIZE bytes.
        if unsafe {
            CreateWellKnownSid(
                WinBuiltinUsersSid,
                std::ptr::null_mut(),
                sid.as_mut_ptr().cast(),
                &mut sid_size,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let access = EXPLICIT_ACCESS_W {
            grfAccessPermissions: MODIFY,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            Trustee: TRUSTEE_W {
                pMultipleTrustee: std::ptr::null_mut(),
                MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
                ptstrName: sid.as_mut_ptr().cast(),
            },
        };
        let mut merged: *mut ACL = std::ptr::null_mut();
        // SAFETY: one valid entry; `dacl` belongs to `sd`, which is alive.
        let code = unsafe { SetEntriesInAclW(1, &access, dacl, &mut merged) };
        if code != ERROR_SUCCESS {
            return Err(win32(code));
        }
        let _merged = Local(merged.cast());
        let protection = if control & SE_DACL_PROTECTED != 0 {
            PROTECTED_DACL_SECURITY_INFORMATION
        } else {
            UNPROTECTED_DACL_SECURITY_INFORMATION
        };
        // SAFETY: valid handle opened with WRITE_DAC and a valid merged ACL.
        let code = unsafe {
            SetSecurityInfo(
                handle.0,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | protection,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                merged,
                std::ptr::null(),
            )
        };
        if code != ERROR_SUCCESS {
            return Err(win32(code));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, fs};

    /// Folder access with fixed answers; records the grants.
    struct Fake {
        writable: Vec<PathBuf>,
        /// Owned by a user, not an administrator owner.
        user_owned: Vec<PathBuf>,
        fail: Option<PathBuf>,
        windows: Option<PathBuf>,
        granted: RefCell<Vec<PathBuf>>,
    }

    impl Fake {
        fn new(windows: &Path) -> Self {
            Self {
                writable: Vec::new(),
                user_owned: Vec::new(),
                fail: None,
                windows: Some(windows.to_path_buf()),
                granted: RefCell::new(Vec::new()),
            }
        }
    }

    impl FolderAccess for Fake {
        fn users_can_write(&self, folder: &Path) -> io::Result<bool> {
            Ok(self.writable.iter().any(|w| w == folder))
        }
        fn admin_owned(&self, folder: &Path) -> io::Result<bool> {
            Ok(!self.user_owned.iter().any(|w| w == folder))
        }
        fn grant_users_modify(&self, folder: &Path) -> io::Result<()> {
            if self.fail.as_deref() == Some(folder) {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            self.granted.borrow_mut().push(folder.to_path_buf());
            Ok(())
        }
        fn windows_dir(&self) -> Option<PathBuf> {
            self.windows.clone()
        }
    }

    fn zero_hour(root: &Path, name: &str) -> PathBuf {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("W3DZH.big"), "x").unwrap();
        dir
    }

    fn generals(root: &Path, name: &str) -> PathBuf {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("INI.big"), "x").unwrap();
        dir
    }

    fn outcomes(results: &[FolderGrant]) -> Vec<(PathBuf, Outcome)> {
        results
            .iter()
            .map(|r| (r.path.clone(), r.outcome.clone()))
            .collect()
    }

    /// S17 / §4.1: only game folders that pass every rule get the grant; the rest are skipped
    /// with the rule they broke, and a writable one is left alone.
    #[test]
    fn only_game_folders_that_pass_the_rules_are_granted() {
        let tmp = tempfile::tempdir().unwrap();
        let windows = tmp.path().join("Windows");
        let zh = zero_hour(tmp.path(), "Zero Hour");
        let gen_folder = generals(tmp.path(), "Generals");
        let writable = zero_hour(tmp.path(), "Games");
        let not_game = tmp.path().join("Documents");
        fs::create_dir_all(&not_game).unwrap();
        let under_windows = zero_hour(&windows, "Games");
        let mut access = Fake::new(&windows);
        access.writable.push(writable.clone());
        let folders = vec![
            zh.clone(),
            gen_folder.clone(),
            writable.clone(),
            not_game.clone(),
            under_windows.clone(),
            PathBuf::from(r"C:\"),
            PathBuf::from(r"relative\Zero Hour"),
            // The same folder twice is handled once.
            PathBuf::from(format!("{}\\", zh.display())),
        ];
        let results = grant_game_folders(&folders, &access);
        assert_eq!(
            outcomes(&results),
            [
                (zh.clone(), Outcome::Granted),
                (gen_folder.clone(), Outcome::Granted),
                (writable, Outcome::AlreadyWritable),
                (not_game, Outcome::NotGameFolder),
                (under_windows, Outcome::UnderWindows),
                (PathBuf::from(r"C:\"), Outcome::DriveRoot),
                (PathBuf::from(r"relative\Zero Hour"), Outcome::NotAbsolute),
            ]
        );
        assert_eq!(*access.granted.borrow(), [zh, gen_folder]);
        assert!(results.iter().all(|r| r.outcome.is_ok()));
    }

    /// No known Windows folder: every folder is refused (fails closed); a failed grant is
    /// reported and never stops the next folder.
    #[test]
    fn unknown_windows_folder_refuses_and_a_failure_does_not_stop_the_others() {
        let tmp = tempfile::tempdir().unwrap();
        let first = zero_hour(tmp.path(), "A");
        let second = zero_hour(tmp.path(), "B");
        let mut access = Fake::new(tmp.path());
        access.windows = None;
        let results = grant_game_folders(std::slice::from_ref(&first), &access);
        assert_eq!(results[0].outcome, Outcome::UnderWindows);
        let mut access = Fake::new(&tmp.path().join("Windows"));
        access.fail = Some(first.clone());
        let results = grant_game_folders(&[first, second.clone()], &access);
        assert!(matches!(results[0].outcome, Outcome::Failed(_)));
        assert_eq!(results[1].outcome, Outcome::Granted);
        assert_eq!(*access.granted.borrow(), [second]);
    }

    /// A junction (or a folder below one) is never granted.
    #[test]
    fn a_junction_is_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let real = zero_hour(tmp.path(), "real");
        let link = tmp.path().join("link");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .output()
            .is_ok_and(|o| o.status.success());
        if !made {
            eprintln!("skipped: cannot create a directory junction here");
            return;
        }
        let access = Fake::new(&tmp.path().join("Windows"));
        let results = grant_game_folders(&[link.clone(), link.join("sub")], &access);
        assert_eq!(results[0].outcome, Outcome::ReparsePoint);
        assert_eq!(results[1].outcome, Outcome::ReparsePoint);
        assert!(access.granted.borrow().is_empty());
        fs::remove_dir(&link).unwrap();
    }

    /// Setup's preview: writable needs nothing, a recorded folder that passes the rules will be
    /// granted, anything else cannot be fixed by setup.
    #[test]
    fn preview_matches_what_the_helper_would_do() {
        let tmp = tempfile::tempdir().unwrap();
        let recorded = zero_hour(tmp.path(), "Recorded");
        let picked = zero_hour(tmp.path(), "Picked");
        let writable = zero_hour(tmp.path(), "Writable");
        let mut access = Fake::new(&tmp.path().join("Windows"));
        access.writable.push(writable.clone());
        let machine = vec![recorded.clone(), writable.clone()];
        assert_eq!(preview(&writable, &machine, &access), Preview::Writable);
        assert_eq!(preview(&recorded, &machine, &access), Preview::WillGrant);
        let respelled = PathBuf::from(recorded.to_string_lossy().to_uppercase() + "\\");
        assert_eq!(preview(&respelled, &machine, &access), Preview::WillGrant);
        assert_eq!(preview(&picked, &machine, &access), Preview::CannotFix);
        // Nothing was changed by a preview.
        assert!(access.granted.borrow().is_empty());
    }

    /// The real ACL change on a temp folder this test created: before, `Users` cannot modify it;
    /// after, one explicit `Users` Modify `(OI)(CI)` entry exists, an existing file and subfolder
    /// inherit it, and every other entry is kept.
    #[cfg(windows)]
    #[test]
    fn grant_users_modify_adds_one_inheritable_users_modify_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("Game");
        fs::create_dir_all(folder.join("Data")).unwrap();
        fs::write(folder.join("Data").join("a.ini"), "x").unwrap();
        let folder = fs::canonicalize(&folder).unwrap();
        let folder = PathBuf::from(
            folder
                .to_string_lossy()
                .strip_prefix(r"\\?\")
                .unwrap()
                .to_owned(),
        );
        let before = entries(&folder).unwrap();
        assert!(!users_can_write(&folder).unwrap(), "{before:?}");
        imp::grant(&folder, false).unwrap();
        let after = entries(&folder).unwrap();
        let explicit: Vec<&Entry> = after
            .iter()
            .filter(|e| e.sid == USERS_SID && e.allow && !e.inherited())
            .collect();
        assert_eq!(explicit.len(), 1, "{after:?}");
        assert_eq!(explicit[0].mask & MODIFY, MODIFY);
        assert!(explicit[0].inheritable(), "{:?}", explicit[0]);
        assert!(users_can_write(&folder).unwrap());
        for entry in &before {
            assert!(after.contains(entry), "{entry:?} was dropped: {after:?}");
        }
        for child in [folder.join("Data"), folder.join("Data").join("a.ini")] {
            let inherited = entries(&child).unwrap();
            assert!(
                inherited.iter().any(|e| e.sid == USERS_SID
                    && e.allow
                    && e.inherited()
                    && e.mask & MODIFY == MODIFY),
                "{child:?}: {inherited:?}"
            );
        }
        // The folder access helpers agree with the real machine.
        assert!(SystemFolderAccess.users_can_write(&folder).unwrap());
        assert!(SystemFolderAccess.windows_dir().is_some_and(|w| w.is_dir()));
    }

    /// A1: a folder owned by a user (who could have created it at a derived location) is never
    /// granted, in the decision and again on the opened handle; nothing changes on it.
    #[test]
    fn a_folder_a_user_owns_is_not_granted() {
        let tmp = tempfile::tempdir().unwrap();
        let owned = zero_hour(tmp.path(), "Owned");
        let admin = zero_hour(tmp.path(), "Admin");
        let mut access = Fake::new(&tmp.path().join("Windows"));
        access.user_owned.push(owned.clone());
        let results = grant_game_folders(&[owned.clone(), admin.clone()], &access);
        assert_eq!(results[0].outcome, Outcome::NotAdminOwned);
        assert_eq!(results[1].outcome, Outcome::Granted);
        assert_eq!(*access.granted.borrow(), std::slice::from_ref(&admin));
        assert_eq!(
            would_grant(&[owned.clone(), admin.clone()], &access),
            [admin]
        );
        assert_eq!(
            preview(&owned, std::slice::from_ref(&owned), &access),
            Preview::CannotFix
        );
        #[cfg(windows)]
        {
            // The real machine: this temp folder belongs to the user running the test.
            let real = fs::canonicalize(&owned).unwrap();
            let real = PathBuf::from(real.to_string_lossy().strip_prefix(r"\\?\").unwrap());
            let sid = owner(&real).unwrap();
            if ADMIN_OWNERS.contains(&sid.as_str()) {
                eprintln!("skipped: the test runs elevated, its folders belong to Administrators");
                return;
            }
            assert!(!SystemFolderAccess.admin_owned(&real).unwrap());
            let before = entries(&real).unwrap();
            let error = grant_users_modify(&real).unwrap_err();
            assert!(
                error.get_ref().is_some_and(|e| e.is::<NotAdminOwned>()),
                "{error}"
            );
            assert_eq!(entries(&real).unwrap(), before);
            let windows = SystemFolderAccess.windows_dir();
            assert_eq!(
                decide(&real, windows.as_deref(), &SystemFolderAccess),
                Err(Outcome::NotAdminOwned)
            );
        }
    }

    /// A4: a folder given by its 8.3 name is granted (its final path is compared with the final
    /// path of the folder as checked, not with the spelling).
    #[cfg(windows)]
    #[test]
    fn a_folder_given_by_its_short_name_is_granted() {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let tmp = tempfile::tempdir().unwrap();
        let long = zero_hour(tmp.path(), "A Rather Long Game Folder Name");
        let wide: Vec<u16> = long.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut buffer = vec![0u16; 1024];
        // SAFETY: valid NUL-terminated input and a buffer of the length passed.
        let len = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetShortPathNameW(
                wide.as_ptr(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
            )
        };
        let short = PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len as usize]));
        if len == 0 || short.file_name() == long.file_name() {
            eprintln!("skipped: no 8.3 names on this volume");
            return;
        }
        imp::grant(&short, false).unwrap();
        assert!(
            entries(&long)
                .unwrap()
                .iter()
                .any(|e| e.sid == USERS_SID && e.allow && !e.inherited() && e.inheritable())
        );
    }

    /// The handle check refuses a junction even when the path checks were passed.
    #[cfg(windows)]
    #[test]
    fn grant_users_modify_refuses_a_junction() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        fs::create_dir_all(&real).unwrap();
        let link = tmp.path().join("link");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .output()
            .is_ok_and(|o| o.status.success());
        if !made {
            eprintln!("skipped: cannot create a directory junction here");
            return;
        }
        let before = entries(&real).unwrap();
        assert!(grant_users_modify(&link).is_err());
        assert_eq!(entries(&real).unwrap(), before);
        fs::remove_dir(&link).unwrap();
    }

    /// The entry evaluation: inherit-only entries do not count for the folder itself, deny wins,
    /// generic rights are mapped.
    #[test]
    fn broad_group_entries_are_evaluated() {
        let entry = |sid: &str, allow: bool, flags: u8, mask: u32| Entry {
            sid: sid.to_owned(),
            allow,
            flags,
            mask,
        };
        assert!(broad_groups_can_write(&[entry(
            USERS_SID, true, 0x03, MODIFY
        )]));
        // C:\ style: Authenticated Users Modify for contents only, plus "create folders" here.
        assert!(!broad_groups_can_write(&[entry(
            "S-1-5-11", true, 0x0B, MODIFY
        )]));
        // Inherited from C:\ into a new folder: applies here and below.
        assert!(broad_groups_can_write(&[entry(
            "S-1-5-11", true, 0x13, MODIFY
        )]));
        assert!(broad_groups_can_write(&[entry(
            "S-1-1-0",
            true,
            0x03,
            0x1000_0000
        )]));
        assert!(!broad_groups_can_write(&[
            entry(USERS_SID, false, 0x03, 0x0001_0000),
            entry(USERS_SID, true, 0x03, MODIFY),
        ]));
        // Read and execute only.
        assert!(!broad_groups_can_write(&[entry(
            USERS_SID,
            true,
            0x03,
            0x0012_00A9
        )]));
        // Another user's entry does not count.
        assert!(!broad_groups_can_write(&[entry(
            "S-1-5-21-1-2-3-1001",
            true,
            0x03,
            MODIFY
        )]));
    }
}
