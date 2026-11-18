//! Launching the game and watching its processes.
//!
//! Process creation and enumeration sit behind [`Spawner`] and [`ProcessTable`] so tests never
//! start or inspect real processes.

use crate::paths::AppPaths;
use crate::settings::{
    ini::IniValues,
    json::{
        ANTICHEAT_EOS, ClientConfig, ClientsConfig, DEFAULT_LIVE_EAC_LAUNCHER, DEFAULT_LIVE_EXE,
        DEFAULT_TEST_EXE, GameSettingsFile, LauncherSettingsFile, RENAMED_CLIENT_FILES,
    },
};
use crate::updater::v2::{ClientFolders, V2Game};
use std::{
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Default executable names (the `clients` block of launcher.json overrides them).
pub const LIVE_EXE: &str = DEFAULT_LIVE_EXE;
pub const TEST_EXE: &str = DEFAULT_TEST_EXE;
pub const EAC_EXE: &str = DEFAULT_LIVE_EAC_LAUNCHER;

/// A running process whose name looks like the game (name without `.exe`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameProcess {
    pub name: String,
    pub pid: u32,
}

/// Starts with `GeneralsOnlineZH` or (the renamed
/// clients) `genonline_`, or equals `EAC_LaunchGeneralsOnline`, `eac_launch_genonline` or
/// `LaunchGeneralsOnline` (all case-insensitive). The launcher itself is `GenOnlineLauncher`.
pub fn is_game_process_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("generalsonlinezh")
        || lower.starts_with("genonline_")
        || lower == "eac_launchgeneralsonline"
        || lower == "eac_launch_genonline"
        || lower == "launchgeneralsonline"
}

/// The file to start for the configured client name `configured`: a known client name, legacy or
/// new, becomes whichever of its pair is installed in `game_dir`, the new one first, and the new
/// one when neither is (so a missing client is reported by its new name). Any other name is
/// kept. Old and new client releases both start (odd/tasks/client-rename.md S2).
pub fn installed_name(game_dir: &Path, configured: &str) -> String {
    let pair = RENAMED_CLIENT_FILES.iter().find(|(legacy, new)| {
        configured.eq_ignore_ascii_case(legacy) || configured.eq_ignore_ascii_case(new)
    });
    match pair {
        Some((legacy, new)) => {
            if !game_dir.join(new).is_file() && game_dir.join(legacy).is_file() {
                (*legacy).to_owned()
            } else {
                (*new).to_owned()
            }
        }
        None => configured.to_owned(),
    }
}

/// Enumerates every process as `(name without extension, pid)`.
pub trait ProcessTable: Send + Sync {
    fn processes(&self) -> io::Result<Vec<GameProcess>>;
}

/// Enumeration failures count as "not running".
pub fn is_game_running(table: &dyn ProcessTable) -> bool {
    table
        .processes()
        .map(|all| all.iter().any(|p| is_game_process_name(&p.name)))
        .unwrap_or(false)
}

/// `"name (pid), ..."` or `"unavailable"`.
pub fn describe_running_processes(table: &dyn ProcessTable) -> String {
    match table.processes() {
        Ok(all) => all
            .iter()
            .filter(|p| is_game_process_name(&p.name))
            .map(|p| format!("{} ({})", p.name, p.pid))
            .collect::<Vec<_>>()
            .join(", "),
        Err(_) => "unavailable".to_owned(),
    }
}

/// The Toolhelp snapshot enumerator.
pub struct SystemProcessTable;

impl ProcessTable for SystemProcessTable {
    #[cfg(windows)]
    fn processes(&self) -> io::Result<Vec<GameProcess>> {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
            System::Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
        };
        let mut out = Vec::new();
        // SAFETY: the snapshot handle is checked and closed; `entry` is a plain-old-data struct
        // whose `dwSize` is set before use, as the API requires.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(snapshot, &mut entry) != 0;
            while more {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let file = String::from_utf16_lossy(&entry.szExeFile[..len]);
                let name = match file.rsplit_once('.') {
                    Some((stem, ext)) if ext.eq_ignore_ascii_case("exe") => stem.to_owned(),
                    _ => file,
                };
                out.push(GameProcess {
                    name,
                    pid: entry.th32ProcessID,
                });
                more = Process32NextW(snapshot, &mut entry) != 0;
            }
            CloseHandle(snapshot);
        }
        Ok(out)
    }

    #[cfg(not(windows))]
    fn processes(&self) -> io::Result<Vec<GameProcess>> {
        Ok(Vec::new())
    }
}

/// A running process with its file name (`generals.exe`) and, when this process may query it,
/// the full path of its image (the uninstall closes a launcher by its path, not its name).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunningImage {
    pub pid: u32,
    pub file_name: String,
    pub path: Option<PathBuf>,
}

/// Whether a process file name is a game: `generals.exe` or `game.dat` of either game, or a
/// Generals Online client ([`is_game_process_name`]). Case-insensitive.
pub fn is_game_image(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    lower == "generals.exe" || lower == "game.dat" || is_game_process_name(stem)
}

/// Whether a process runs from `folder` (PATCH_FORMAT 6.3 step 2): its image lies below it. A
/// game process whose path cannot be read ([`is_game_image`]) counts too, since it may run from
/// there.
pub fn any_runs_from(images: &[RunningImage], folder: &Path) -> bool {
    images.iter().any(|image| match &image.path {
        Some(path) => crate::fsutil::is_strictly_within(folder, path),
        None => is_game_image(&image.file_name),
    })
}

/// Every running process with its image path where it can be read (Toolhelp snapshot, then
/// `QueryFullProcessImageNameW` with `PROCESS_QUERY_LIMITED_INFORMATION`, Windows Vista and later).
#[cfg(windows)]
pub fn running_images() -> io::Result<Vec<RunningImage>> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
        },
    };
    let mut out = Vec::new();
    // SAFETY: the snapshot and process handles are checked and closed; `entry` is a plain-old-data
    // struct whose `dwSize` is set before use; `buffer` outlives the call that fills it and `len`
    // holds its capacity on entry and the written length on success.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let file_name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            let mut path = None;
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.th32ProcessID);
            if !process.is_null() {
                let mut buffer = [0u16; 1024];
                let mut written = buffer.len() as u32;
                if QueryFullProcessImageNameW(
                    process,
                    PROCESS_NAME_WIN32,
                    buffer.as_mut_ptr(),
                    &mut written,
                ) != 0
                {
                    path = Some(PathBuf::from(OsString::from_wide(
                        &buffer[..written as usize],
                    )));
                }
                CloseHandle(process);
            }
            out.push(RunningImage {
                pid: entry.th32ProcessID,
                file_name,
                path,
            });
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    Ok(out)
}

#[cfg(not(windows))]
pub fn running_images() -> io::Result<Vec<RunningImage>> {
    Ok(Vec::new())
}

/// Waits up to `timeout` for the process `pid` to exit on its own. A process that is already gone
/// is not an error.
#[cfg(windows)]
pub fn wait_for_exit(pid: u32, timeout: Duration) -> io::Result<()> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    // SAFETY: the handle is checked before use and closed exactly once.
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if process.is_null() {
            let error = io::Error::last_os_error();
            // ERROR_INVALID_PARAMETER: no such process (it already exited).
            return if error.raw_os_error() == Some(87) {
                Ok(())
            } else {
                Err(error)
            };
        }
        let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        let result = if WaitForSingleObject(process, millis) == WAIT_OBJECT_0 {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("process {pid} did not exit"),
            ))
        };
        CloseHandle(process);
        result
    }
}

#[cfg(not(windows))]
pub fn wait_for_exit(_pid: u32, _timeout: Duration) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "waiting for a process is only implemented on Windows",
    ))
}

