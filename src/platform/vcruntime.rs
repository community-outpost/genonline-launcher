//! The Microsoft Visual C++ x86 runtime Zero Hour needs.
//!
//! The installer never elevates, so the launcher owns the runtime.
//! This module detects what is installed and maps the redistributable's exit codes, and
//! `updater::runtime` downloads, verifies and runs it through the elevated helper.
//!
//! Detection reads the DLLs the 32-bit game loads: its own folder first, then the 32-bit system
//! folder. The lowest file version must reach the configured minimum. A newer runtime is never replaced.
//! The registry key `HKLM\SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\X86` in the 32-bit and the
//! 64-bit view only adds the version the registry claims, because other software can overwrite the
//! DLLs and leave the registry untouched.

use crate::platform::{
    client_runtime::ClientRuntime,
    profile::{self, Profile},
    registry::{self, Hive, View},
};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    path::{Path, PathBuf},
};

/// The key below `HKLM`, where the redistributable writes `X86` (registry keys are case-insensitive).
pub const RUNTIME_KEY: &str = r"SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\X86";

/// Component name stored in the pending-restart marker and shown in the restart notice.
pub const COMPONENT: &str = "Visual C++ runtime";

/// `major.minor.build` as the registry stores it (`Major`, `Minor`, `Bld`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RuntimeVersion {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
}

impl RuntimeVersion {
    pub const fn new(major: u32, minor: u32, build: u32) -> Self {
        Self {
            major,
            minor,
            build,
        }
    }

    /// `14.51.36247`, also accepting a fourth component (`14.51.36247.0`) and a leading `v`.
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        let value = value.strip_prefix(['v', 'V']).unwrap_or(value);
        let mut parts = value.split('.');
        let mut next = || parts.next()?.parse::<u32>().ok();
        let (major, minor, build) = (next()?, next()?, next()?);
        // An optional revision may follow, and nothing may come after it.
        let rest: Vec<&str> = parts.collect();
        if rest.len() > 1 || rest.first().is_some_and(|r| r.parse::<u32>().is_err()) {
            return None;
        }
        Some(Self::new(major, minor, build))
    }
}

impl fmt::Display for RuntimeVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.build)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeStatus {
    /// Installed at or above the minimum.
    Present {
        version: RuntimeVersion,
    },
    /// Installed below the minimum.
    Outdated {
        version: RuntimeVersion,
    },
    Missing,
}

/// The runtime DLLs the game cannot start without.
const REQUIRED_FILES: [&str; 2] = ["msvcp140.dll", "vcruntime140.dll"];
/// Newer parts of the runtime, checked only where a copy exists.
const OPTIONAL_FILES: [&str; 2] = ["msvcp140_1.dll", "msvcp140_atomic_wait.dll"];

/// One runtime DLL as the loader would pick it for the game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeFile {
    pub name: &'static str,
    /// `None`: the file is missing or has no readable version.
    pub version: Option<RuntimeVersion>,
    /// The copy in the game folder, which the loader takes before the system folder.
    pub app_local: bool,
}

/// The runtime as the files and the registry show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeReading {
    /// Decided by the files alone.
    pub status: RuntimeStatus,
    pub files: Vec<RuntimeFile>,
    /// The version the registry claims, for information.
    pub registry: Option<RuntimeVersion>,
}

/// The file reads of the detection, faked in tests.
pub trait RuntimeFiles: Send + Sync {
    /// The folder of the 32-bit system DLLs.
    fn system_dir(&self) -> Option<PathBuf>;
    /// The version of the file at `path`, `None` when it is missing or unreadable.
    fn version(&self, path: &Path) -> Option<RuntimeVersion>;
}

/// The action Troubleshooting offers for `status` with a package of version `package`: never one
/// that would put a runtime older than the installed one over it.
pub fn offered_action(status: &RuntimeStatus, package: RuntimeVersion) -> Option<RuntimeAction> {
    match status {
        RuntimeStatus::Missing => Some(RuntimeAction::Install),
        RuntimeStatus::Outdated { version } => {
            (package > *version).then_some(RuntimeAction::Install)
        }
        RuntimeStatus::Present { version } => {
            (package >= *version).then_some(RuntimeAction::Repair)
        }
    }
}

impl RuntimeStatus {
    /// The game cannot rely on the runtime: offer an installation.
    pub fn needs_install(&self) -> bool {
        !matches!(self, Self::Present { .. })
    }
}

