use super::{
    AREA, ARG_COPY, Args, EntryStore, Machine, Outcome, Prompt, Question, Removal, WORK_PREFIX,
    entry_store, language_of, outcome_text, parse, perform,
};
use crate::{
    game::{
        launch::{self, RunningImage},
        paths::AppPaths,
    },
    platform::{
        fsutil::{self, to_wide},
        log,
        profile::{self, Profile},
        shortcut::{Folders, ShortcutWriter},
    },
    text::i18n::Language,
};
use std::{
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

/// Runs `--uninstall` and returns the process exit code ([`Outcome::exit_code`]).
pub fn run(raw_args: &[OsString]) -> i32 {
    let args = match parse(raw_args) {
        Ok(args) => args,
        Err(message) => {
            log::warning(AREA, &message);
            if !raw_args.iter().any(|arg| arg == super::ARG_SILENT) {
                SystemPrompt.tell(Language::system(), &message, true);
            }
            return 1;
        }
    };
    let paths = args
        .data_dir
        .as_deref()
        .map_or_else(AppPaths::system, AppPaths::with_data_dir);
    log::init(&paths.logs_dir());
    std::panic::set_hook(Box::new(|info| {
        log::global().write(log::Level::Error, "Panic", &info.to_string(), None);
    }));
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            log::error(AREA, "The launcher's own path is unknown", &error);
            return 1;
        }
    };
    // The installed exe cannot delete itself: a %TEMP% copy does the work.
    if args.parent.is_none() && fsutil::is_within_or_equal(paths.local_root(), &exe) {
        return hand_over(&exe, raw_args, &args, &paths);
    }
    log::info(AREA, &format!("Starting the uninstall ({})", exe.display()));
    let work = work_folder(&exe);
    let folders = match paths.override_root() {
        Some(root) => Folders::sandbox(root),
        None => Folders::system(),
    };
    let shortcuts = profile::Active::shortcuts(&folders);
    let entry = entry_store(&paths);
    let machine = SystemMachine { work: work.clone() };
    let mut keep_pids = vec![std::process::id()];
    keep_pids.extend(args.parent);
    let removal = Removal {
        paths: &paths,
        shortcuts: &shortcuts as &dyn ShortcutWriter,
        entry: entry.as_deref().map(|entry| entry as &dyn EntryStore),
        machine: &machine,
        keep_pids,
    };
    let outcome = perform(&args, &removal, &SystemPrompt);
    log::info(
        AREA,
        &format!(
            "Uninstall ended: {outcome:?} (exit code {})",
            outcome.exit_code()
        ),
    );
    if let Some(work) = work {
        remove_after_exit(&work);
    }
    outcome.exit_code()
}

fn hand_over(exe: &Path, raw_args: &[OsString], args: &Args, paths: &AppPaths) -> i32 {
    let work = std::env::temp_dir().join(format!("{WORK_PREFIX}{}", fsutil::unique_token()));
    let copy = work.join(crate::game::paths::installed_exe_name());
    // `create_dir`, not `create_dir_all`: a folder that already exists (planted under this
    // name) is refused instead of reused.
    let started = fs::create_dir(&work)
        .and_then(|()| fs::copy(exe, &copy))
        .and_then(|_| {
            std::process::Command::new(&copy)
                .args(raw_args)
                .arg(ARG_COPY)
                .arg(std::process::id().to_string())
                .current_dir(&work)
                .spawn()
        });
    match started.and_then(|mut child| child.wait()) {
        Ok(status) => {
            let code = status.code().unwrap_or(1);
            log::info(AREA, &format!("The uninstall copy exited with code {code}"));
            code
        }
        Err(error) => {
            log::error(AREA, "Could not start the uninstall copy", &error);
            let _ = fs::remove_dir_all(&work);
            if !args.silent {
                let language = language_of(paths);
                if let Some(text) = outcome_text(&Outcome::Failed(error.to_string()), language) {
                    SystemPrompt.tell(language, &text, true);
                }
            }
            1
        }
    }
}

