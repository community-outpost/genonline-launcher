//! `SystemInfo` sits behind a trait so tests never read the machine.

use crate::platform::{
    client_runtime::ClientRuntime,
    profile::{self, Profile},
    registry::{self, Hive, View},
    vcruntime::{RuntimeReading, RuntimeVersion},
};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GraphicsAdapter {
    pub name: String,
    pub driver_version: String,
}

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

    /// As the report prints it, e.g. `Microsoft Windows NT 10.0.26200.0`.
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
    /// The runtime the client needs, through the profile's `ClientRuntime`. `None`: the client needs none here.
    fn client_runtime(
        &self,
        minimum: RuntimeVersion,
        game_dir: Option<&Path>,
    ) -> Option<RuntimeReading>;
    fn os_version(&self) -> OsVersion;
}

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

    fn client_runtime(
        &self,
        minimum: RuntimeVersion,
        game_dir: Option<&Path>,
    ) -> Option<RuntimeReading> {
        profile::Active::client_runtime().reading(minimum, game_dir)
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

/// Where the Windows version can be read. A compatibility mode such as `WIN7RTM` changes what
/// `RtlGetVersion` reports, but not the kernel's shared data page or the registry.
trait VersionSources {
    /// `NtMajorVersion`, `NtMinorVersion` and, from Windows 10, `NtBuildNumber` of `KUSER_SHARED_DATA`.
    fn shared_data(&self) -> Option<OsVersion>;
    /// `CurrentMajorVersionNumber`, `CurrentMinorVersionNumber` (Windows 10 and later only) and
    /// `CurrentBuildNumber` of `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion`.
    fn registry(&self) -> (Option<(u32, u32)>, Option<u32>);
    fn rtl_get_version(&self) -> Option<OsVersion>;
}

const ZERO: OsVersion = OsVersion {
    major: 0,
    minor: 0,
    build: 0,
};

/// The shared data page wins, the registry fills a build number the page does not carry and
/// stands in for the page, and `RtlGetVersion` is the last resort.
fn real_version(sources: &dyn VersionSources) -> OsVersion {
    let (registry_version, registry_build) = sources.registry();
    if let Some(mut shared) = sources.shared_data() {
        if shared.build == 0 {
            shared.build = registry_build.unwrap_or(0);
        }
        if let Some((major, minor)) = registry_version
            && (major, minor) != (shared.major, shared.minor)
        {
            crate::platform::log::warning(
                "System",
                &format!(
                    "The registry says Windows {major}.{minor}, the kernel {}.{}",
                    shared.major, shared.minor
                ),
            );
        }
        return shared;
    }
    if let (Some((major, minor)), Some(build)) = (registry_version, registry_build) {
        return OsVersion {
            major,
            minor,
            build,
        };
    }
    sources.rtl_get_version().unwrap_or(ZERO)
}

#[cfg(windows)]
struct SystemVersionSources;

#[cfg(windows)]
impl VersionSources for SystemVersionSources {
    fn shared_data(&self) -> Option<OsVersion> {
        /// `KUSER_SHARED_DATA` is mapped read only at this address in every process.
        const SHARED_DATA: usize = 0x7FFE_0000;
        // SAFETY: the page is always mapped and these offsets are part of the documented layout.
        let read = |offset: usize| unsafe {
            std::ptr::read_volatile((SHARED_DATA + offset) as *const u32)
        };
        let major = read(0x26C);
        let minor = read(0x270);
        // The field exists from Windows 10, and the bytes are reserved before it.
        let build = if major >= 10 { read(0x260) & 0xFFFF } else { 0 };
        (major >= 5).then_some(OsVersion {
            major,
            minor,
            build,
        })
    }

    fn registry(&self) -> (Option<(u32, u32)>, Option<u32>) {
        const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        let number = |value| registry::read_u32(Hive::LocalMachine, View::Registry64, KEY, value);
        let version = number("CurrentMajorVersionNumber").zip(number("CurrentMinorVersionNumber"));
        let build = registry::read_string(
            Hive::LocalMachine,
            View::Registry64,
            KEY,
            "CurrentBuildNumber",
        )
        .and_then(|build| build.trim().parse().ok());
        (version, build)
    }

    fn rtl_get_version(&self) -> Option<OsVersion> {
        use windows_sys::{
            Wdk::System::SystemServices::RtlGetVersion,
            Win32::System::SystemInformation::OSVERSIONINFOW,
        };
        // SAFETY: `info` is a zeroed OSVERSIONINFOW with `dwOSVersionInfoSize` set.
        unsafe {
            let mut info: OSVERSIONINFOW = std::mem::zeroed();
            info.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;
            (RtlGetVersion(&mut info) == 0).then_some(OsVersion {
                major: info.dwMajorVersion,
                minor: info.dwMinorVersion,
                build: info.dwBuildNumber,
            })
        }
    }
}

/// The real Windows version, also when the launcher runs in a compatibility mode.
#[cfg(windows)]
pub fn windows_version() -> OsVersion {
    real_version(&SystemVersionSources)
}

#[cfg(not(windows))]
pub fn windows_version() -> OsVersion {
    ZERO
}

#[cfg(test)]
mod version_tests {
    use super::*;

    struct Fake {
        shared: Option<OsVersion>,
        registry: (Option<(u32, u32)>, Option<u32>),
        rtl: Option<OsVersion>,
    }

    impl VersionSources for Fake {
        fn shared_data(&self) -> Option<OsVersion> {
            self.shared
        }
        fn registry(&self) -> (Option<(u32, u32)>, Option<u32>) {
            self.registry
        }
        fn rtl_get_version(&self) -> Option<OsVersion> {
            self.rtl
        }
    }

    const fn v(major: u32, minor: u32, build: u32) -> OsVersion {
        OsVersion {
            major,
            minor,
            build,
        }
    }

    /// A `WIN7RTM` compatibility mode makes `RtlGetVersion` say 6.1, which is never used while
    /// the kernel or the registry answers.
    #[test]
    fn a_compatibility_mode_does_not_change_the_version() {
        let shimmed = Some(v(6, 1, 7601));
        let fake = Fake {
            shared: Some(v(10, 0, 26200)),
            registry: (Some((10, 0)), Some(26200)),
            rtl: shimmed,
        };
        assert_eq!(real_version(&fake), v(10, 0, 26200));
        let registry_only = Fake {
            shared: None,
            registry: (Some((10, 0)), Some(26100)),
            rtl: shimmed,
        };
        assert_eq!(real_version(&registry_only), v(10, 0, 26100));
    }

    #[test]
    fn windows_7_takes_its_build_from_the_registry() {
        let fake = Fake {
            shared: Some(v(6, 1, 0)),
            registry: (None, Some(7601)),
            rtl: Some(v(6, 1, 7601)),
        };
        assert_eq!(real_version(&fake), v(6, 1, 7601));
    }

    #[test]
    fn rtl_get_version_is_the_last_resort() {
        let fake = Fake {
            shared: None,
            registry: (None, Some(7601)),
            rtl: Some(v(6, 1, 7601)),
        };
        assert_eq!(real_version(&fake), v(6, 1, 7601));
        let nothing = Fake {
            shared: None,
            registry: (None, None),
            rtl: None,
        };
        assert_eq!(real_version(&nothing), ZERO);
    }

    #[test]
    fn the_kernel_wins_over_a_registry_that_disagrees() {
        let fake = Fake {
            shared: Some(v(10, 0, 26200)),
            registry: (Some((6, 3)), Some(9600)),
            rtl: None,
        };
        assert_eq!(real_version(&fake), v(10, 0, 26200));
    }

    /// On the machine that runs the tests the three sources agree on the major version.
    #[cfg(windows)]
    #[test]
    fn the_system_sources_agree_here() {
        let shared = SystemVersionSources.shared_data().unwrap();
        let rtl = SystemVersionSources.rtl_get_version().unwrap();
        assert_eq!((shared.major, shared.minor), (rtl.major, rtl.minor));
        assert_eq!(windows_version().major, shared.major);
        assert!(windows_version().build > 0);
    }
}

#[cfg(test)]
pub struct FakeSystem {
    pub os: OsVersion,
    /// The client needs a runtime on this system.
    pub runtime_needed: bool,
    pub vc: bool,
    /// The installed version, where `None` means exactly the minimum.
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
            runtime_needed: true,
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

    fn client_runtime(
        &self,
        minimum: RuntimeVersion,
        _game_dir: Option<&Path>,
    ) -> Option<RuntimeReading> {
        if !self.runtime_needed {
            return None;
        }
        use crate::platform::vcruntime::RuntimeStatus;
        let status = match (self.vc, self.vc_version) {
            (false, _) => RuntimeStatus::Missing,
            (true, Some(version)) if version < minimum => RuntimeStatus::Outdated { version },
            (true, version) => RuntimeStatus::Present {
                version: version.unwrap_or(minimum),
            },
        };
        Some(RuntimeReading {
            status,
            files: Vec::new(),
            registry: None,
        })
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
            "Client runtime: {:?}",
            system.client_runtime(RuntimeVersion::new(14, 51, 36247), None)
        );
        println!("OS: {}", system.os_version().version_string());
        assert!(system.os_version().at_least_windows_10());
        assert!(system.ram_amount().ends_with(" GB"));
    }
}
