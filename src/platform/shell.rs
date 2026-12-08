//! Small shell integrations: opening a folder in Explorer and the clipboard.

use std::{
    ffi::OsStr,
    io,
    path::Path,
    process::{Command, Stdio},
};

/// `%SystemRoot%\explorer.exe` by full path: a bare `explorer.exe` would be searched in System32,
/// which a 32-bit process sees as SysWOW64.
#[cfg(windows)]
fn explorer() -> std::path::PathBuf {
    explorer_from(std::env::var_os("SystemRoot"))
}

#[cfg(windows)]
fn explorer_from(system_root: Option<std::ffi::OsString>) -> std::path::PathBuf {
    match system_root.filter(|root| !root.is_empty()) {
        Some(root) => Path::new(&root).join("explorer.exe"),
        None => "explorer.exe".into(),
    }
}

/// Opens an existing folder in the file manager (`explorer.exe` on Windows). The process is
/// not waited for. A missing folder is an error instead of Explorer's silent fallback.
pub fn open_folder(path: &Path) -> io::Result<()> {
    if !path.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The folder does not exist",
        ));
    }
    spawn_opener(path.as_os_str())
}

/// `ERROR_CANCELLED`: the user declined the UAC prompt.
pub const ERROR_CANCELLED: i32 = 1223;

/// Quotes one argument for `CommandLineToArgvW` (backslashes before a quote are doubled).
pub fn quote_argument(arg: &OsStr) -> String {
    let arg = arg.to_string_lossy();
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\u{b}', '"']) {
        return arg.into_owned();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

/// Starts the file manager / default handler on `arg` without waiting for it.
fn spawn_opener(arg: &OsStr) -> io::Result<()> {
    #[cfg(windows)]
    let mut command = Command::new(explorer());
    #[cfg(not(windows))]
    let mut command = Command::new("xdg-open");
    command
        .arg(arg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

/// The community support link, opened by the Help button of the launcher header.
pub const SUPPORT_URL: &str = "https://discord.generals.online";

/// Opens an https URL in the default browser. Anything else is refused.
pub fn open_url(url: &str) -> io::Result<()> {
    let parsed = url::Url::parse(url)
        .ok()
        .filter(|u| u.scheme() == "https")
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "Only https links are opened")
        })?;
    spawn_opener(parsed.as_str().as_ref())
}

/// Moves a file to the Recycle Bin, so the player can restore it. Only a regular file is moved.
/// Nothing is asked or shown, since the launcher asks first.
#[cfg(windows)]
pub fn recycle_file(path: &Path) -> io::Result<()> {
    if !std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The file does not exist",
        ));
    }
    recycle(path)
}

/// Moves a folder with everything in it to the Recycle Bin, like [`recycle_file`]. A link is never
/// followed: only a real folder is moved.
#[cfg(windows)]
pub fn recycle_folder(path: &Path) -> io::Result<()> {
    if !std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
        || crate::platform::junction::is_link(path)
    {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The folder does not exist",
        ));
    }
    recycle(path)
}

#[cfg(windows)]
fn recycle(path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW,
        SHFileOperationW,
    };
    let absolute = std::path::absolute(path)?;
    // A list of paths ending with an empty one: two NULs.
    let from: Vec<u16> = absolute.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut operation = SHFILEOPSTRUCTW {
        hwnd: std::ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        pTo: std::ptr::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as u16,
        fAnyOperationsAborted: 0,
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: std::ptr::null(),
    };
    // SAFETY: `from` is a double-NUL terminated wide string that outlives the call and the
    // structure asks for no window and no name mappings.
    let result = unsafe { SHFileOperationW(&mut operation) };
    if result != 0 || operation.fAnyOperationsAborted != 0 || path.exists() {
        return Err(io::Error::other(format!(
            "The file could not be moved to the Recycle Bin (code {result})"
        )));
    }
    Ok(())
}

pub fn set_clipboard_text(text: &str) -> Result<(), String> {
    arboard::Clipboard::new()
        .and_then(|mut clipboard| clipboard.set_text(text.to_owned()))
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_quoted_for_command_line_to_argv() {
        assert_eq!(quote_argument(OsStr::new("plain")), "plain");
        assert_eq!(quote_argument(OsStr::new("")), "\"\"");
        assert_eq!(quote_argument(OsStr::new(r"C:\A B\")), r#""C:\A B\\""#);
        assert_eq!(quote_argument(OsStr::new(r#"a"b"#)), r#""a\"b""#);
        assert_eq!(quote_argument(OsStr::new(r#"a\"b c"#)), r#""a\\\"b c""#);
    }

    #[cfg(windows)]
    #[test]
    fn explorer_is_started_from_the_windows_folder() {
        assert_eq!(
            explorer_from(Some(r"C:\Windows".into())),
            Path::new(r"C:\Windows\explorer.exe")
        );
        assert_eq!(explorer_from(None), Path::new("explorer.exe"));
        assert_eq!(explorer_from(Some("".into())), Path::new("explorer.exe"));
        assert!(explorer().is_file(), "{}", explorer().display());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "moves a temporary file into the real Recycle Bin of this machine"]
    fn a_file_goes_to_the_recycle_bin_and_a_folder_or_missing_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Last Replay.rep");
        std::fs::write(&file, b"GENREP").unwrap();
        recycle_file(&file).unwrap();
        assert!(!file.exists());
        assert_eq!(
            recycle_file(&file).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert!(recycle_file(dir.path()).is_err());
        assert!(dir.path().is_dir(), "a folder is never moved");
    }

    #[test]
    fn missing_folders_are_reported_without_spawning() {
        let dir = tempfile::tempdir().unwrap();
        let error = open_folder(&dir.path().join("nope")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn only_https_links_are_opened() {
        for url in ["http://example.com", "file:///C:/Windows", "calc.exe", ""] {
            assert_eq!(
                open_url(url).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{url}"
            );
        }
    }

    #[test]
    #[ignore = "writes the real clipboard"]
    fn clipboard_round_trip() {
        set_clipboard_text("generals online clipboard test").unwrap();
        let mut clipboard = arboard::Clipboard::new().unwrap();
        assert_eq!(
            clipboard.get_text().unwrap(),
            "generals online clipboard test"
        );
    }
}