/// The `%TEMP%\GenOnlineUninstall-…` folder this exe runs from, if it is one.
fn work_folder(exe: &Path) -> Option<PathBuf> {
    let folder = exe.parent()?;
    let named = folder.file_name()?.to_str()?.starts_with(WORK_PREFIX);
    // Compared in their canonical form: %TEMP% may be a short (8.3) path.
    let temp = fs::canonicalize(std::env::temp_dir()).ok()?;
    let canonical = fs::canonicalize(folder).ok()?;
    (named && fsutil::is_strictly_within(&temp, &canonical)).then(|| folder.to_owned())
}

/// The real processes, where files in use are moved into the `%TEMP%` work folder.
pub struct SystemMachine {
    pub work: Option<PathBuf>,
}

impl Machine for SystemMachine {
    fn running(&self) -> io::Result<Vec<RunningImage>> {
        launch::running_images()
    }

    fn close(&self, pid: u32) -> io::Result<()> {
        launch::terminate(pid, Duration::from_secs(10))
    }

    fn set_aside(&self, path: &Path) -> io::Result<()> {
        let work = self.work.as_ref().ok_or_else(|| {
            io::Error::other("the file is in use and there is no folder to move it to")
        })?;
        let name = format!("set-aside-{}.bin", fsutil::unique_token());
        fs::rename(path, work.join(name))
    }
}

/// Returns the `cmd /c` arguments that remove the work folder `name` once it can be deleted.
/// `ping` is named by its full path, so cmd cannot run a planted `ping` from `%TEMP%`.
/// `None` is returned when `name` or `ping` holds anything cmd would interpret.
pub(super) fn cleanup_script(name: &str, ping: &str) -> Option<String> {
    // The name is a plain `GenOnlineUninstall-<hex>` folder name and `ping` a plain absolute path.
    let plain_name =
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    let plain_ping = ping.len() > 3
        && ping.as_bytes()[1] == b':'
        && ping
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '\\' | ':' | '.' | '_' | '-'));
    (plain_name && plain_ping).then(|| {
        format!(
            "/d /q /c \"for /l %i in (1,1,30) do @({ping} -n 2 127.0.0.1 >nul & rmdir /s /q {name} 2>nul & if not exist {name} exit 0)\""
        )
    })
}

/// Removes the `%TEMP%` work folder after this process exited, with a hidden `cmd` that retries `rmdir` for about half a minute.
/// The folder is named relatively, so no user path passes through the `cmd` parser.
fn remove_after_exit(work: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    let (Some(parent), Some(name)) = (work.parent(), work.file_name().and_then(OsStr::to_str))
    else {
        return;
    };
    let system =
        std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    let ping = system.join("System32").join("PING.EXE");
    let script = cleanup_script(name, &ping.to_string_lossy());
    let spawned = if let Some(script) = script {
        std::process::Command::new(system.join("System32").join("cmd.exe"))
            .raw_arg(script)
            .current_dir(parent)
            .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
            .spawn()
            .map(drop)
    } else {
        Err(io::Error::other("unexpected folder name or system folder"))
    };
    match spawned {
        Ok(()) => log::info(AREA, "The uninstall copy is removed after it exited"),
        Err(error) => {
            log::warning(
                AREA,
                &format!("Could not schedule removing the uninstall copy: {error}"),
            );
            delete_at_restart(work);
        }
    }
}

fn delete_at_restart(work: &Path) {
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
    let mut paths: Vec<PathBuf> = fs::read_dir(work)
        .map(|entries| entries.filter_map(Result::ok).map(|e| e.path()).collect())
        .unwrap_or_default();
    paths.push(work.to_owned());
    for path in paths {
        let wide = to_wide(&path);
        // SAFETY: `wide` is a NUL-terminated path that outlives the call, and a null new name requests deletion.
        let ok =
            unsafe { MoveFileExW(wide.as_ptr(), std::ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT) }
                != 0;
        if !ok {
            log::warning(
                AREA,
                &format!(
                    "{} stays until it is deleted by hand: {}",
                    path.display(),
                    io::Error::last_os_error()
                ),
            );
        }
    }
}

/// The question is a task dialog with a verification check box, and messages are message boxes.
pub struct SystemPrompt;