/// Ends the process `pid` (`TerminateProcess`) and waits up to `timeout` for it to be gone. A
/// process that is already gone is not an error.
#[cfg(windows)]
pub fn terminate(pid: u32, timeout: Duration) -> io::Result<()> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess,
            WaitForSingleObject,
        },
    };
    // SAFETY: the handle is checked before use and closed exactly once.
    unsafe {
        let process = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
        if process.is_null() {
            let error = io::Error::last_os_error();
            // ERROR_INVALID_PARAMETER: no such process (it already exited).
            return if error.raw_os_error() == Some(87) {
                Ok(())
            } else {
                Err(error)
            };
        }
        let result = if TerminateProcess(process, 1) == 0 {
            Err(io::Error::last_os_error())
        } else {
            let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
            if WaitForSingleObject(process, millis) == WAIT_OBJECT_0 {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("process {pid} did not exit"),
                ))
            }
        };
        CloseHandle(process);
        result
    }
}

#[cfg(not(windows))]
pub fn terminate(_pid: u32, _timeout: Duration) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Processes can only be ended on Windows",
    ))
}

/// Resolution and windowing passed to the game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaunchOptions {
    pub windowed: bool,
    pub width: i32,
    pub height: i32,
}

fn eq_ci(arg: &OsStr, flag: &str) -> bool {
    arg.to_str().is_some_and(|a| a.eq_ignore_ascii_case(flag))
}

impl LaunchOptions {
    /// launcher.json, then the native resolution if none was saved, then the Options.ini
    /// `Resolution`, then the `-win`, `-xres` and `-yres` command-line overrides.
    pub fn resolve(
        launcher: &LauncherSettingsFile,
        ini: &IniValues,
        native: impl FnOnce() -> (i32, i32),
        args: &[OsString],
    ) -> Self {
        let (width, height) = launcher.saved_resolution().unwrap_or_else(native);
        let mut options = Self {
            windowed: launcher.windowed,
            width,
            height,
        };
        if let Some((w, h)) = ini.resolution() {
            options.width = w;
            options.height = h;
        }
        options.apply_args(args);
        options
    }

    /// Applies the `-win`, `-xres` and `-yres` command-line overrides.
    pub fn apply_args(&mut self, args: &[OsString]) {
        let mut index = 0;
        while index < args.len() {
            let arg = args[index].as_os_str();
            let next = args.get(index + 1).and_then(|a| a.to_str());
            if eq_ci(arg, "-win") {
                self.windowed = true;
            } else if eq_ci(arg, "-xres") {
                if let Some(width) = next.and_then(|v| v.trim().parse().ok()) {
                    self.width = width;
                }
            } else if eq_ci(arg, "-yres")
                && let Some(height) = next.and_then(|v| v.trim().parse().ok())
            {
                self.height = height;
            }
            index += 1;
        }
    }
}

/// Forwarded arguments plus `-win` (if windowed and absent) and `-xres W -yres H` (if absent).
pub fn build_args(incoming: &[OsString], options: &LaunchOptions) -> Vec<OsString> {
    let has = |flag: &str| incoming.iter().any(|a| eq_ci(a, flag));
    let mut args = incoming.to_vec();
    if options.windowed && !has("-win") {
        args.push("-win".into());
    }
    if !has("-xres") {
        args.push("-xres".into());
        args.push(options.width.to_string().into());
    }
    if !has("-yres") {
        args.push("-yres".into());
        args.push(options.height.to_string().into());
    }
    args
}

/// Whether Play starts the test client: the selector only exists when the test executable is
/// present.
pub fn runs_test_client(has_test_client: bool, use_test_client: bool) -> bool {
    has_test_client && use_test_client
}

/// A client executable from launcher.json must be a bare `.exe` file name: no directories,
/// drive letters, parent references or control characters.
pub fn checked_client_exe(name: &str) -> Result<&str, LaunchError> {
    let has_exe_extension = name
        .len()
        .checked_sub(4)
        .and_then(|at| name.get(at..))
        .is_some_and(|ext| ext.eq_ignore_ascii_case(".exe"));
    let bare = !name.is_empty()
        && !name.contains(['/', '\\', ':'])
        && name != "."
        && name != ".."
        && !name.chars().any(char::is_control)
        && Path::new(name).file_name() == Some(OsStr::new(name));
    if bare && has_exe_extension {
        Ok(name)
    } else {
        Err(LaunchError::InvalidClientExe(name.to_owned()))
    }
}

/// Each client names its own plain executable and, optionally, its own Easy Anti-Cheat launcher,
/// which starts it directly.
pub fn select_executable(client: &ClientConfig, easy_anticheat: bool) -> Result<&str, LaunchError> {
    match (&client.eac_launcher, easy_anticheat) {
        (Some(launcher), true) => checked_client_exe(launcher),
        _ => checked_client_exe(&client.exe),
    }
}

/// A fully resolved game launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchPlan {
    pub exe_name: String,
    pub exe_path: PathBuf,
    pub working_dir: PathBuf,
    pub args: Vec<OsString>,
    pub easy_anticheat: bool,
    pub offline: bool,
    pub windowed: bool,
}

#[derive(Debug)]
pub enum LaunchError {
    /// The chosen executable is not in the game folder (for example before the first update).
    ExecutableMissing(String),
    /// A client executable in launcher.json is not a bare `.exe` file name.
    InvalidClientExe(String),
    /// Easy Anti-Cheat was installed but Windows has not restarted yet.
    RestartRequired(String),
    Spawn(io::Error),
}

impl std::fmt::Display for LaunchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ExecutableMissing(name) => write!(f, "{name} was not found in the game folder"),
            Self::InvalidClientExe(name) => {
                write!(f, "\"{name}\" is not a valid client executable name")
            }
            Self::RestartRequired(component) => {
                write!(
                    f,
                    "Windows must restart before {component} protected play is available"
                )
            }
            Self::Spawn(e) => write!(f, "The game process did not start: {e}"),
        }
    }
}

impl std::error::Error for LaunchError {}

pub struct LaunchInputs<'a> {
    pub game_dir: &'a Path,
    /// launcher.json `clients`.
    pub clients: &'a ClientsConfig,
    /// Arguments the launcher itself received, forwarded verbatim.
    pub incoming_args: &'a [OsString],
    pub options: LaunchOptions,
    /// launcher.json `channel` is `test`.
    pub use_test_client: bool,
    /// `None` when settings.json is missing or unreadable (EAC is then off).
    pub settings: Option<&'a GameSettingsFile>,
    /// Offline play skips the EAC bootstrap.
    pub offline: bool,
    /// The component name when a Windows restart is pending.
    pub pending_restart: Option<String>,
}

/// Whether the game folder offers the test environment (the client selector's visibility): the
/// configured test executable is a valid name and exists. An invalid name means no test client.
pub fn has_test_client(game_dir: &Path, clients: &ClientsConfig) -> bool {
    checked_client_exe(&clients.test.exe)
        .is_ok_and(|exe| game_dir.join(installed_name(game_dir, exe)).is_file())
}

/// The client a launch starts: the test client when it is installed and chosen, else the live one.
fn selected_client<'a>(
    game_dir: &Path,
    clients: &'a ClientsConfig,
    use_test_client: bool,
) -> &'a ClientConfig {
    if runs_test_client(has_test_client(game_dir, clients), use_test_client) {
        &clients.test
    } else {
        &clients.live
    }
}

/// The Easy Anti-Cheat launcher a launch would start, and whether it is in the game folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EacLauncherFile {
    pub name: String,
    pub present: bool,
}