/// The registry values the detection reads, faked in tests.
pub trait RuntimeRegistry: Send + Sync {
    fn read_u32(&self, view: View, value: &str) -> Option<u32>;
}

pub struct SystemRegistry;

impl RuntimeRegistry for SystemRegistry {
    fn read_u32(&self, view: View, value: &str) -> Option<u32> {
        registry::read_u32(Hive::LocalMachine, view, RUNTIME_KEY, value)
    }
}

fn installed_version(registry: &dyn RuntimeRegistry, view: View) -> Option<RuntimeVersion> {
    (registry.read_u32(view, "Installed") == Some(1)).then(|| RuntimeVersion {
        major: registry.read_u32(view, "Major").unwrap_or(0),
        minor: registry.read_u32(view, "Minor").unwrap_or(0),
        build: registry.read_u32(view, "Bld").unwrap_or(0),
    })
}

fn registry_version(registry: &dyn RuntimeRegistry) -> Option<RuntimeVersion> {
    [View::Registry32, View::Registry64]
        .into_iter()
        .filter_map(|view| installed_version(registry, view))
        .max()
}

/// The DLLs the game loads, with `game_dir` (the folder of its exe) ahead of the system folder.
pub fn read_files(files: &dyn RuntimeFiles, game_dir: Option<&Path>) -> Vec<RuntimeFile> {
    let system = files.system_dir();
    let find = |name: &'static str| {
        let local = game_dir.and_then(|dir| files.version(&dir.join(name)));
        let (version, app_local) = match local {
            Some(version) => (Some(version), true),
            None => (
                system
                    .as_ref()
                    .and_then(|dir| files.version(&dir.join(name))),
                false,
            ),
        };
        RuntimeFile {
            name,
            version,
            app_local,
        }
    };
    let required = REQUIRED_FILES.into_iter().map(find);
    let optional = OPTIONAL_FILES
        .into_iter()
        .map(find)
        .filter(|file| file.version.is_some());
    required.chain(optional).collect()
}

/// The lowest file version decides, and a missing required file is a missing runtime.
fn files_status(files: &[RuntimeFile], minimum: RuntimeVersion) -> RuntimeStatus {
    let missing_required = files
        .iter()
        .any(|file| file.version.is_none() && REQUIRED_FILES.contains(&file.name));
    match files.iter().filter_map(|file| file.version).min() {
        Some(version) if !missing_required && version >= minimum => {
            RuntimeStatus::Present { version }
        }
        Some(version) if !missing_required => RuntimeStatus::Outdated { version },
        _ => RuntimeStatus::Missing,
    }
}

pub fn read(
    registry: &dyn RuntimeRegistry,
    files: &dyn RuntimeFiles,
    minimum: RuntimeVersion,
    game_dir: Option<&Path>,
) -> RuntimeReading {
    let files = read_files(files, game_dir);
    RuntimeReading {
        status: files_status(&files, minimum),
        files,
        registry: registry_version(registry),
    }
}

/// An unusable minimum counts as anything installed, so a bad configuration never offers an endless install.
/// `None`: the client needs no runtime on this system.
pub fn detect_system(minimum_version: &str, game_dir: Option<&Path>) -> Option<RuntimeStatus> {
    read_system(minimum_version, game_dir).map(|reading| reading.status)
}

/// `detect_system` with the files and the registry version.
pub fn read_system(minimum_version: &str, game_dir: Option<&Path>) -> Option<RuntimeReading> {
    profile::Active::client_runtime().reading(
        RuntimeVersion::parse(minimum_version).unwrap_or_default(),
        game_dir,
    )
}

/// What an install request does for the runtime `reading` shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeFix {
    Run(RuntimeAction),
    /// The files are damaged, but the registry lists a runtime newer than the package. The package
    /// answers "newer already installed" and rewrites nothing, so it cannot repair them.
    NewerThanPackage {
        installed: RuntimeVersion,
        package: RuntimeVersion,
    },
}

