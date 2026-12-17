use super::invalid;
use crate::{
    platform::unelevated,
    settings::config::{GameRuntime, UpdaterSettings},
    updater::{
        UpdateError,
        apply::{self, EacInstaller},
        runtime::{RuntimeRunner, SystemRuntimeRunner},
    },
};
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
};

/// What the helper needs from the machine, faked in tests.
pub trait HelperSystem {
    /// Waits until the launcher that started the helper has exited.
    fn wait_for_exit(&self, pid: u32);
    fn current_exe(&self) -> Option<PathBuf>;
    fn game_running(&self) -> bool;
    fn eac(&self) -> &dyn EacInstaller;
    fn runtime_runner(&self) -> &dyn RuntimeRunner;
    /// The pin the staged redistributable is checked against, from the embedded configuration that tests replace.
    fn game_runtime(&self) -> Result<GameRuntime, UpdateError> {
        UpdaterSettings::load_validated()
            .map(|settings| settings.game_runtime.for_this_system())
            .map_err(|error| invalid(error.to_string()))
    }
    /// Starts the launcher again (`TryRestartLauncher`).
    fn relaunch(&self, executable: &Path, data_dir: Option<&Path>) -> io::Result<()>;
    /// The last resort when the launcher cannot be relaunched to show a failure.
    fn show_error(&self, message: &str);
    /// Removes the per-machine installs this launcher replaces (`legacy::retire_machine_installs`).
    fn retire_legacy_installs(&self);
    /// The installed Easy Anti-Cheat service setup under Program Files, which only administrators can change, when present.
    fn eac_service_setup(&self) -> Option<PathBuf> {
        crate::anticheat::eac::EacLocations::service_setup()
    }
    /// Checks the opened setup's Authenticode signature (`EasyAntiCheat Oy`) before it runs elevated, and the installed service's (`Epic Games Inc.`).
    fn verify_eac_setup(&self, setup: &std::fs::File, path: &Path) -> Result<(), String> {
        crate::anticheat::eac::verify_setup_signature(setup, path)
    }
    /// `--serve-jobs`: the connected process must run the same bytes as the helper's own exe.
    fn is_launcher_image(&self, image: &Path) -> bool {
        self.current_exe()
            .is_some_and(|own| crate::updater::jobpipe::same_contents(&own, image))
    }
    /// The machine's install records the folder access jobs read (`HKLM` only).
    fn machine_records(&self) -> &dyn crate::game::detect::Sources {
        &crate::game::detect::MachineRecords
    }
    /// Reads and changes game folder access (`acl`).
    fn folder_access(&self) -> &dyn crate::game::folder_access::FolderAccess {
        &crate::game::folder_access::SystemFolderAccess
    }
    /// The Windows Firewall rules of the firewall job (`platform::firewall`).
    fn firewall(&self) -> &dyn crate::platform::firewall::Firewall {
        &crate::platform::firewall::Netsh
    }
    /// The machine-wide compatibility settings the folder access jobs clean (`compat_flags`).
    fn compat_store(&self) -> &dyn crate::game::compat_flags::Store {
        &crate::game::compat_flags::SystemStore::LOCAL_MACHINE
    }
    /// `--serve-jobs`: how long to wait for setup to connect, and for each message.
    fn serve_timeouts(&self) -> (std::time::Duration, std::time::Duration) {
        (
            crate::updater::jobpipe::CONNECT_TIMEOUT,
            crate::updater::jobpipe::IDLE_TIMEOUT,
        )
    }
}

pub struct SystemHelper {
    eac: apply::SystemEacInstaller,
    runtime: SystemRuntimeRunner,
}

impl SystemHelper {
    pub fn new() -> Self {
        Self {
            eac: apply::SystemEacInstaller,
            runtime: SystemRuntimeRunner,
        }
    }
}

impl Default for SystemHelper {
    fn default() -> Self {
        Self::new()
    }
}

impl HelperSystem for SystemHelper {
    fn wait_for_exit(&self, pid: u32) {
        wait_for_process_exit(pid);
    }

    fn current_exe(&self) -> Option<PathBuf> {
        std::env::current_exe().ok()
    }

    fn game_running(&self) -> bool {
        crate::game::launch::is_game_running(&crate::game::launch::SystemProcessTable)
    }

    fn eac(&self) -> &dyn EacInstaller {
        &self.eac
    }

    fn runtime_runner(&self) -> &dyn RuntimeRunner {
        &self.runtime
    }

    fn relaunch(&self, executable: &Path, data_dir: Option<&Path>) -> io::Result<()> {
        // The helper is elevated: the launcher must not inherit that token (nor, with an
        // over-the-shoulder administrator, that account), so it starts as the shell user.
        let request = relaunch_request(executable, data_dir);
        unelevated::launch_unelevated(&unelevated::SystemPlatform, &request).map(drop)
    }

    fn show_error(&self, message: &str) {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("Generals Online update")
            .set_description(format!("The update could not be completed\n\n{message}"))
            .show();
    }

    fn retire_legacy_installs(&self) {
        crate::game::legacy::retire_machine_installs();
    }
}

/// "Update and play" needs no argument, because that intent travels in `last-update-result.json`.
fn relaunch_request(executable: &Path, data_dir: Option<&Path>) -> unelevated::Request {
    let mut args: Vec<OsString> = Vec::new();
    if let Some(dir) = data_dir {
        args.extend(["--data-dir".into(), dir.into()]);
    }
    unelevated::Request {
        program: executable.to_path_buf(),
        args,
        working_dir: executable.parent().map(Path::to_path_buf),
    }
}

/// `WaitForProcessExitAsync`: a process that cannot be opened has already exited.
#[cfg(windows)]
fn wait_for_process_exit(pid: u32) {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    // SAFETY: the handle is checked for null and closed exactly once.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return;
        }
        WaitForSingleObject(handle, INFINITE);
        CloseHandle(handle);
    }
}

#[cfg(not(windows))]
fn wait_for_process_exit(_pid: u32) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_relaunch_request_keeps_the_sandbox_and_the_launcher_folder() {
        let exe = Path::new(r"C:\Launcher\genonline_launcher.exe");
        let plain = relaunch_request(exe, None);
        assert!(plain.args.is_empty());
        assert_eq!(
            plain.working_dir.as_deref(),
            Some(Path::new(r"C:\Launcher"))
        );
        let sandbox = relaunch_request(exe, Some(Path::new(r"C:\Temp\sandbox")));
        assert_eq!(sandbox.program, exe);
        assert_eq!(sandbox.args, os(&["--data-dir", r"C:\Temp\sandbox"]));
    }
}