/// The launcher file an online launch needs, checked before Play: `Some` when Easy Anti-Cheat is
/// switched on in `settings.json` and the selected client names a valid launcher, the same
/// conditions as `plan_launch` (which fails with `ExecutableMissing` for it). Offline play never
/// needs it; the caller decides that.
pub fn eac_launcher_file(
    game_dir: &Path,
    clients: &ClientsConfig,
    use_test_client: bool,
    settings: Option<&GameSettingsFile>,
) -> Option<EacLauncherFile> {
    if !settings.is_some_and(GameSettingsFile::is_easy_anticheat) {
        return None;
    }
    let client = selected_client(game_dir, clients, use_test_client);
    let name = installed_name(
        game_dir,
        checked_client_exe(client.eac_launcher.as_deref()?).ok()?,
    );
    Some(EacLauncherFile {
        present: game_dir.join(&name).is_file(),
        name,
    })
}

pub fn plan_launch(inputs: &LaunchInputs<'_>) -> Result<LaunchPlan, LaunchError> {
    let clients = inputs.clients;
    let client = selected_client(inputs.game_dir, clients, inputs.use_test_client);
    // Easy Anti-Cheat needs the setting, online play and a launcher configured for this client.
    let easy_anticheat = inputs
        .settings
        .is_some_and(GameSettingsFile::is_easy_anticheat)
        && !inputs.offline
        && client.eac_launcher.is_some();
    if easy_anticheat && let Some(component) = &inputs.pending_restart {
        return Err(LaunchError::RestartRequired(component.clone()));
    }
    let exe_name = installed_name(inputs.game_dir, select_executable(client, easy_anticheat)?);
    let exe_path = inputs.game_dir.join(&exe_name);
    if !exe_path.is_file() {
        return Err(LaunchError::ExecutableMissing(exe_name));
    }
    Ok(LaunchPlan {
        exe_name,
        exe_path,
        working_dir: inputs.game_dir.to_path_buf(),
        args: build_args(inputs.incoming_args, &inputs.options),
        easy_anticheat,
        offline: inputs.offline,
        windowed: inputs.options.windowed,
    })
}

/// What a PATCH_FORMAT v2 launch (6.8) needs. The caller resolves the active profile: `client`
/// is `ClientFolders::new(paths, <profile channel>, game)` and `profile_file` the absolute
/// `profiles\<id>.json` ([`crate::profiles::profile_path`]).
pub struct V2LaunchInputs<'a> {
    /// The client folders of the active profile's channel and the game.
    pub client: &'a ClientFolders,
    /// The absolute path of the active profile file, passed with `-packs`.
    pub profile_file: &'a Path,
    /// The retail game folder, passed with `-setCwd`.
    pub retail_dir: &'a Path,
    /// client.json `plugins.anticheat`: `genonline_eos` (Easy Anti-Cheat) or
    /// `genonline_anticheat`.
    pub anticheat: &'a str,
    /// Arguments the launcher itself received, forwarded verbatim and first.
    pub incoming_args: &'a [OsString],
    pub options: LaunchOptions,
    /// Offline play starts the plain client, without Easy Anti-Cheat.
    pub offline: bool,
    /// The component name when a Windows restart is pending.
    pub pending_restart: Option<String>,
}

/// The v2 launch (PATCH_FORMAT 6.8, phase B3 S5): with Easy Anti-Cheat (`genonline_eos`) and
/// online, `client\<channel>\<game>\genonline_<game>_protected.exe`, otherwise
/// `genonline_<game>.exe` from the same folder. Arguments: the forwarded ones, then
/// `-setCwd "<retail folder>"` and `-packs "<profile file>"` unless already given, then
/// [`build_args`] (`-win`, `-xres`, `-yres`). No `-launcher-token`.
///
/// The working directory is the retail game folder, as 6.8 says. The Easy Anti-Cheat launcher
/// resolves its `executable` against its own folder, not the working directory (tested with
/// start_protected_game 1.9.4), and the game resolves its data through `-setCwd`.
pub fn plan_launch_v2(inputs: &V2LaunchInputs<'_>) -> Result<LaunchPlan, LaunchError> {
    let easy_anticheat = !inputs.offline && inputs.anticheat.eq_ignore_ascii_case(ANTICHEAT_EOS);
    if easy_anticheat && let Some(component) = &inputs.pending_restart {
        return Err(LaunchError::RestartRequired(component.clone()));
    }
    let folder = inputs.client.current();
    // The v2 client's own names (S3); the legacy names are never used or renamed here.
    let game = inputs.client.game();
    let exe_name = if easy_anticheat {
        game.protected_exe()
    } else {
        game.client_exe()
    };
    let exe_path = folder.join(&exe_name);
    if !exe_path.is_file() {
        return Err(LaunchError::ExecutableMissing(exe_name));
    }
    let incoming = inputs.incoming_args;
    let has = |flag: &str| incoming.iter().any(|a| eq_ci(a, flag));
    let mut args = incoming.to_vec();
    if !has("-setCwd") {
        args.push("-setCwd".into());
        args.push(inputs.retail_dir.as_os_str().to_owned());
    }
    if !has("-packs") {
        args.push("-packs".into());
        args.push(inputs.profile_file.as_os_str().to_owned());
    }
    Ok(LaunchPlan {
        exe_name,
        exe_path,
        working_dir: inputs.retail_dir.to_path_buf(),
        args: build_args(&args, &inputs.options),
        easy_anticheat,
        offline: inputs.offline,
        windowed: inputs.options.windowed,
    })
}

/// Whether a v2 client of `game` runs from any channel's `client\<channel>\<game>\` folder
/// ([`any_runs_from`]; a game process whose path cannot be read counts as running). Without a
/// `client\` folder no v2 client is installed, so none runs.
pub fn v2_client_running(images: &[RunningImage], paths: &AppPaths, game: V2Game) -> bool {
    let Ok(channels) = std::fs::read_dir(paths.client_folders()) else {
        return false;
    };
    channels
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter_map(|channel| ClientFolders::new(paths, &channel, game).ok())
        .any(|folders| any_runs_from(images, &folders.current()))
}

/// A started game process.
pub trait GameChild: Send {
    /// True once the process has exited (or can no longer be queried).
    fn has_exited(&mut self) -> bool;
}

pub trait Spawner {
    fn spawn(&self, plan: &LaunchPlan) -> io::Result<Box<dyn GameChild>>;
}

/// Starts the executable directly (no shell) with the game folder as working directory, an
/// argument list and no elevation.
pub struct SystemSpawner;

struct StdChild(std::process::Child);

impl GameChild for StdChild {
    fn has_exited(&mut self) -> bool {
        self.0
            .try_wait()
            .map(|status| status.is_some())
            .unwrap_or(true)
    }
}

impl Spawner for SystemSpawner {
    fn spawn(&self, plan: &LaunchPlan) -> io::Result<Box<dyn GameChild>> {
        use std::process::{Command, Stdio};
        let child = Command::new(&plan.exe_path)
            .args(&plan.args)
            .current_dir(&plan.working_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(Box::new(StdChild(child)))
    }
}

/// Starts the game and records the session in `tracker`.
pub fn launch(
    plan: &LaunchPlan,
    spawner: &dyn Spawner,
    tracker: &mut SessionTracker,
) -> Result<(), LaunchError> {
    crate::log::info(
        "Game",
        &format!(
            "Launching {}; offline={}, windowed={}",
            plan.exe_name, plan.offline, plan.windowed
        ),
    );
    let child = spawner.spawn(plan).map_err(LaunchError::Spawn)?;
    tracker.start(child);
    Ok(())
}

/// Consecutive quiet one-second polls after which a session counts as ended.
pub const QUIET_POLLS_TO_END: u8 = 3;

/// The "3 quiet polls" exit rule: the session ends only after
/// three consecutive polls in which the started process has exited and no game-named process
/// exists, which covers the Easy Anti-Cheat hand-off.
#[derive(Default)]
pub struct SessionTracker {
    child: Option<Box<dyn GameChild>>,
    quiet_polls: u8,
}

impl SessionTracker {
    pub fn start(&mut self, child: Box<dyn GameChild>) {
        self.child = Some(child);
        self.quiet_polls = 0;
    }

    pub fn has_session(&self) -> bool {
        self.child.is_some()
    }