impl Prompt for SystemPrompt {
    fn ask(&self, texts: &Question) -> Option<bool> {
        match dialog::task_dialog(texts) {
            Ok(answer) => answer,
            Err(error) => {
                // No version 6 common controls: the plain question (the data is kept).
                log::warning(AREA, &format!("The task dialog is unavailable: {error}"));
                dialog::yes_no(texts).then_some(false)
            }
        }
    }

    fn tell(&self, language: Language, text: &str, error: bool) {
        dialog::message(language, text, error);
    }
}

mod dialog {
    use super::Question;
    use crate::{
        platform::fsutil::{self, to_wide},
        text::i18n::Language,
    };
    use std::io;
    use windows_sys::{
        Win32::{
            Foundation::{FALSE, HANDLE, INVALID_HANDLE_VALUE},
            System::{
                ApplicationInstallationAndServicing::{
                    ACTCTXW, ActivateActCtx, CreateActCtxW, DeactivateActCtx, ReleaseActCtx,
                },
                LibraryLoader::{GetProcAddress, LoadLibraryW},
            },
            UI::{
                Controls::{
                    TASKDIALOG_BUTTON, TASKDIALOGCONFIG, TDCBF_CANCEL_BUTTON,
                    TDF_ALLOW_DIALOG_CANCELLATION, TDF_RTL_LAYOUT, TDF_VERIFICATION_FLAG_CHECKED,
                },
                WindowsAndMessaging::{
                    IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONWARNING, MB_RIGHT,
                    MB_RTLREADING, MB_YESNO, MessageBoxW,
                },
            },
        },
        core::{BOOL, HRESULT},
    };

    const TITLE: &str = super::super::PRODUCT_NAME;
    const UNINSTALL_BUTTON: i32 = 100;
    /// The version 6 common controls are needed for `TaskDialogIndirect`, which the exe's own manifest does not request.
    const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
</assembly>
"#;

    type TaskDialogIndirect = unsafe extern "system" fn(
        *const TASKDIALOGCONFIG,
        *mut i32,
        *mut i32,
        *mut BOOL,
    ) -> HRESULT;

    struct Context {
        handle: HANDLE,
        cookie: usize,
    }

    impl Context {
        fn activate() -> io::Result<Self> {
            let path = std::env::temp_dir().join(format!(
                "GenOnlineUninstall-{}.manifest",
                fsutil::unique_token()
            ));
            std::fs::write(&path, MANIFEST)?;
            let source = to_wide(&path);
            let config = ACTCTXW {
                cbSize: std::mem::size_of::<ACTCTXW>() as u32,
                lpSource: source.as_ptr(),
                ..ACTCTXW::default()
            };
            // SAFETY: `config` and `source` outlive the call, and the manifest is read during it.
            let handle = unsafe { CreateActCtxW(&config) };
            let created = io::Error::last_os_error();
            let _ = std::fs::remove_file(&path);
            if handle == INVALID_HANDLE_VALUE {
                return Err(created);
            }
            let mut cookie = 0;
            // SAFETY: `handle` is a valid activation context, and `cookie` receives its cookie.
            if unsafe { ActivateActCtx(handle, &mut cookie) } == FALSE {
                let error = io::Error::last_os_error();
                // SAFETY: The handle was created above and is released once.
                unsafe { ReleaseActCtx(handle) };
                return Err(error);
            }
            Ok(Self { handle, cookie })
        }
    }

    impl Drop for Context {
        fn drop(&mut self) {
            // SAFETY: The context was activated on this thread in `activate`, and it is released once.
            unsafe {
                DeactivateActCtx(0, self.cookie);
                ReleaseActCtx(self.handle);
            }
        }
    }

