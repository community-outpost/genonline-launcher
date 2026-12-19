use super::{
    EAC_DIR, EAC_SETUP, HelperSystem, Job, command::apply_jobs_arguments, execute,
    jobs::write_jobs, parse,
};
use crate::{
    game::paths::installed_exe_name,
    platform::registry::{Hive, View},
    settings::config::GameRuntime,
    updater::{
        UpdateError,
        apply::EacInstaller,
        runtime::{
            RuntimeRunner, {self as vc},
        },
        testkit::fake_runtime_pin,
    },
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub(super) const RUNTIME_BYTES: &[u8] = b"fake VC runtime installer for the job list";

#[derive(Default)]
pub(super) struct Calls(Mutex<Vec<String>>);

impl Calls {
    pub(super) fn push(&self, call: String) {
        self.0.lock().unwrap().push(call);
    }
    pub(super) fn list(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

/// Records every runtime, Easy Anti-Cheat and legacy call in one ordered list and runs nothing.
#[derive(Default)]
pub(super) struct JobSystem {
    pub(super) exe: Option<PathBuf>,
    pub(super) runtime_code: i32,
    pub(super) eac_code: i32,
    pub(super) game_running: bool,
    pub(super) service_setup: Option<PathBuf>,
    /// Check the Easy Anti-Cheat setup's signature for real (otherwise it counts as signed).
    pub(super) real_verify: bool,
    /// `--serve-jobs`: the connected launcher's exe is not the helper's original.
    pub(super) foreign_image: bool,
    /// `--serve-jobs`: the image check waits for this signal (to act between connect and the
    /// first message).
    pub(super) gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    /// `--serve-jobs`: connect and idle timeouts (20 s each by default).
    pub(super) timeouts: Option<(std::time::Duration, std::time::Duration)>,
    pub(super) calls: Arc<Calls>,
    pub(super) runner: JobRunner,
    pub(super) eac: JobEac,
    /// The machine's install records (`HKLM` and `HKCU` values), never the real registry.
    pub(super) records: JobRecords,
    /// Folder access: never the real ACLs, and grants are recorded in `calls`.
    pub(super) access: JobAccess,
    /// The machine-wide compatibility settings: never the real registry.
    pub(super) compat: JobCompat,
    /// Windows Firewall: never the real rules, and each rule set is recorded.
    pub(super) firewall: JobFirewall,
}

#[derive(Default)]
pub(super) struct JobFirewall {
    pub(super) rules: Mutex<Vec<crate::platform::firewall::Rule>>,
    pub(super) fail: bool,
}

impl crate::platform::firewall::Firewall for JobFirewall {
    fn has_rule(&self, name: &str) -> bool {
        self.rules
            .lock()
            .unwrap()
            .iter()
            .any(|rule| rule.name == name)
    }
    fn replace(&self, rule: &crate::platform::firewall::Rule) -> io::Result<()> {
        if self.fail {
            return Err(io::Error::other("netsh failed"));
        }
        let mut rules = self.rules.lock().unwrap();
        rules.retain(|known| known.name != rule.name);
        rules.push(rule.clone());
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct JobCompat {
    pub(super) entries: Mutex<Vec<(String, String)>>,
    pub(super) fail: bool,
}

impl crate::game::compat_flags::Store for JobCompat {
    fn values(&self) -> io::Result<Vec<(String, String)>> {
        if self.fail {
            return Err(io::Error::other("denied"));
        }
        Ok(self.entries.lock().unwrap().clone())
    }
    fn set(&self, name: &str, data: &str) -> io::Result<()> {
        for entry in self
            .entries
            .lock()
            .unwrap()
            .iter_mut()
            .filter(|e| e.0 == name)
        {
            entry.1 = data.into();
        }
        Ok(())
    }
    fn delete(&self, name: &str) -> io::Result<()> {
        self.entries.lock().unwrap().retain(|e| e.0 != name);
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct JobRecords(std::collections::HashMap<(Hive, View, String, String), String>);

impl JobRecords {
    pub(super) fn set(&mut self, hive: Hive, view: View, key: &str, value: &str, data: &Path) {
        self.0.insert(
            (hive, view, key.to_lowercase(), value.to_lowercase()),
            data.to_string_lossy().into_owned(),
        );
    }
}

impl crate::game::detect::Sources for JobRecords {
    fn base_dir(&self) -> Option<PathBuf> {
        None
    }
    fn current_dir(&self) -> Option<PathBuf> {
        None
    }
    fn saved_install_path(&self) -> Option<String> {
        None
    }
    fn registry_string(&self, hive: Hive, view: View, key: &str, value: &str) -> Option<String> {
        self.0
            .get(&(hive, view, key.to_lowercase(), value.to_lowercase()))
            .cloned()
    }
    fn program_files_x86(&self) -> Option<PathBuf> {
        None
    }
}

#[derive(Default)]
pub(super) struct JobAccess {
    pub(super) writable: Vec<PathBuf>,
    pub(super) windows: Option<PathBuf>,
    pub(super) calls: Arc<Calls>,
}

impl crate::game::folder_access::FolderAccess for JobAccess {
    fn users_can_write(&self, folder: &Path) -> io::Result<bool> {
        Ok(self.writable.iter().any(|w| w == folder))
    }
    fn admin_owned(&self, _folder: &Path) -> io::Result<bool> {
        Ok(true)
    }
    fn grant_users_modify(&self, folder: &Path) -> io::Result<()> {
        self.calls.push(format!("grant {}", folder.display()));
        Ok(())
    }
    fn windows_dir(&self) -> Option<PathBuf> {
        self.windows.clone()
    }
}

#[derive(Default)]
pub(super) struct JobRunner {
    pub(super) code: i32,
    pub(super) calls: Arc<Calls>,
}

impl RuntimeRunner for JobRunner {
    fn run(&self, _installer: &Path, args: &[&str], _working_dir: &Path) -> io::Result<i32> {
        self.calls.push(format!("runtime {}", args.join(" ")));
        Ok(self.code)
    }
}

#[derive(Default)]
pub(super) struct JobEac {
    pub(super) code: i32,
    pub(super) calls: Arc<Calls>,
}

impl EacInstaller for JobEac {
    /// The jobs verify through `HelperSystem::verify_eac_setup` (faked by the job fakes).
    fn verify(&self, _setup: &std::fs::File, _path: &Path) -> Result<(), String> {
        Ok(())
    }

    fn install(&self, setup: &Path, product_id: &str, _working_dir: &Path) -> io::Result<i32> {
        // While the setup runs, nobody may change or replace it.
        if std::fs::OpenOptions::new().write(true).open(setup).is_ok() {
            self.calls.push("setup writable while running".into());
        }
        self.calls
            .push(format!("eac {} {product_id}", setup.display()));
        Ok(self.code)
    }
}

impl JobSystem {
    pub(super) fn new(staging: &Path) -> Self {
        Self {
            exe: Some(staging.join("helper").join(installed_exe_name())),
            ..Self::default()
        }
        .wired()
    }

    pub(super) fn wired(mut self) -> Self {
        self.runner = JobRunner {
            code: self.runtime_code,
            calls: self.calls.clone(),
        };
        self.eac = JobEac {
            code: self.eac_code,
            calls: self.calls.clone(),
        };
        self.access.calls = self.calls.clone();
        self
    }
}

impl HelperSystem for JobSystem {
    fn wait_for_exit(&self, pid: u32) {
        self.calls.push(format!("wait {pid}"));
    }
    fn current_exe(&self) -> Option<PathBuf> {
        self.exe.clone()
    }
    fn game_running(&self) -> bool {
        self.game_running
    }
    fn eac(&self) -> &dyn EacInstaller {
        &self.eac
    }
    fn runtime_runner(&self) -> &dyn RuntimeRunner {
        &self.runner
    }
    fn game_runtime(&self) -> Result<GameRuntime, UpdateError> {
        Ok(fake_runtime_pin(RUNTIME_BYTES))
    }
    fn eac_service_setup(&self) -> Option<PathBuf> {
        self.service_setup.clone()
    }
    fn verify_eac_setup(&self, setup: &std::fs::File, path: &Path) -> Result<(), String> {
        if self.real_verify {
            crate::anticheat::eac::verify_setup_signature(setup, path)
        } else {
            Ok(())
        }
    }
    fn relaunch(&self, executable: &Path, _data_dir: Option<&Path>) -> io::Result<()> {
        self.calls
            .push(format!("relaunch {}", executable.display()));
        Ok(())
    }
    fn show_error(&self, message: &str) {
        panic!("unexpected error dialog: {message}");
    }
    fn retire_legacy_installs(&self) {
        self.calls.push("retire".into());
    }
    fn is_launcher_image(&self, _image: &Path) -> bool {
        if let Some(gate) = self.gate.lock().unwrap().take() {
            let _ = gate.recv();
        }
        !self.foreign_image
    }
    fn machine_records(&self) -> &dyn crate::game::detect::Sources {
        &self.records
    }
    fn folder_access(&self) -> &dyn crate::game::folder_access::FolderAccess {
        &self.access
    }
    fn compat_store(&self) -> &dyn crate::game::compat_flags::Store {
        &self.compat
    }
    fn firewall(&self) -> &dyn crate::platform::firewall::Firewall {
        &self.firewall
    }
    fn serve_timeouts(&self) -> (std::time::Duration, std::time::Duration) {
        self.timeouts.unwrap_or((
            std::time::Duration::from_secs(20),
            std::time::Duration::from_secs(20),
        ))
    }
}

pub(super) fn job_staging(dir: &Path, jobs: &[Job]) -> PathBuf {
    let staging = dir.join("Updates").join("setup-test");
    std::fs::create_dir_all(staging.join("helper")).unwrap();
    std::fs::write(staging.join("helper").join(installed_exe_name()), "exe").unwrap();
    let runtime = vc::staged_path(&staging, "VC_redist.x86.exe");
    std::fs::create_dir_all(runtime.parent().unwrap()).unwrap();
    std::fs::write(runtime, RUNTIME_BYTES).unwrap();
    std::fs::create_dir_all(staging.join(EAC_DIR)).unwrap();
    std::fs::write(staging.join(EAC_DIR).join(EAC_SETUP), "eac setup").unwrap();
    write_jobs(&staging, jobs).unwrap();
    staging
}

pub(super) fn run_jobs(staging: &Path, data_dir: Option<&Path>, system: &JobSystem) -> i32 {
    let args = apply_jobs_arguments(staging, data_dir);
    execute(parse(&args).unwrap(), system)
}