    /// One 1 s poll. Returns whether the game counts as running.
    pub fn poll(&mut self, table: &dyn ProcessTable) -> bool {
        let any_game_process = is_game_running(table);
        if let Some(child) = self.child.as_mut() {
            let started_process_running = !child.has_exited();
            self.quiet_polls = if started_process_running || any_game_process {
                0
            } else {
                self.quiet_polls + 1
            };
            if self.quiet_polls >= QUIET_POLLS_TO_END {
                self.child = None;
                self.quiet_polls = 0;
                crate::log::info("Game", "Game session ended");
            }
        }
        self.child.is_some() || any_game_process
    }
}

/// The game-open state counts as "persisted" after this long.
pub const OPEN_STATE_WARNING_AFTER: Duration = Duration::from_secs(10);

/// When the home has shown the game-running state for more than 10 s, one warning with the
/// process list is logged. The clock restarts whenever the state flips or the game is launched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpenStateWatch {
    started: Option<Instant>,
    logged: bool,
}

impl OpenStateWatch {
    /// The running state changed (a poll, or the launcher started the game).
    pub fn state_changed(&mut self, running: bool, now: Instant) {
        self.started = running.then_some(now);
        self.logged = false;
    }

    /// One 1 s tick with the current state. True exactly once per running state, at the first
    /// tick that is at least 10 s after the state began.
    pub fn tick(&mut self, running: bool, now: Instant) -> bool {
        let Some(started) = self.started else {
            return false;
        };
        if !running
            || self.logged
            || now.saturating_duration_since(started) < OPEN_STATE_WARNING_AFTER
        {
            return false;
        }
        self.logged = true;
        true
    }
}