    /// `Some(delete data)` for Uninstall, `None` for Cancel.
    pub fn task_dialog(texts: &Question) -> io::Result<Option<bool>> {
        let _context = Context::activate()?;
        let name = to_wide("comctl32.dll");
        // SAFETY: `name` is NUL-terminated, and inside the context the version 6 DLL is loaded.
        let module = unsafe { LoadLibraryW(name.as_ptr()) };
        if module.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: The exported name is NUL-terminated, and the signature matches CommCtrl.h.
        let function = unsafe { GetProcAddress(module, c"TaskDialogIndirect".as_ptr().cast()) }
            .ok_or_else(|| io::Error::other("TaskDialogIndirect is missing"))?;
        // SAFETY: `function` is the export from `GetProcAddress` above, cast to its documented signature.
        let function: TaskDialogIndirect = unsafe { std::mem::transmute(function) };

        let title = to_wide(TITLE);
        let instruction = to_wide(&texts.title);
        let content = to_wide(&texts.content);
        let option = to_wide(&texts.option);
        let uninstall = to_wide(&texts.uninstall);
        let buttons = [TASKDIALOG_BUTTON {
            nButtonID: UNINSTALL_BUTTON,
            pszButtonText: uninstall.as_ptr(),
        }];
        let mut flags = TDF_ALLOW_DIALOG_CANCELLATION;
        if texts.language.is_rtl() {
            flags |= TDF_RTL_LAYOUT;
        }
        if texts.delete_data {
            flags |= TDF_VERIFICATION_FLAG_CHECKED;
        }
        let config = TASKDIALOGCONFIG {
            cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
            dwFlags: flags,
            dwCommonButtons: TDCBF_CANCEL_BUTTON,
            pszWindowTitle: title.as_ptr(),
            pszMainInstruction: instruction.as_ptr(),
            pszContent: content.as_ptr(),
            cButtons: buttons.len() as u32,
            pButtons: buttons.as_ptr(),
            nDefaultButton: UNINSTALL_BUTTON,
            pszVerificationText: option.as_ptr(),
            ..TASKDIALOGCONFIG::default()
        };
        let mut button = 0;
        let mut checked: BOOL = FALSE;
        // SAFETY: The strings and the button array outlive the modal call, and the radio button out pointer may be null.
        let hr = unsafe { function(&config, &mut button, std::ptr::null_mut(), &mut checked) };
        if hr < 0 {
            return Err(io::Error::other(format!(
                "TaskDialogIndirect failed (HRESULT {hr:#010x})"
            )));
        }
        Ok((button == UNINSTALL_BUTTON).then_some(checked != FALSE))
    }

    fn rtl(language: Language) -> u32 {
        if language.is_rtl() {
            MB_RIGHT | MB_RTLREADING
        } else {
            0
        }
    }

    /// The plain question without the option.
    pub fn yes_no(texts: &Question) -> bool {
        let text = to_wide(format!("{}\n\n{}", texts.title, texts.content));
        let title = to_wide(TITLE);
        // SAFETY: The strings are NUL-terminated and outlive the modal call.
        let answer = unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_YESNO | MB_ICONWARNING | rtl(texts.language),
            )
        };
        answer == IDYES
    }

    pub fn message(language: Language, text: &str, error: bool) {
        let text = to_wide(text);
        let title = to_wide(TITLE);
        let icon = if error {
            MB_ICONERROR
        } else {
            MB_ICONINFORMATION
        };
        // SAFETY: The strings are NUL-terminated and outlive the modal call.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                icon | rtl(language),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::cleanup_script;

    #[test]
    fn the_cleanup_names_ping_by_its_full_path() {
        let script =
            cleanup_script("GenOnlineUninstall-ab12", r"C:\Windows\System32\PING.EXE").unwrap();
        assert!(script.contains(r"@(C:\Windows\System32\PING.EXE -n 2 127.0.0.1"));
        assert!(!script.contains("@(ping "));
        assert!(script.contains("rmdir /s /q GenOnlineUninstall-ab12 "));
    }

    #[test]
    fn the_cleanup_refuses_anything_cmd_would_interpret() {
        let ping = r"C:\Windows\System32\PING.EXE";
        assert_eq!(cleanup_script("Gen&calc", ping), None);
        assert_eq!(cleanup_script("", ping), None);
        assert_eq!(
            cleanup_script("GenOnlineUninstall-ab", r"C:\Win dows\PING.EXE"),
            None
        );
        assert_eq!(cleanup_script("GenOnlineUninstall-ab", "PING.EXE"), None);
        assert_eq!(
            cleanup_script("GenOnlineUninstall-ab", r"C:\W&\PING.EXE"),
            None
        );
    }
}