/// The installer only rewrites damaged files when asked to repair, so missing or old files with a
/// runtime in the registry get `/repair` and not `/install`, which stops at "already installed".
pub fn plan_fix(
    requested: RuntimeAction,
    reading: Option<&RuntimeReading>,
    package: RuntimeVersion,
) -> RuntimeFix {
    let Some(reading) = reading.filter(|reading| reading.status.needs_install()) else {
        return RuntimeFix::Run(requested);
    };
    match reading.registry {
        None => RuntimeFix::Run(RuntimeAction::Install),
        Some(installed) if package >= installed => RuntimeFix::Run(RuntimeAction::Repair),
        Some(installed) => RuntimeFix::NewerThanPackage { installed, package },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeAction {
    /// `/install /quiet /norestart`.
    Install,
    /// `/repair /quiet /norestart` (Options > Troubleshooting, when the runtime is present).
    Repair,
}

impl RuntimeAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Repair => "repair",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "install" => Some(Self::Install),
            "repair" => Some(Self::Repair),
            _ => None,
        }
    }

    pub fn arguments(self) -> [&'static str; 3] {
        [
            match self {
                Self::Install => "/install",
                Self::Repair => "/repair",
            },
            "/quiet",
            "/norestart",
        ]
    }
}

/// `ERROR_SUCCESS_REBOOT_INITIATED`.
const RESTART_INITIATED: i32 = 1641;
/// `ERROR_SUCCESS_REBOOT_REQUIRED`.
const RESTART_REQUIRED: i32 = 3010;
/// `ERROR_PRODUCT_VERSION`: a newer or the same version is already installed.
const ALREADY_INSTALLED: i32 = 1638;
/// `ERROR_INSTALL_USEREXIT`.
const INSTALL_USER_EXIT: i32 = 1602;
/// `ERROR_CANCELLED`.
const CANCELLED: i32 = 1223;
/// `ERROR_INSTALL_ALREADY_RUNNING`: another Windows Installer setup runs.
pub const ANOTHER_INSTALL_RUNNING: i32 = 1618;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "outcome", content = "code")]
pub enum RuntimeOutcome {
    /// 0, or 1638 (a newer or equal runtime is already there).
    Installed,
    /// 3010 / 1641: installed, Windows must restart.
    RestartRequired,
    /// 1602 / 1223: the user cancelled the installer.
    Cancelled,
    Failed(i32),
}

impl RuntimeOutcome {
    pub fn from_exit_code(code: i32) -> Self {
        match code {
            0 | ALREADY_INSTALLED => Self::Installed,
            RESTART_REQUIRED | RESTART_INITIATED => Self::RestartRequired,
            INSTALL_USER_EXIT | CANCELLED => Self::Cancelled,
            other => Self::Failed(other),
        }
    }

    /// The runtime is installed (a restart may still be pending).
    pub fn succeeded(self) -> bool {
        matches!(self, Self::Installed | Self::RestartRequired)
    }
}

/// The runtime part of `last-update-result.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeReport {
    #[serde(flatten)]
    pub outcome: RuntimeOutcome,
    /// English detail for failures that have no exit code (verification, start-up).
    #[serde(default)]
    pub message: Option<String>,
}

impl RuntimeReport {
    pub fn from_outcome(outcome: RuntimeOutcome) -> Self {
        Self {
            outcome,
            message: None,
        }
    }

    /// A failure without an exit code (the installer never ran).
    pub fn not_run(message: impl Into<String>) -> Self {
        Self {
            outcome: RuntimeOutcome::Failed(-1),
            message: Some(message.into()),
        }
    }

    /// The installer did not run (a verification or start-up failure), as opposed to failing.
    pub fn did_not_run(&self) -> bool {
        self.message.is_some()
    }

    /// The report checked against the registry read after the helper ran. An installer that says
    /// it installed while the runtime is still not usable failed. A pending restart is trusted,
    /// because Windows may finish the setup only after it.
    pub fn confirmed(self, status: RuntimeStatus) -> Self {
        if self.outcome == RuntimeOutcome::Installed && status.needs_install() {
            Self {
                outcome: RuntimeOutcome::Failed(0),
                message: Some(
                    "the installer finished, but the runtime is still missing".to_owned(),
                ),
            }
        } else {
            self
        }
    }

