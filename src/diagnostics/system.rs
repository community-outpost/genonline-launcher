//! Machine facts for the diagnostics (spec 14.4 "Local checks"): CPU, RAM, graphics adapters,
//! the Visual C++ runtime and the Windows version. Behind a trait so tests never read the
//! machine.

use super::GraphicsAdapter;
use crate::{
    registry::{self, Hive, View},
    vcruntime::{self, RuntimeStatus, RuntimeVersion},
};

/// `Environment.OSVersion`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OsVersion {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
}

impl OsVersion {
    pub fn at_least_windows_10(&self) -> bool {
        self.major >= 10
    }

    /// `OperatingSystem.VersionString`, e.g. `Microsoft Windows NT 10.0.26200.0`.
    pub fn version_string(&self) -> String {
        format!(
            "Microsoft Windows NT {}.{}.{}.0",
            self.major, self.minor, self.build
        )
    }
}

pub trait SystemInfo: Send + Sync {
    /// `ProcessorNameString`, or "Unknown".
    fn cpu_name(&self) -> String;
    /// "x.x GB" of physical memory, or "Unknown".
    fn ram_amount(&self) -> String;
    fn graphics_adapters(&self) -> Vec<GraphicsAdapter>;
    /// `HKLM\...\VC\Runtimes\X86` in either registry view: missing, older than `minimum`, or
    /// present (`vcruntime::detect`).
    fn visual_cpp_x86(&self, minimum: RuntimeVersion) -> RuntimeStatus;
    fn os_version(&self) -> OsVersion;
}

/// The real machine.
pub struct SystemMachine;

const DISPLAY_CLASS: &str =
    r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";

impl SystemInfo for SystemMachine {
    fn cpu_name(&self) -> String {
        registry::read_string(
            Hive::LocalMachine,
            View::Default,
            r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
            "ProcessorNameString",
        )
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Unknown".to_owned())
    }

    fn ram_amount(&self) -> String {
        total_physical_bytes().map_or_else(
            || "Unknown".to_owned(),
            |bytes| format!("{:.1} GB", bytes as f64 / 1024.0 / 1024.0 / 1024.0),
        )
    }

    fn graphics_adapters(&self) -> Vec<GraphicsAdapter> {
        let mut adapters: Vec<GraphicsAdapter> = Vec::new();
        for name in registry::subkey_names(Hive::LocalMachine, View::Default, DISPLAY_CLASS) {
            let key = format!(r"{DISPLAY_CLASS}\{name}");
            let Some(description) =
                registry::read_string(Hive::LocalMachine, View::Default, &key, "DriverDesc")
                    .filter(|d| !d.trim().is_empty())
            else {
                continue;
            };
            let driver_version =
                registry::read_string(Hive::LocalMachine, View::Default, &key, "DriverVersion")
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or_else(|| "Unknown".to_owned());
            let adapter = GraphicsAdapter {
                name: description,
                driver_version,
            };
            if !adapters.contains(&adapter) {
                adapters.push(adapter);
            }
        }
        adapters.sort();
        adapters
    }

    fn visual_cpp_x86(&self, minimum: RuntimeVersion) -> RuntimeStatus {
        vcruntime::detect(&vcruntime::SystemRegistry, minimum)
    }

    fn os_version(&self) -> OsVersion {
        windows_version()
    }
}

#[cfg(windows)]
fn total_physical_bytes() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: `status` is a properly sized MEMORYSTATUSEX with `dwLength` set, as the API needs.
    unsafe {
        let mut status: MEMORYSTATUSEX = std::mem::zeroed();
        status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        (GlobalMemoryStatusEx(&mut status) != 0).then_some(status.ullTotalPhys)
    }
}

#[cfg(not(windows))]
fn total_physical_bytes() -> Option<u64> {
    None
}

/// `RtlGetVersion` reports the real version regardless of the manifest.
#[cfg(windows)]
pub fn windows_version() -> OsVersion {
    use windows_sys::{
        Wdk::System::SystemServices::RtlGetVersion,
        Win32::System::SystemInformation::OSVERSIONINFOW,
    };
    // SAFETY: `info` is a zeroed OSVERSIONINFOW with `dwOSVersionInfoSize` set.
    unsafe {
        let mut info: OSVERSIONINFOW = std::mem::zeroed();
        info.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;
        if RtlGetVersion(&mut info) == 0 {
            return OsVersion {
                major: info.dwMajorVersion,
                minor: info.dwMinorVersion,
                build: info.dwBuildNumber,
            };
        }
    }
    OsVersion {
        major: 0,
        minor: 0,
        build: 0,
    }
}

#[cfg(not(windows))]
pub fn windows_version() -> OsVersion {
    OsVersion {
        major: 0,
        minor: 0,
        build: 0,
    }
}

/// Canned values for tests.
#[cfg(test)]
pub struct FakeSystem {
    pub os: OsVersion,
    pub vc: bool,
    /// The installed version; `None` means exactly the minimum.
    pub vc_version: Option<RuntimeVersion>,
}

#[cfg(test)]
impl Default for FakeSystem {
    fn default() -> Self {
        Self {
            os: OsVersion {
                major: 10,
                minor: 0,
                build: 26200,
            },
            vc: true,
            vc_version: None,
        }
    }
}

#[cfg(test)]
impl SystemInfo for FakeSystem {
    fn cpu_name(&self) -> String {
        "Test CPU".into()
    }

    fn ram_amount(&self) -> String {
        "16.0 GB".into()
    }

    fn graphics_adapters(&self) -> Vec<GraphicsAdapter> {
        vec![GraphicsAdapter {
            name: "Test GPU".into(),
            driver_version: "1.2.3.4".into(),
        }]
    }

    fn visual_cpp_x86(&self, minimum: RuntimeVersion) -> RuntimeStatus {
        match (self.vc, self.vc_version) {
            (false, _) => RuntimeStatus::Missing,
            (true, Some(version)) if version < minimum => RuntimeStatus::Outdated { version },
            (true, version) => RuntimeStatus::Present {
                version: version.unwrap_or(minimum),
            },
        }
    }

    fn os_version(&self) -> OsVersion {
        self.os
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn version_string_matches_dotnet() {
        let v = OsVersion {
            major: 10,
            minor: 0,
            build: 22631,
        };
        assert_eq!(v.version_string(), "Microsoft Windows NT 10.0.22631.0");
        assert!(v.at_least_windows_10());
    }

    #[test]
    #[ignore = "reads the real machine's registry and memory"]
    fn real_machine_facts() {
        let system = SystemMachine;
        println!("CPU: {}", system.cpu_name());
        println!("RAM: {}", system.ram_amount());
        println!("GPU: {:?}", system.graphics_adapters());
        println!(
            "VC++ x86: {:?}",
            system.visual_cpp_x86(RuntimeVersion::new(14, 51, 36247))
        );
        println!("OS: {}", system.os_version().version_string());
        assert!(system.os_version().at_least_windows_10());
        assert!(system.ram_amount().ends_with(" GB"));
    }
}
