use std::{ffi::OsString, io, path::Path};

/// Starts a program elevated, returning once the process is created. A declined prompt is an `io::Error` with raw OS error 1223.
pub trait Elevator: Send + Sync {
    fn launch(&self, program: &Path, args: &[OsString], working_dir: &Path) -> io::Result<()>;

    /// Like `launch`, but waits for the process and returns its exit code. Elevators that cannot wait refuse.
    fn launch_and_wait(
        &self,
        program: &Path,
        args: &[OsString],
        working_dir: &Path,
    ) -> io::Result<i32> {
        let _ = (program, args, working_dir);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "This elevator cannot wait for the helper",
        ))
    }

    /// Like `launch`, but keeps the process so that exactly this process serves setup's pipe. Elevators that cannot keep it refuse.
    fn launch_held(
        &self,
        program: &Path,
        args: &[OsString],
        working_dir: &Path,
    ) -> io::Result<Box<dyn ElevatedProcess>> {
        let _ = (program, args, working_dir);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "This elevator cannot keep the helper process",
        ))
    }
}

/// An elevated process started by [`Elevator::launch_held`].
pub trait ElevatedProcess: Send + Sync {
    fn pid(&self) -> u32;
    /// The exit code once the process has exited.
    fn exit_code(&self) -> Option<i32>;
    /// Waits up to `timeout` (forever with `None`) and returns the exit code if it exited.
    fn wait(&self, timeout: Option<std::time::Duration>) -> Option<i32>;
}

/// `ShellExecuteExW` with the `runas` verb: always asks for elevation, even when the game folder
/// is writable.
pub struct RunasElevator;

impl Elevator for RunasElevator {
    #[cfg(windows)]
    fn launch(&self, program: &Path, args: &[OsString], working_dir: &Path) -> io::Result<()> {
        runas(program, args, working_dir, false).map(drop)
    }

    #[cfg(windows)]
    fn launch_and_wait(
        &self,
        program: &Path,
        args: &[OsString],
        working_dir: &Path,
    ) -> io::Result<i32> {
        runas(program, args, working_dir, true)
    }

    #[cfg(windows)]
    fn launch_held(
        &self,
        program: &Path,
        args: &[OsString],
        working_dir: &Path,
    ) -> io::Result<Box<dyn ElevatedProcess>> {
        match runas_process(program, args, working_dir)? {
            Some(process) => Ok(Box::new(process)),
            None => Err(io::Error::other("The helper process cannot be watched")),
        }
    }

    #[cfg(not(windows))]
    fn launch(&self, _program: &Path, _args: &[OsString], _working_dir: &Path) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Elevation is only available on Windows",
        ))
    }
}

/// `ShellExecuteExW` with the `runas` verb. With `wait`, it waits for the process and returns its
/// exit code (0 otherwise).
#[cfg(windows)]
fn runas(program: &Path, args: &[OsString], working_dir: &Path, wait: bool) -> io::Result<i32> {
    match runas_process(program, args, working_dir)? {
        Some(process) if wait => process.wait(None).ok_or_else(io::Error::last_os_error),
        None if wait => Err(io::Error::other("The helper process cannot be waited for")),
        _ => Ok(0),
    }
}

/// An elevated process started through `runas`. The handle is closed once, when dropped.
#[cfg(windows)]
struct RunasProcess(std::os::windows::io::OwnedHandle);

#[cfg(windows)]
impl ElevatedProcess for RunasProcess {
    fn pid(&self) -> u32 {
        use std::os::windows::io::AsRawHandle;
        // SAFETY: a valid process handle.
        unsafe { windows_sys::Win32::System::Threading::GetProcessId(self.0.as_raw_handle()) }
    }

    fn exit_code(&self) -> Option<i32> {
        self.wait(Some(std::time::Duration::ZERO))
    }

    fn wait(&self, timeout: Option<std::time::Duration>) -> Option<i32> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::{
            Foundation::WAIT_OBJECT_0,
            System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
        };
        let millis = timeout.map_or(INFINITE, |timeout| {
            u32::try_from(timeout.as_millis()).map_or(INFINITE - 1, |ms| ms.min(INFINITE - 1))
        });
        let mut exit_code: u32 = 0;
        // SAFETY: a valid process handle owned by `self`.
        unsafe {
            if WaitForSingleObject(self.0.as_raw_handle(), millis) != WAIT_OBJECT_0
                || GetExitCodeProcess(self.0.as_raw_handle(), &mut exit_code) == 0
            {
                return None;
            }
        }
        // Exit codes are DWORDs, and a crash code wraps like .NET's.
        Some(exit_code as i32)
    }
}

/// Starts `program` elevated and returns its process (`None` when Windows gave no handle).
#[cfg(windows)]
fn runas_process(
    program: &Path,
    args: &[OsString],
    working_dir: &Path,
) -> io::Result<Option<RunasProcess>> {
    use crate::platform::fsutil::to_wide;
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::{
        Foundation::GetLastError,
        UI::{
            Shell::{
                SEE_MASK_FLAG_NO_UI, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    };
    let parameters: Vec<String> = args
        .iter()
        .map(|a| crate::platform::shell::quote_argument(a))
        .collect();
    let verb = to_wide("runas");
    let file = to_wide(program);
    let directory = to_wide(working_dir);
    let parameters = to_wide(parameters.join(" "));
    // SAFETY: `cbSize` is set and every pointer refers to a NUL-terminated buffer that outlives the call, and the process handle is owned exactly once.
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = u32::try_from(std::mem::size_of::<SHELLEXECUTEINFOW>()).unwrap_or(0);
        // Without its own error dialog the shell reports the real error, and only a declined
        // prompt is ERROR_CANCELLED.
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = parameters.as_ptr();
        info.lpDirectory = directory.as_ptr();
        info.nShow = SW_SHOWNORMAL;
        if ShellExecuteExW(&mut info) == 0 {
            // The shell reports some failures only in `hInstApp` (a code below 33): logged beside
            // the error, which keeps its OS code (a declined prompt is ERROR_CANCELLED).
            let last = i32::try_from(GetLastError()).unwrap_or(i32::MAX);
            crate::platform::log::warning(
                "Setup",
                &format!(
                    "ShellExecuteEx failed: error {last}, shell code {}",
                    info.hInstApp as usize
                ),
            );
            return Err(io::Error::from_raw_os_error(last));
        }
        Ok((!info.hProcess.is_null()).then(|| {
            RunasProcess(std::os::windows::io::OwnedHandle::from_raw_handle(
                info.hProcess,
            ))
        }))
    }
}