    /// The English failure sentence for logs and the helper's last-resort dialog, or `None` for success and cancellation.
    pub fn failure_message(&self) -> Option<String> {
        match (&self.message, self.outcome) {
            (Some(detail), _) => Some(format!(
                "The Visual C++ runtime could not be installed: {detail}"
            )),
            (None, RuntimeOutcome::Failed(code)) => Some(format!(
                "The Visual C++ runtime setup failed with exit code {code}"
            )),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Fake(HashMap<(View, &'static str), u32>);

    impl Fake {
        fn with(mut self, view: View, installed: u32, version: (u32, u32, u32)) -> Self {
            self.0.insert((view, "Installed"), installed);
            self.0.insert((view, "Major"), version.0);
            self.0.insert((view, "Minor"), version.1);
            self.0.insert((view, "Bld"), version.2);
            self
        }
    }

    impl RuntimeRegistry for Fake {
        fn read_u32(&self, view: View, value: &str) -> Option<u32> {
            self.0
                .iter()
                .find_map(|((v, name), data)| (*v == view && *name == value).then_some(*data))
        }
    }

    const MINIMUM: RuntimeVersion = RuntimeVersion::new(14, 51, 36247);

    fn v(major: u32, minor: u32, build: u32) -> RuntimeVersion {
        RuntimeVersion::new(major, minor, build)
    }

    #[test]
    fn no_action_puts_an_older_package_over_the_installed_runtime() {
        let package = v(14, 44, 35211);
        assert_eq!(
            offered_action(&RuntimeStatus::Missing, package),
            Some(RuntimeAction::Install)
        );
        let older = RuntimeStatus::Outdated {
            version: v(14, 29, 30139),
        };
        assert_eq!(
            offered_action(&older, package),
            Some(RuntimeAction::Install)
        );
        let same = RuntimeStatus::Present { version: package };
        assert_eq!(offered_action(&same, package), Some(RuntimeAction::Repair));
        let newer = RuntimeStatus::Present {
            version: v(14, 51, 36247),
        };
        assert_eq!(offered_action(&newer, package), None);
        let outdated_but_newer = RuntimeStatus::Outdated {
            version: v(14, 50, 1),
        };
        assert_eq!(offered_action(&outdated_but_newer, v(14, 44, 35211)), None);
    }

    #[test]
    fn a_reported_install_is_checked_against_the_registry() {
        let present = RuntimeStatus::Present {
            version: v(14, 51, 36247),
        };
        let installed = RuntimeReport::from_outcome(RuntimeOutcome::Installed);
        assert_eq!(installed.clone().confirmed(present), installed);
        let missing = installed.confirmed(RuntimeStatus::Missing);
        assert_eq!(missing.outcome, RuntimeOutcome::Failed(0));
        assert!(missing.failure_message().is_some());
        let restart = RuntimeReport::from_outcome(RuntimeOutcome::RestartRequired);
        assert_eq!(restart.clone().confirmed(RuntimeStatus::Missing), restart);
        let cancelled = RuntimeReport::from_outcome(RuntimeOutcome::Cancelled);
        assert_eq!(
            cancelled.clone().confirmed(RuntimeStatus::Missing),
            cancelled
        );
    }

    #[test]
    fn nothing_in_the_registry_reads_as_none() {
        assert_eq!(registry_version(&Fake::default()), None);
    }

    #[test]
    fn installed_zero_reads_as_none() {
        let fake = Fake::default()
            .with(View::Registry32, 0, (14, 51, 36247))
            .with(View::Registry64, 0, (15, 0, 0));
        assert_eq!(registry_version(&fake), None);
    }

    #[test]
    fn both_views_are_read_and_the_newest_wins() {
        let fake = Fake::default().with(View::Registry32, 1, (14, 30, 1)).with(
            View::Registry64,
            1,
            (14, 51, 36300),
        );
        assert_eq!(registry_version(&fake), Some(v(14, 51, 36300)));
        // An uninstalled entry in one view does not hide the installed one in the other.
        let mixed = Fake::default().with(View::Registry32, 0, (99, 0, 0)).with(
            View::Registry64,
            1,
            (14, 51, 36247),
        );
        assert_eq!(registry_version(&mixed), Some(v(14, 51, 36247)));
    }

    #[test]
    fn missing_version_values_read_as_version_zero() {
        let mut fake = Fake::default();
        fake.0.insert((View::Registry32, "Installed"), 1);
        assert_eq!(registry_version(&fake), Some(RuntimeVersion::default()));
    }

    const SYSTEM: &str = r"C:\Windows\SysWOW64";
    const GAME: &str = r"C:\Game";

    /// The versions by full path, with the system folder always the same.
    #[derive(Default)]
    struct FakeFiles(HashMap<PathBuf, RuntimeVersion>);

    impl FakeFiles {
        fn with(mut self, dir: &str, name: &str, version: (u32, u32, u32)) -> Self {
            self.0.insert(
                Path::new(dir).join(name),
                v(version.0, version.1, version.2),
            );
            self
        }

        fn runtime(self, dir: &str, version: (u32, u32, u32)) -> Self {
            self.with(dir, "msvcp140.dll", version)
                .with(dir, "vcruntime140.dll", version)
        }
    }

    impl RuntimeFiles for FakeFiles {
        fn system_dir(&self) -> Option<PathBuf> {
            Some(PathBuf::from(SYSTEM))
        }

        fn version(&self, path: &Path) -> Option<RuntimeVersion> {
            self.0.get(path).copied()
        }
    }

    const NEEDED: RuntimeVersion = RuntimeVersion::new(14, 44, 35211);

    fn reading(files: &FakeFiles, registry: &Fake, game: Option<&str>) -> RuntimeReading {
        read(registry, files, NEEDED, game.map(Path::new))
    }

    #[test]
    fn files_at_or_above_the_minimum_are_present() {
        let files = FakeFiles::default().runtime(SYSTEM, (14, 44, 35211));
        assert_eq!(
            reading(&files, &Fake::default(), None).status,
            RuntimeStatus::Present { version: NEEDED }
        );
    }

    #[test]
    fn the_lowest_file_decides() {
        let files = FakeFiles::default()
            .with(SYSTEM, "msvcp140.dll", (14, 51, 36247))
            .with(SYSTEM, "vcruntime140.dll", (14, 40, 33810));
        assert_eq!(
            reading(&files, &Fake::default(), None).status,
            RuntimeStatus::Outdated {
                version: v(14, 40, 33810)
            }
        );
    }

    #[test]
    fn an_app_local_copy_beats_the_system_one() {
        let files = FakeFiles::default().runtime(SYSTEM, (14, 51, 36247)).with(
            GAME,
            "msvcp140.dll",
            (14, 0, 24215),
        );
        let got = reading(&files, &Fake::default(), Some(GAME));
        assert_eq!(
            got.status,
            RuntimeStatus::Outdated {
                version: v(14, 0, 24215)
            }
        );
        assert!(got.files[0].app_local && !got.files[1].app_local);
        // Without the folder of the game the system copies count.
        assert!(matches!(
            reading(&files, &Fake::default(), None).status,
            RuntimeStatus::Present { .. }
        ));
    }

    #[test]
    fn a_newer_registry_does_not_hide_older_files() {
        let files = FakeFiles::default().runtime(SYSTEM, (14, 0, 24215));
        let registry = Fake::default().with(View::Registry32, 1, (14, 51, 36247));
        let got = reading(&files, &registry, None);
        assert_eq!(
            got.status,
            RuntimeStatus::Outdated {
                version: v(14, 0, 24215)
            }
        );
        assert_eq!(got.registry, Some(v(14, 51, 36247)));
    }

    #[test]
    fn a_missing_required_file_is_a_missing_runtime() {
        let files = FakeFiles::default().with(SYSTEM, "msvcp140.dll", (14, 51, 36247));
        let registry = Fake::default().with(View::Registry32, 1, (14, 51, 36247));
        let got = reading(&files, &registry, None);
        assert_eq!(got.status, RuntimeStatus::Missing);
        assert_eq!(got.files[1].version, None);
        assert_eq!(
            reading(&FakeFiles::default(), &registry, None).status,
            RuntimeStatus::Missing
        );
    }

    #[test]
    fn optional_files_count_only_where_they_exist() {
        let files = FakeFiles::default().runtime(SYSTEM, (14, 51, 36247));
        assert_eq!(reading(&files, &Fake::default(), None).files.len(), 2);
        let with_old = files.with(SYSTEM, "msvcp140_1.dll", (14, 10, 25017));
        let got = reading(&with_old, &Fake::default(), None);
        assert_eq!(got.files.len(), 3);
        assert_eq!(
            got.status,
            RuntimeStatus::Outdated {
                version: v(14, 10, 25017)
            }
        );
    }

    #[test]
    fn only_a_present_runtime_needs_no_install() {
        assert!(RuntimeStatus::Missing.needs_install());
        assert!(
            RuntimeStatus::Outdated {
                version: v(14, 0, 0)
            }
            .needs_install()
        );
        assert!(
            !RuntimeStatus::Present {
                version: v(14, 51, 36247)
            }
            .needs_install()
        );
    }

    #[test]
    fn versions_parse_and_print() {
        assert_eq!(RuntimeVersion::parse("14.51.36247"), Some(MINIMUM));
        assert_eq!(RuntimeVersion::parse(" v14.51.36247.0 "), Some(MINIMUM));
        assert_eq!(MINIMUM.to_string(), "14.51.36247");
        for bad in [
            "",
            "14",
            "14.51",
            "14.51.x",
            "14.51.36247.0.1",
            "14.51.36247.x",
        ] {
            assert_eq!(RuntimeVersion::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn exit_codes_map_like_the_installer_documents() {
        use RuntimeOutcome::*;
        assert_eq!(RuntimeOutcome::from_exit_code(0), Installed);
        assert_eq!(RuntimeOutcome::from_exit_code(1638), Installed);
        assert_eq!(RuntimeOutcome::from_exit_code(3010), RestartRequired);
        assert_eq!(RuntimeOutcome::from_exit_code(1641), RestartRequired);
        assert_eq!(RuntimeOutcome::from_exit_code(1602), Cancelled);
        assert_eq!(RuntimeOutcome::from_exit_code(1223), Cancelled);
        assert_eq!(RuntimeOutcome::from_exit_code(1603), Failed(1603));
        assert_eq!(RuntimeOutcome::from_exit_code(-1), Failed(-1));
        assert!(Installed.succeeded() && RestartRequired.succeeded());
        assert!(!Cancelled.succeeded() && !Failed(5).succeeded());
    }

    #[test]
    fn the_action_builds_the_documented_command_line() {
        assert_eq!(
            RuntimeAction::Install.arguments(),
            ["/install", "/quiet", "/norestart"]
        );
        assert_eq!(
            RuntimeAction::Repair.arguments(),
            ["/repair", "/quiet", "/norestart"]
        );
        assert_eq!(
            RuntimeAction::parse(" Repair "),
            Some(RuntimeAction::Repair)
        );
        assert_eq!(RuntimeAction::parse("uninstall"), None);
    }

    #[test]
    fn the_report_round_trips_through_json() {
        for report in [
            RuntimeReport::from_outcome(RuntimeOutcome::Installed),
            RuntimeReport::from_outcome(RuntimeOutcome::RestartRequired),
            RuntimeReport::from_outcome(RuntimeOutcome::Cancelled),
            RuntimeReport::from_outcome(RuntimeOutcome::Failed(1603)),
            RuntimeReport::not_run("hash mismatch"),
        ] {
            let json = serde_json::to_string(&report).unwrap();
            assert_eq!(
                serde_json::from_str::<RuntimeReport>(&json).unwrap(),
                report
            );
        }
    }

    fn damaged(registry: Option<RuntimeVersion>) -> RuntimeReading {
        RuntimeReading {
            status: RuntimeStatus::Outdated {
                version: v(14, 0, 24215),
            },
            files: Vec::new(),
            registry,
        }
    }

    #[test]
    fn damaged_files_are_repaired_with_the_package_of_the_system() {
        let runtime = crate::settings::config::UpdaterSettings::load()
            .unwrap()
            .game_runtime;
        let windows_10 = runtime.for_windows(true).package_version();
        let older = runtime.for_windows(false).package_version();
        assert_eq!(windows_10, v(14, 51, 36247));
        assert_eq!(older, v(14, 44, 35211));
        let plan =
            |registry, package| plan_fix(RuntimeAction::Install, Some(&damaged(registry)), package);
        // Registry and package agree: the repair rewrites the files where an install stops at 1638.
        assert_eq!(
            plan(Some(windows_10), windows_10),
            RuntimeFix::Run(RuntimeAction::Repair)
        );
        assert_eq!(
            plan(Some(older), older),
            RuntimeFix::Run(RuntimeAction::Repair)
        );
        // An older registered runtime is repaired too, and an unregistered one installed.
        assert_eq!(
            plan(Some(v(14, 38, 1)), older),
            RuntimeFix::Run(RuntimeAction::Repair)
        );
        assert_eq!(
            plan(None, windows_10),
            RuntimeFix::Run(RuntimeAction::Install)
        );
        // Windows 7 to 8.1 carries 14.44 and cannot repair a registered 14.51.
        assert_eq!(
            plan(Some(windows_10), older),
            RuntimeFix::NewerThanPackage {
                installed: windows_10,
                package: older
            }
        );
    }

    #[test]
    fn a_runtime_with_good_files_keeps_the_requested_action() {
        let package = v(14, 51, 36247);
        let good = RuntimeReading {
            status: RuntimeStatus::Present { version: package },
            files: Vec::new(),
            registry: Some(package),
        };
        for action in [RuntimeAction::Install, RuntimeAction::Repair] {
            assert_eq!(
                plan_fix(action, Some(&good), package),
                RuntimeFix::Run(action)
            );
        }
        assert_eq!(
            plan_fix(RuntimeAction::Repair, None, package),
            RuntimeFix::Run(RuntimeAction::Repair)
        );
    }
}