pub fn open_state_warning(description: &str) -> String {
    format!(
        "Game-open state persisted for more than {} seconds: {description}",
        OPEN_STATE_WARNING_AFTER.as_secs()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::RefCell,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    static DEFAULTS: std::sync::LazyLock<ClientsConfig> =
        std::sync::LazyLock::new(ClientsConfig::default);

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn a_process_runs_from_a_client_folder_by_its_image_path() {
        let image = |name: &str, path: Option<&str>| RunningImage {
            pid: 1,
            file_name: name.into(),
            path: path.map(PathBuf::from),
        };
        let folder = Path::new(r"C:\Users\p\AppData\Local\GeneralsOnline\client\live");
        let inside = image(
            "generalsonline.exe",
            Some(r"C:\Users\p\AppData\Local\GeneralsOnline\CLIENT\Live\generalsonline.exe"),
        );
        let elsewhere = image("generals.exe", Some(r"C:\Games\Zero Hour\generals.exe"));
        let sibling = image(
            "generalsonline.exe",
            Some(r"C:\Users\p\AppData\Local\GeneralsOnline\client\live-old\generalsonline.exe"),
        );
        let unreadable_game = image("generals.exe", None);
        let unreadable_other = image("explorer.exe", None);
        assert!(any_runs_from(&[elsewhere.clone(), inside], folder));
        assert!(!any_runs_from(&[elsewhere.clone(), sibling], folder));
        assert!(any_runs_from(&[unreadable_game], folder));
        assert!(!any_runs_from(&[elsewhere, unreadable_other], folder));
    }

    fn game_folder(files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for f in files {
            std::fs::write(dir.path().join(f), "inert test fixture").unwrap();
        }
        dir
    }

    fn settings(anticheat: &str) -> GameSettingsFile {
        let mut s = GameSettingsFile::default();
        s.plugins.anticheat = anticheat.to_owned();
        s
    }

    fn opts() -> LaunchOptions {
        LaunchOptions {
            windowed: false,
            width: 1920,
            height: 1080,
        }
    }

    #[test]
    fn game_process_names() {
        for yes in [
            "GeneralsOnlineZH_60",
            "generalsonlinezh_testenvironment",
            "GeneralsOnlineZH",
            "EAC_LaunchGeneralsOnline",
            "launchgeneralsonline",
            // The renamed clients (odd/tasks/client-rename.md S1).
            "genonline_zerohour",
            "genonline_zerohour_test",
            "genonline_generals",
            "GenOnline_Generals_Test",
            "eac_launch_genonline",
        ] {
            assert!(is_game_process_name(yes), "{yes}");
        }
        for no in [
            "Generals",
            "explorer",
            "EAC_LaunchGeneralsOnline2",
            "LaunchGeneralsOnlineX",
            "XGeneralsOnlineZH",
            "GenOnlineLauncher",
            "eac_launch_genonline2",
        ] {
            assert!(!is_game_process_name(no), "{no}");
        }
    }

    /// The uninstall's game check (LAUNCHER_LIFECYCLE §7): the retail executables of both games
    /// and the Generals Online clients, but not the launcher.
    #[test]
    fn game_images_are_the_retail_games_and_the_clients() {
        for yes in [
            "generals.exe",
            "Generals.exe",
            "game.dat",
            "GAME.DAT",
            "GeneralsOnlineZH_60.exe",
            "EAC_LaunchGeneralsOnline.exe",
        ] {
            assert!(is_game_image(yes), "{yes}");
        }
        for no in [
            "GenOnlineLauncher.exe",
            "explorer.exe",
            "generals.dat",
            "game.exe",
        ] {
            assert!(!is_game_image(no), "{no}");
        }
    }

    /// The image of this test process is found by its pid, with its full path.
    #[cfg(windows)]
    #[test]
    fn running_images_include_this_process_with_its_path() {
        let own = running_images()
            .unwrap()
            .into_iter()
            .find(|image| image.pid == std::process::id())
            .unwrap();
        assert_eq!(
            own.path.unwrap().canonicalize().unwrap(),
            std::env::current_exe().unwrap().canonicalize().unwrap()
        );
    }

    #[test]
    fn executable_selection_matrix() {
        let live = ClientConfig::default_live();
        let test = ClientConfig::default_test();
        let live_no_eac = ClientConfig {
            eac_launcher: None,
            ..ClientConfig::default_live()
        };
        let test_eac = ClientConfig {
            eac_launcher: Some("EAC_LaunchGeneralsOnline_Test.exe".into()),
            ..ClientConfig::default_test()
        };
        let custom = ClientConfig {
            exe: "My.EXE".into(),
            eac_launcher: Some("MyEac.exe".into()),
            extra: Default::default(),
        };
        let cases: [(&ClientConfig, bool, &str); 8] = [
            (&live, false, LIVE_EXE),
            (&live, true, EAC_EXE), // live + EAC goes through the EAC launcher
            (&test, false, TEST_EXE),
            (&test, true, TEST_EXE), // no launcher configured: the test client never uses EAC
            (&live_no_eac, true, LIVE_EXE),
            (&test_eac, true, "EAC_LaunchGeneralsOnline_Test.exe"),
            (&custom, false, "My.EXE"),
            (&custom, true, "MyEac.exe"),
        ];
        for (client, eac, expected) in cases {
            assert_eq!(select_executable(client, eac).unwrap(), expected);
        }
    }

    #[test]
    fn client_exe_names_must_be_bare_exe_files() {
        for ok in ["a.exe", "GeneralsOnlineZH_60.exe", "My Game.EXE", "a.b.exe"] {
            assert_eq!(checked_client_exe(ok).unwrap(), ok);
        }
        for bad in [
            "",
            ".",
            "..",
            "..\\x.exe",
            "C:\\x.exe",
            "C:x.exe",
            "sub/x.exe",
            "sub\\x.exe",
            "x.bat",
            "x",
            ".exe.txt",
            "x\u{7}.exe",
            "x\n.exe",
        ] {
            assert!(
                matches!(checked_client_exe(bad), Err(LaunchError::InvalidClientExe(n)) if n == bad),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn args_are_forwarded_and_completed() {
        assert_eq!(
            build_args(&[], &opts()),
            os(&["-xres", "1920", "-yres", "1080"])
        );
        let windowed = LaunchOptions {
            windowed: true,
            ..opts()
        };
        assert_eq!(
            build_args(&os(&["-quickstart"]), &windowed),
            os(&["-quickstart", "-win", "-xres", "1920", "-yres", "1080"])
        );
        // Flags already present are not duplicated, whatever their case.
        assert_eq!(
            build_args(&os(&["-WIN", "-XRES", "800", "-yres", "600"]), &windowed),
            os(&["-WIN", "-XRES", "800", "-yres", "600"])
        );
        assert_eq!(
            build_args(&os(&["-yres", "600"]), &opts()),
            os(&["-yres", "600", "-xres", "1920"])
        );
    }

    #[test]
    fn launch_options_follow_the_override_chain() {
        let mut launcher = LauncherSettingsFile::default();
        let ini = crate::settings::ini::IniDocument::parse("Resolution = 1600 900\n").values();
        let none = IniValues::default();
        // Nothing saved: native.
        let o = LaunchOptions::resolve(&launcher, &none, || (2560, 1440), &[]);
        assert_eq!((o.width, o.height, o.windowed), (2560, 1440, false));
        // launcher.json beats native; Options.ini beats launcher.json.
        launcher.windowed = true;
        launcher.resolution_width = 1280;
        launcher.resolution_height = 720;
        let o = LaunchOptions::resolve(&launcher, &none, || unreachable!(), &[]);
        assert_eq!((o.width, o.height, o.windowed), (1280, 720, true));
        let o = LaunchOptions::resolve(&launcher, &ini, || unreachable!(), &[]);
        assert_eq!((o.width, o.height), (1600, 900));
        // Command-line args beat everything.
        let o = LaunchOptions::resolve(
            &launcher,
            &ini,
            || unreachable!(),
            &os(&["-xres", "640", "-YRES", "480"]),
        );
        assert_eq!((o.width, o.height), (640, 480));
        let o = LaunchOptions::resolve(
            &LauncherSettingsFile::default(),
            &none,
            || (1, 1),
            &os(&["-win", "-xres", "x"]),
        );
        assert!(o.windowed);
        assert_eq!(o.width, 1, "an unparsable value is ignored");
        let o = LaunchOptions::resolve(
            &LauncherSettingsFile::default(),
            &none,
            || (1, 1),
            &os(&["-xres"]),
        );
        assert_eq!(o.width, 1, "a trailing flag without a value is ignored");
    }

    #[test]
    fn plan_uses_the_game_dir_and_selected_exe() {
        let dir = game_folder(&[LIVE_EXE, TEST_EXE, EAC_EXE]);
        let s = settings("goanticheat");
        let plan = plan_launch(&LaunchInputs {
            game_dir: dir.path(),
            clients: &DEFAULTS,
            incoming_args: &os(&["-foo"]),
            options: opts(),
            use_test_client: true,
            settings: Some(&s),
            offline: false,
            pending_restart: None,
        })
        .unwrap();
        assert_eq!(plan.exe_name, TEST_EXE);
        assert_eq!(plan.exe_path, dir.path().join(TEST_EXE));
        assert_eq!(plan.working_dir, dir.path());
        assert_eq!(plan.args, os(&["-foo", "-xres", "1920", "-yres", "1080"]));
        assert!(!plan.easy_anticheat);
    }

    /// Old and new client releases both start (odd/tasks/client-rename.md S2): a known name, old or
    /// new, launches whichever of its pair is installed, the new one first; other names are kept.
    #[test]
    fn the_installed_client_name_is_launched_old_or_new() {
        let old = ClientsConfig {
            live: ClientConfig {
                exe: "GeneralsOnlineZH_60.exe".into(),
                eac_launcher: Some("EAC_LaunchGeneralsOnline.exe".into()),
                extra: Default::default(),
            },
            test: ClientConfig {
                exe: "GeneralsOnlineZH_TestEnvironment.exe".into(),
                eac_launcher: None,
                extra: Default::default(),
            },
            extra: Default::default(),
        };
        let eac = settings("easyanticheat");
        let plan = |dir: &tempfile::TempDir,
                    clients: &ClientsConfig,
                    test: bool,
                    s: Option<&GameSettingsFile>| {
            plan_launch(&LaunchInputs {
                game_dir: dir.path(),
                clients,
                incoming_args: &[],
                options: opts(),
                use_test_client: test,
                settings: s,
                offline: false,
                pending_restart: None,
            })
            .map(|plan| plan.exe_name)
        };
        // An old release with the defaults (new names) or a launcher.json that saved the old ones.
        let before = game_folder(&[
            "GeneralsOnlineZH_60.exe",
            "GeneralsOnlineZH_TestEnvironment.exe",
            "EAC_LaunchGeneralsOnline.exe",
        ]);
        for clients in [&*DEFAULTS, &old] {
            assert_eq!(
                plan(&before, clients, false, None).unwrap(),
                "GeneralsOnlineZH_60.exe"
            );
            assert_eq!(
                plan(&before, clients, true, None).unwrap(),
                "GeneralsOnlineZH_TestEnvironment.exe"
            );
            assert_eq!(
                plan(&before, clients, false, Some(&eac)).unwrap(),
                "EAC_LaunchGeneralsOnline.exe"
            );
            assert!(has_test_client(before.path(), clients));
        }
        // A renamed release, next to the old files it left behind: the new names win.
        let after = game_folder(&[
            "GeneralsOnlineZH_60.exe",
            "EAC_LaunchGeneralsOnline.exe",
            "genonline_zerohour.exe",
            "genonline_zerohour_test.exe",
            "eac_launch_genonline.exe",
        ]);
        for clients in [&*DEFAULTS, &old] {
            assert_eq!(
                plan(&after, clients, false, None).unwrap(),
                "genonline_zerohour.exe"
            );
            assert_eq!(
                plan(&after, clients, true, None).unwrap(),
                "genonline_zerohour_test.exe"
            );
            assert_eq!(
                plan(&after, clients, false, Some(&eac)).unwrap(),
                "eac_launch_genonline.exe"
            );
            let file = eac_launcher_file(after.path(), clients, false, Some(&eac)).unwrap();
            assert_eq!(file.name, "eac_launch_genonline.exe");
            assert!(file.present);
        }
        // Nothing installed: the error names the new client.
        let empty = game_folder(&[]);
        assert!(matches!(
            plan(&empty, &old, false, None),
            Err(LaunchError::ExecutableMissing(name)) if name == "genonline_zerohour.exe"
        ));
        // A name the player configured is used as it is.
        let custom = ClientsConfig {
            live: ClientConfig {
                exe: "MyClient.exe".into(),
                eac_launcher: None,
                extra: Default::default(),
            },
            ..ClientsConfig::default()
        };
        assert_eq!(
            plan(
                &game_folder(&["MyClient.exe", "genonline_zerohour.exe"]),
                &custom,
                false,
                None
            )
            .unwrap(),
            "MyClient.exe"
        );
    }

    #[test]
    fn eac_is_used_when_configured_and_dropped_offline() {
        let dir = game_folder(&[LIVE_EXE, EAC_EXE]);
        let s = settings("easyanticheat");
        let make = |offline| LaunchInputs {
            game_dir: dir.path(),
            clients: &DEFAULTS,
            incoming_args: &[],
            options: opts(),
            use_test_client: false,
            settings: Some(&s),
            offline,
            pending_restart: None,
        };
        assert_eq!(plan_launch(&make(false)).unwrap().exe_name, EAC_EXE);
        assert_eq!(plan_launch(&make(true)).unwrap().exe_name, LIVE_EXE);
        // Unreadable settings.json means no EAC.
        let mut no_settings = make(false);
        no_settings.settings = None;
        assert_eq!(plan_launch(&no_settings).unwrap().exe_name, LIVE_EXE);
    }

    #[test]
    fn pending_restart_blocks_eac_only() {
        let dir = game_folder(&[LIVE_EXE, EAC_EXE]);
        let s = settings("easyanticheat");
        let mut inputs = LaunchInputs {
            game_dir: dir.path(),
            clients: &DEFAULTS,
            incoming_args: &[],
            options: opts(),
            use_test_client: false,
            settings: Some(&s),
            offline: false,
            pending_restart: Some("Easy Anti-Cheat".into()),
        };
        assert!(matches!(
            plan_launch(&inputs),
            Err(LaunchError::RestartRequired(c)) if c == "Easy Anti-Cheat"
        ));
        inputs.offline = true;
        assert!(plan_launch(&inputs).is_ok());
    }

    #[test]
    fn live_uses_eac_and_test_runs_without_it() {
        let dir = game_folder(&[LIVE_EXE, TEST_EXE, EAC_EXE]);
        let s = settings("easyanticheat");
        let make = |use_test_client, pending_restart: Option<String>| LaunchInputs {
            game_dir: dir.path(),
            clients: &DEFAULTS,
            incoming_args: &[],
            options: opts(),
            use_test_client,
            settings: Some(&s),
            offline: false,
            pending_restart,
        };
        let live = plan_launch(&make(false, None)).unwrap();
        assert_eq!(live.exe_name, EAC_EXE);
        assert!(live.easy_anticheat);
        let test = plan_launch(&make(true, None)).unwrap();
        assert_eq!(test.exe_name, TEST_EXE);
        assert!(!test.easy_anticheat);
        // A pending EAC restart blocks only the live client.
        let restart = || Some("Easy Anti-Cheat".to_owned());
        assert!(matches!(
            plan_launch(&make(false, restart())),
            Err(LaunchError::RestartRequired(_))
        ));
        assert_eq!(
            plan_launch(&make(true, restart())).unwrap().exe_name,
            TEST_EXE
        );
    }

    fn clients_from(json: &str) -> ClientsConfig {
        LauncherSettingsFile::parse(json).unwrap().clients
    }

    #[test]
    fn custom_test_client_and_its_own_eac_launcher() {
        let clients = clients_from(
            r#"{"clients":{"test":{"exe":"Test2.exe","eac_launcher":"EAC_LaunchGeneralsOnline_Test.exe"}}}"#,
        );
        let dir = game_folder(&[
            LIVE_EXE,
            EAC_EXE,
            "Test2.exe",
            "EAC_LaunchGeneralsOnline_Test.exe",
        ]);
        assert!(has_test_client(dir.path(), &clients));
        assert!(!has_test_client(dir.path(), &ClientsConfig::default()));
        let s = settings("easyanticheat");
        let make = |use_test_client, offline| LaunchInputs {
            game_dir: dir.path(),
            clients: &clients,
            incoming_args: &[],
            options: opts(),
            use_test_client,
            settings: Some(&s),
            offline,
            pending_restart: None,
        };
        let test = plan_launch(&make(true, false)).unwrap();
        assert_eq!(test.exe_name, "EAC_LaunchGeneralsOnline_Test.exe");
        assert!(test.easy_anticheat);
        // Offline the test client starts its plain executable.
        let offline = plan_launch(&make(true, true)).unwrap();
        assert_eq!(offline.exe_name, "Test2.exe");
        assert!(!offline.easy_anticheat);
        // The live client keeps its own launcher.
        assert_eq!(plan_launch(&make(false, false)).unwrap().exe_name, EAC_EXE);
    }

    #[test]
    fn live_without_an_eac_launcher_starts_the_plain_exe() {
        let clients = clients_from(r#"{"clients":{"live":{"eac_launcher":null}}}"#);
        let dir = game_folder(&[LIVE_EXE, EAC_EXE]);
        let s = settings("easyanticheat");
        let plan = plan_launch(&LaunchInputs {
            game_dir: dir.path(),
            clients: &clients,
            incoming_args: &[],
            options: opts(),
            use_test_client: false,
            settings: Some(&s),
            offline: false,
            pending_restart: Some("Easy Anti-Cheat".into()),
        })
        .unwrap();
        assert_eq!(plan.exe_name, LIVE_EXE);
        assert!(
            !plan.easy_anticheat,
            "no launcher, so no restart gate either"
        );
    }

    #[test]
    fn invalid_client_names_are_rejected() {
        let s = settings("easyanticheat");
        let dir = game_folder(&[LIVE_EXE, TEST_EXE, EAC_EXE]);
        let plan = |clients: &ClientsConfig, use_test_client| {
            plan_launch(&LaunchInputs {
                game_dir: dir.path(),
                clients,
                incoming_args: &[],
                options: opts(),
                use_test_client,
                settings: Some(&s),
                offline: false,
                pending_restart: None,
            })
        };
        let bad_eac = clients_from(r#"{"clients":{"live":{"eac_launcher":"..\\x.exe"}}}"#);
        assert!(matches!(
            plan(&bad_eac, false),
            Err(LaunchError::InvalidClientExe(n)) if n == "..\\x.exe"
        ));
        let bad_live =
            clients_from(r#"{"clients":{"live":{"exe":"C:\\x.exe","eac_launcher":null}}}"#);
        assert!(matches!(
            plan(&bad_live, false),
            Err(LaunchError::InvalidClientExe(_))
        ));
        // An invalid test exe means there is no test client: the live client runs.
        let bad_test = clients_from(r#"{"clients":{"test":{"exe":"sub/x.exe"}}}"#);
        assert!(!has_test_client(dir.path(), &bad_test));
        assert_eq!(plan(&bad_test, true).unwrap().exe_name, EAC_EXE);
    }

    #[test]
    fn the_eac_launcher_is_checked_before_play_with_the_conditions_of_the_launch() {
        let easy = settings("easyanticheat");
        let builtin = settings("goanticheat");
        let missing = game_folder(&[LIVE_EXE]);
        let found = |dir: &tempfile::TempDir, use_test, settings| {
            eac_launcher_file(dir.path(), &DEFAULTS, use_test, settings)
        };
        // Easy Anti-Cheat on, the launcher not in the folder: the file the launch would fail on.
        assert_eq!(
            found(&missing, false, Some(&easy)),
            Some(EacLauncherFile {
                name: EAC_EXE.to_owned(),
                present: false
            })
        );
        let present = game_folder(&[LIVE_EXE, EAC_EXE]);
        assert!(found(&present, false, Some(&easy)).unwrap().present);
        // Not needed: the built-in provider, no settings.json, or a client without a launcher.
        assert_eq!(found(&missing, false, Some(&builtin)), None);
        assert_eq!(found(&missing, false, None), None);
        let both = game_folder(&[LIVE_EXE, TEST_EXE]);
        assert_eq!(
            found(&both, true, Some(&easy)),
            None,
            "the test client has no launcher"
        );
        let invalid = clients_from(r#"{"clients":{"live":{"eac_launcher":"..\\x.exe"}}}"#);
        assert_eq!(
            eac_launcher_file(missing.path(), &invalid, false, Some(&easy)),
            None
        );
    }

    #[test]
    fn missing_executable_is_reported() {
        let dir = game_folder(&["Generals.exe"]);
        let err = plan_launch(&LaunchInputs {
            game_dir: dir.path(),
            clients: &DEFAULTS,
            incoming_args: &[],
            options: opts(),
            use_test_client: false,
            settings: None,
            offline: false,
            pending_restart: None,
        })
        .unwrap_err();
        assert!(matches!(&err, LaunchError::ExecutableMissing(n) if n == LIVE_EXE));
        assert!(err.to_string().contains(LIVE_EXE));
    }

    struct FakeTable(Arc<Mutex<Vec<&'static str>>>);

    impl ProcessTable for FakeTable {
        fn processes(&self) -> io::Result<Vec<GameProcess>> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .iter()
                .enumerate()
                .map(|(i, n)| GameProcess {
                    name: (*n).into(),
                    pid: 100 + i as u32,
                })
                .collect())
        }
    }

    struct FailingTable;
    impl ProcessTable for FailingTable {
        fn processes(&self) -> io::Result<Vec<GameProcess>> {
            Err(io::Error::other("denied"))
        }
    }

    struct FakeChild(Arc<AtomicBool>);
    impl GameChild for FakeChild {
        fn has_exited(&mut self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    struct FakeSpawner {
        exited: Arc<AtomicBool>,
        spawned: RefCell<Vec<LaunchPlan>>,
        fail: bool,
    }
    impl Spawner for FakeSpawner {
        fn spawn(&self, plan: &LaunchPlan) -> io::Result<Box<dyn GameChild>> {
            if self.fail {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "no"));
            }
            self.spawned.borrow_mut().push(plan.clone());
            Ok(Box::new(FakeChild(self.exited.clone())))
        }
    }

    fn sample_plan() -> LaunchPlan {
        LaunchPlan {
            exe_name: LIVE_EXE.into(),
            exe_path: PathBuf::from("C:\\x\\a.exe"),
            working_dir: PathBuf::from("C:\\x"),
            args: vec![],
            easy_anticheat: false,
            offline: false,
            windowed: false,
        }
    }

    #[test]
    fn table_helpers_describe_and_swallow_errors() {
        let table = FakeTable(Arc::new(Mutex::new(vec![
            "explorer",
            "GeneralsOnlineZH_60",
            "EAC_LaunchGeneralsOnline",
        ])));
        assert!(is_game_running(&table));
        assert_eq!(
            describe_running_processes(&table),
            "GeneralsOnlineZH_60 (101), EAC_LaunchGeneralsOnline (102)"
        );
        assert!(!is_game_running(&FailingTable));
        assert_eq!(describe_running_processes(&FailingTable), "unavailable");
        let idle = FakeTable(Arc::new(Mutex::new(vec!["explorer"])));
        assert!(!is_game_running(&idle));
        assert_eq!(describe_running_processes(&idle), "");
    }

    #[test]
    fn the_open_state_warning_is_logged_once_after_ten_seconds() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut watch = OpenStateWatch::default();
        // Nothing before the game runs.
        assert!(!watch.tick(false, at(30)));
        watch.state_changed(true, at(0));
        assert!(!watch.tick(true, at(1)));
        assert!(!watch.tick(true, at(9)));
        // "Less than 10 s" does not log; 10 s does, once.
        assert!(watch.tick(true, at(10)));
        assert!(!watch.tick(true, at(11)));
        assert!(!watch.tick(true, at(60)));
        // A new running state starts the clock again.
        watch.state_changed(false, at(61));
        assert!(!watch.tick(false, at(100)));
        watch.state_changed(true, at(100));
        assert!(!watch.tick(true, at(109)));
        assert!(watch.tick(true, at(110)));
        // The game ended before the tick: no warning.
        watch.state_changed(true, at(200));
        assert!(!watch.tick(false, at(220)));
    }

    #[test]
    fn the_open_state_warning_has_the_csharp_text() {
        assert_eq!(
            open_state_warning("GeneralsOnlineZH_60 (101)"),
            "Game-open state persisted for more than 10 seconds: GeneralsOnlineZH_60 (101)"
        );
    }

    #[test]
    fn session_ends_only_after_three_quiet_polls() {
        let processes = Arc::new(Mutex::new(vec!["GeneralsOnlineZH_60"]));
        let table = FakeTable(processes.clone());
        let exited = Arc::new(AtomicBool::new(false));
        let spawner = FakeSpawner {
            exited: exited.clone(),
            spawned: RefCell::default(),
            fail: false,
        };
        let mut tracker = SessionTracker::default();
        launch(&sample_plan(), &spawner, &mut tracker).unwrap();
        assert_eq!(spawner.spawned.borrow().len(), 1);
        assert!(tracker.has_session());

        assert!(
            tracker.poll(&table),
            "running while the started process lives"
        );
        // The EAC launcher exits but the game process lives on: still running, counter resets.
        exited.store(true, Ordering::SeqCst);
        for _ in 0..5 {
            assert!(tracker.poll(&table));
        }
        assert!(tracker.has_session());
        // The game exits: two quiet polls are not enough.
        processes.lock().unwrap().clear();
        assert!(tracker.poll(&table));
        assert!(tracker.poll(&table));
        // A game process reappearing (hand-off) resets the counter.
        processes.lock().unwrap().push("GeneralsOnlineZH_60");
        assert!(tracker.poll(&table));
        processes.lock().unwrap().clear();
        assert!(tracker.poll(&table));
        assert!(tracker.poll(&table));
        assert!(!tracker.poll(&table), "third quiet poll ends the session");
        assert!(!tracker.has_session());
        assert!(!tracker.poll(&table));
    }

    #[test]
    fn externally_started_game_counts_as_running_without_a_session() {
        let processes = Arc::new(Mutex::new(vec!["GeneralsOnlineZH_60"]));
        let table = FakeTable(processes.clone());
        let mut tracker = SessionTracker::default();
        assert!(tracker.poll(&table));
        processes.lock().unwrap().clear();
        assert!(!tracker.poll(&table), "no session, so no quiet-poll grace");
    }

    #[test]
    fn failed_spawn_is_reported_and_leaves_no_session() {
        let spawner = FakeSpawner {
            exited: Arc::default(),
            spawned: RefCell::default(),
            fail: true,
        };
        let mut tracker = SessionTracker::default();
        let err = launch(&sample_plan(), &spawner, &mut tracker).unwrap_err();
        assert!(matches!(err, LaunchError::Spawn(_)));
        assert!(!tracker.has_session());
    }

    /// A v2 install below a temp root: the client folder of the built-in profile of `builtin`
    /// holds both v2 exes of `game`; the retail folder is separate.
    struct V2Fixture {
        _root: tempfile::TempDir,
        paths: AppPaths,
        client: ClientFolders,
        profile_file: PathBuf,
        retail: PathBuf,
    }

    fn v2_fixture(builtin: crate::profiles::Builtin, game: crate::detect::Game) -> V2Fixture {
        let root = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(root.path());
        let client = ClientFolders::new(&paths, builtin.channel(), game.into()).unwrap();
        let current = client.current();
        std::fs::create_dir_all(&current).unwrap();
        let name = V2Game::from(game).machine_name();
        for exe in [
            format!("genonline_{name}.exe"),
            format!("genonline_{name}_protected.exe"),
        ] {
            std::fs::write(current.join(exe), "inert test fixture").unwrap();
        }
        let profile_file =
            crate::profiles::profile_path(&paths.profiles(), &builtin.id(game)).unwrap();
        let retail = root.path().join("Zero Hour");
        std::fs::create_dir_all(&retail).unwrap();
        V2Fixture {
            _root: root,
            paths,
            client,
            profile_file,
            retail,
        }
    }

    fn v2_inputs<'a>(
        fx: &'a V2Fixture,
        anticheat: &'a str,
        args: &'a [OsString],
        offline: bool,
    ) -> V2LaunchInputs<'a> {
        V2LaunchInputs {
            client: &fx.client,
            profile_file: &fx.profile_file,
            retail_dir: &fx.retail,
            anticheat,
            incoming_args: args,
            options: opts(),
            offline,
            pending_restart: None,
        }
    }

    fn count(args: &[OsString], flag: &str) -> usize {
        args.iter().filter(|a| eq_ci(a, flag)).count()
    }

    #[test]
    fn v2_eac_online_starts_the_protected_exe_from_the_test_client_folder() {
        use crate::{detect::Game, profiles::Builtin};
        let fx = v2_fixture(Builtin::Test, Game::ZeroHour);
        let plan = plan_launch_v2(&v2_inputs(&fx, "genonline_eos", &[], false)).unwrap();
        let folder = fx.paths.client_folders().join("test").join("zerohour");
        assert_eq!(plan.exe_name, "genonline_zerohour_protected.exe");
        assert_eq!(
            plan.exe_path,
            folder.join("genonline_zerohour_protected.exe")
        );
        assert!(plan.easy_anticheat);
        assert!(!plan.offline);
    }

    #[test]
    fn v2_offline_or_built_in_anticheat_starts_the_plain_exe() {
        use crate::{detect::Game, profiles::Builtin};
        let fx = v2_fixture(Builtin::Official, Game::ZeroHour);
        let plain = fx.client.current().join("genonline_zerohour.exe");
        for (anticheat, offline) in [
            ("genonline_anticheat", false),
            ("genonline_anticheat", true),
            ("genonline_eos", true),
        ] {
            let plan = plan_launch_v2(&v2_inputs(&fx, anticheat, &[], offline)).unwrap();
            assert_eq!(
                plan.exe_name, "genonline_zerohour.exe",
                "{anticheat} {offline}"
            );
            assert_eq!(plan.exe_path, plain);
            assert!(!plan.easy_anticheat);
            assert_eq!(plan.offline, offline);
            assert!(!plan.windowed);
        }
    }

    #[test]
    fn v2_args_pass_the_retail_folder_and_the_profile_once_with_the_resolution() {
        use crate::{detect::Game, profiles::Builtin};
        let fx = v2_fixture(Builtin::Official, Game::ZeroHour);
        let incoming = os(&["-foo"]);
        let plan = plan_launch_v2(&v2_inputs(&fx, "genonline_eos", &incoming, false)).unwrap();
        let expected: Vec<OsString> = vec![
            "-foo".into(),
            "-setCwd".into(),
            fx.retail.clone().into_os_string(),
            "-packs".into(),
            fx.profile_file.clone().into_os_string(),
            "-xres".into(),
            "1920".into(),
            "-yres".into(),
            "1080".into(),
        ];
        assert_eq!(plan.args, expected);
        assert!(fx.profile_file.is_absolute());
        assert!(!plan.args.iter().any(|a| eq_ci(a, "-launcher-token")));
    }

    #[test]
    fn v2_incoming_set_cwd_or_packs_are_not_duplicated_and_windowed_is_kept() {
        use crate::{detect::Game, profiles::Builtin};
        let fx = v2_fixture(Builtin::Official, Game::ZeroHour);
        let incoming = os(&["-SETCWD", r"D:\Other", "-packs", r"D:\p.json", "-win"]);
        let mut inputs = v2_inputs(&fx, "genonline_anticheat", &incoming, false);
        inputs.options.windowed = true;
        let plan = plan_launch_v2(&inputs).unwrap();
        assert_eq!(count(&plan.args, "-setCwd"), 1);
        assert_eq!(count(&plan.args, "-packs"), 1);
        assert_eq!(count(&plan.args, "-win"), 1);
        assert_eq!(plan.args[..5], incoming[..]);
        assert!(plan.windowed);
    }

    #[test]
    fn v2_working_dir_is_the_retail_folder_for_both_clients() {
        use crate::{detect::Game, profiles::Builtin};
        let fx = v2_fixture(Builtin::Test, Game::ZeroHour);
        for anticheat in ["genonline_anticheat", "genonline_eos"] {
            let plan = plan_launch_v2(&v2_inputs(&fx, anticheat, &[], false)).unwrap();
            assert_eq!(plan.working_dir, fx.retail, "{anticheat}");
            assert_eq!(plan.exe_path.parent(), Some(fx.client.current().as_path()));
        }
    }

    #[test]
    fn v2_generals_starts_the_generals_client() {
        use crate::{detect::Game, profiles::Builtin};
        let fx = v2_fixture(Builtin::Official, Game::Generals);
        let folder = fx.paths.client_folders().join("live").join("generals");
        let eac = plan_launch_v2(&v2_inputs(&fx, "genonline_eos", &[], false)).unwrap();
        assert_eq!(
            eac.exe_path,
            folder.join("genonline_generals_protected.exe")
        );
        let plain = plan_launch_v2(&v2_inputs(&fx, "genonline_anticheat", &[], false)).unwrap();
        assert_eq!(plain.exe_path, folder.join("genonline_generals.exe"));
    }

    #[test]
    fn v2_missing_client_and_pending_restart_are_reported() {
        use crate::{detect::Game, profiles::Builtin};
        let fx = v2_fixture(Builtin::Official, Game::ZeroHour);
        let mut inputs = v2_inputs(&fx, "genonline_eos", &[], false);
        inputs.pending_restart = Some("Easy Anti-Cheat".into());
        assert!(matches!(
            plan_launch_v2(&inputs),
            Err(LaunchError::RestartRequired(_))
        ));
        inputs.offline = true;
        assert!(plan_launch_v2(&inputs).is_ok());
        std::fs::remove_file(fx.client.current().join("genonline_zerohour.exe")).unwrap();
        assert!(matches!(
            plan_launch_v2(&inputs),
            Err(LaunchError::ExecutableMissing(name)) if name == "genonline_zerohour.exe"
        ));
    }

    #[test]
    fn a_v2_client_of_the_game_runs_from_any_channel_folder() {
        use crate::{detect::Game, profiles::Builtin};
        let fx = v2_fixture(Builtin::Test, Game::ZeroHour);
        let image = |path: PathBuf| RunningImage {
            pid: 1,
            file_name: path.file_name().unwrap().to_string_lossy().into_owned(),
            path: Some(path),
        };
        let test_client = image(fx.client.current().join("genonline_zerohour.exe"));
        let generals = image(
            fx.paths
                .client_folders()
                .join("test")
                .join("generals")
                .join("genonline_generals.exe"),
        );
        let retail = image(fx.retail.join("generals.exe"));
        assert!(v2_client_running(
            &[retail.clone(), test_client],
            &fx.paths,
            V2Game::ZeroHour
        ));
        assert!(!v2_client_running(
            &[retail.clone(), generals],
            &fx.paths,
            V2Game::ZeroHour
        ));
        assert!(!v2_client_running(&[retail], &fx.paths, V2Game::ZeroHour));
        // No client folder at all: nothing of the game runs from it.
        let empty = AppPaths::with_data_dir(fx.retail.as_path());
        assert!(!v2_client_running(&[], &empty, V2Game::ZeroHour));
    }

    /// The legacy plan is unchanged by v2 (S3): a legacy install still starts its own
    /// `GeneralsOnlineZH_60.exe` from the game folder.
    #[test]
    fn legacy_plan_still_starts_the_legacy_client_from_the_game_folder() {
        let dir = game_folder(&["GeneralsOnlineZH_60.exe", "EAC_LaunchGeneralsOnline.exe"]);
        let incoming = os(&["-foo"]);
        let plan = plan_launch(&LaunchInputs {
            game_dir: dir.path(),
            clients: &DEFAULTS,
            incoming_args: &incoming,
            options: opts(),
            use_test_client: false,
            settings: Some(&settings("goanticheat")),
            offline: false,
            pending_restart: None,
        })
        .unwrap();
        let name = installed_name(dir.path(), LIVE_EXE);
        assert_eq!(name, "GeneralsOnlineZH_60.exe");
        assert_eq!(plan.exe_name, name);
        assert_eq!(plan.exe_path, dir.path().join(&name));
        assert_eq!(plan.working_dir, dir.path());
        assert_eq!(plan.args, os(&["-foo", "-xres", "1920", "-yres", "1080"]));
        assert!(!plan.easy_anticheat);
    }

    #[cfg(windows)]
    #[test]
    fn system_table_lists_this_test_process() {
        let me = std::process::id();
        let all = SystemProcessTable.processes().unwrap();
        assert!(all.iter().any(|p| p.pid == me));
    }
}
