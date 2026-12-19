//! The Microsoft Visual C++ x86 runtime Zero Hour needs.
//!
//! The installer never elevates, so the launcher owns the runtime.
//! This module detects what is installed and maps the redistributable's exit codes, and
//! `updater::runtime` downloads, verifies and runs it through the elevated helper.
//!
//! Detection reads `HKLM\SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\X86` in the 32-bit and
//! the 64-bit registry view. `Installed = 1` with `Major.Minor.Bld` at least the configured
//! minimum counts as present. A newer runtime is never replaced.

use crate::platform::{
    client_runtime::ClientRuntime,
    profile::{self, Profile},
    registry::{self, Hive, View},
};
use serde::{Deserialize, Serialize};
use std::fmt;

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

pub fn detect(registry: &dyn RuntimeRegistry, minimum: RuntimeVersion) -> RuntimeStatus {
    let newest = [View::Registry32, View::Registry64]
        .into_iter()
        .filter_map(|view| installed_version(registry, view))
        .max();
    match newest {
        Some(version) if version >= minimum => RuntimeStatus::Present { version },
        Some(version) => RuntimeStatus::Outdated { version },
        None => RuntimeStatus::Missing,
    }
}

/// An unusable minimum counts as anything installed, so a bad configuration never offers an endless install.
/// `None`: the client needs no runtime on this system.
pub fn detect_system(minimum_version: &str) -> Option<RuntimeStatus> {
    profile::Active::client_runtime()
        .status(RuntimeVersion::parse(minimum_version).unwrap_or_default())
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
    fn nothing_in_the_registry_is_missing() {
        assert_eq!(detect(&Fake::default(), MINIMUM), RuntimeStatus::Missing);
    }

    #[test]
    fn the_exact_minimum_and_newer_versions_are_present() {
        let exact = Fake::default().with(View::Registry32, 1, (14, 51, 36247));
        assert_eq!(
            detect(&exact, MINIMUM),
            RuntimeStatus::Present {
                version: v(14, 51, 36247)
            }
        );
        // Newer in every component position.
        for newer in [(14, 51, 36248), (14, 52, 1), (15, 0, 0)] {
            let fake = Fake::default().with(View::Registry64, 1, newer);
            assert_eq!(
                detect(&fake, MINIMUM),
                RuntimeStatus::Present {
                    version: v(newer.0, newer.1, newer.2)
                }
            );
        }
    }

    #[test]
    fn an_older_runtime_is_outdated() {
        for older in [(14, 51, 36246), (14, 50, 99999), (13, 99, 99999)] {
            let fake = Fake::default().with(View::Registry32, 1, older);
            assert_eq!(
                detect(&fake, MINIMUM),
                RuntimeStatus::Outdated {
                    version: v(older.0, older.1, older.2)
                }
            );
        }
    }

    #[test]
    fn installed_zero_counts_as_missing() {
        let fake = Fake::default()
            .with(View::Registry32, 0, (14, 51, 36247))
            .with(View::Registry64, 0, (15, 0, 0));
        assert_eq!(detect(&fake, MINIMUM), RuntimeStatus::Missing);
    }

    #[test]
    fn both_views_are_read_and_the_newest_wins() {
        let fake = Fake::default().with(View::Registry32, 1, (14, 30, 1)).with(
            View::Registry64,
            1,
            (14, 51, 36300),
        );
        assert_eq!(
            detect(&fake, MINIMUM),
            RuntimeStatus::Present {
                version: v(14, 51, 36300)
            }
        );
        let old = Fake::default().with(View::Registry32, 1, (14, 30, 1)).with(
            View::Registry64,
            1,
            (14, 40, 5),
        );
        assert_eq!(
            detect(&old, MINIMUM),
            RuntimeStatus::Outdated {
                version: v(14, 40, 5)
            }
        );
        // An uninstalled entry in one view does not hide the installed one in the other.
        let mixed = Fake::default().with(View::Registry32, 0, (99, 0, 0)).with(
            View::Registry64,
            1,
            (14, 51, 36247),
        );
        assert!(matches!(
            detect(&mixed, MINIMUM),
            RuntimeStatus::Present { .. }
        ));
    }

    #[test]
    fn missing_version_values_make_an_installed_runtime_outdated() {
        let mut fake = Fake::default();
        fake.0.insert((View::Registry32, "Installed"), 1);
        assert_eq!(
            detect(&fake, MINIMUM),
            RuntimeStatus::Outdated {
                version: RuntimeVersion::default()
            }
        );
        assert!(detect(&fake, MINIMUM).needs_install());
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
}
