//! Where a normal start of the launcher ends up: in the one
//! installed copy, `AppPaths::installed_exe` (`%LOCALAPPDATA%\GeneralsOnline\genonline_launcher.exe`).
//!
//! [`facts`] reads what the decision needs, [`decide`] is the pure rule, and [`act`] carries it
//! out through `unelevated::Platform` (faked in tests).
//!
//! 1. The running exe is the installed one (same file, not the same spelling), so it runs as today.
//! 2. An installed copy of the same version or newer is started unelevated with the same arguments
//!    (`--data-dir` included), and this copy exits. An identical downloaded copy first shows an up-to-date notice.
//! 3. An installed copy that is another build of this version asks the player whether to open the
//!    installed copy or replace it with this one (`Role::OtherBuild`).
//! 4. An older installed copy is replaced the way self-update replaces it. This exe is staged
//!    into `Updates\launcher-<version>\` and started as the replacing copy
//!    (`--replace-launcher --parent-pid <self>`), which puts it in place with rollback through
//!    `.old`, writes the result file and starts it. This copy exits.
//! 5. Without an installed launcher, setup runs, also when `launcher-ui.json` exists and pre-fills from it.
//!
//! "Installed" means the uninstall entry and the installed exe both exist. A `--data-dir` sandbox
//! has no entry, because it never reads or writes the real registry, so the sandbox's installed exe
//! alone counts there.
//!
//! A launcher that runs in place (`LauncherInstall::InPlace`) has no installed copy: the running
//! program is the installed one, and it counts as installed once setup was completed.

use crate::{
    game::paths::AppPaths,
    launcher::{app_state, uninstall::EntryStore},
    platform::{fsutil, launcher_install::LauncherInstall, log, unelevated},
    updater::selfupdate::{self, Version},
};
use std::{ffi::OsString, fs, path::Path};

const AREA: &str = "Startup";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    pub running_is_installed: bool,
    /// The launcher is installed: the installed exe and the uninstall entry exist (in a sandbox
    /// the exe alone).
    pub installed: bool,
    /// The installed exe's PE version, which is `None` when it cannot be read or was not needed.
    pub installed_version: Option<Version>,
    pub running_version: Version,
    /// The installed exe has this version but other bytes, which means a rebuilt or repaired copy.
    pub other_build: bool,
    /// Both executables were read and their bytes match.
    pub same_build: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Continue,
    Setup,
    StartInstalled,
    SameBuild,
    /// The installed copy is another build of this version, so the start-up asks whether to open it or replace it.
    OtherBuild,
    /// The installed copy is older (or its version unreadable): replace it like self-update.
    ReplaceInstalled,
}

/// Where a normal start ends up.
pub fn decide(facts: &Facts) -> Role {
    if !facts.installed {
        return Role::Setup;
    }
    if facts.running_is_installed {
        return Role::Continue;
    }
    match facts.installed_version {
        Some(installed) if installed == facts.running_version && facts.other_build => {
            Role::OtherBuild
        }
        Some(installed) if installed == facts.running_version && facts.same_build => {
            Role::SameBuild
        }
        Some(installed) if installed >= facts.running_version => Role::StartInstalled,
        // An unreadable installed exe is replaced, as self-update's replacing copy allows.
        _ => Role::ReplaceInstalled,
    }
}

/// A registry read error counts as installed and is logged, so a passing error never sends an installed launcher to setup.
pub fn facts(
    paths: &AppPaths,
    running: &Path,
    entry: &dyn EntryStore,
    install: LauncherInstall,
) -> Facts {
    if install == LauncherInstall::InPlace {
        return in_place_facts(paths);
    }
    let exe = paths.installed_exe();
    let exe_present = exe.is_file();
    let registered = paths.override_root().is_some()
        || match entry.read() {
            Ok(values) => values.is_some(),
            Err(error) => {
                log::warning(
                    AREA,
                    &format!("Could not read the Apps & features entry: {error}"),
                );
                true
            }
        };
    // A running exe that cannot be resolved counts as the installed one, so a launcher never hands off in a loop.
    let running_unknown = fs::canonicalize(running).is_err();
    let running_is_installed = exe_present && (running_unknown || fsutil::same_file(running, &exe));
    let installed_bytes = (exe_present && !running_is_installed)
        .then(|| fs::read(&exe).ok())
        .flatten();
    let installed_version = installed_bytes
        .as_deref()
        .and_then(|bytes| selfupdate::exe_version(bytes).ok());
    let running_version = selfupdate::running_version();
    // Bytes are compared only for the same version, where a hand-off could hide a rebuild.
    let build_matches = installed_bytes
        .as_deref()
        .filter(|_| installed_version == Some(running_version))
        .and_then(|installed| fs::read(running).ok().map(|bytes| bytes == installed));
    Facts {
        running_is_installed,
        installed: exe_present && registered,
        installed_version,
        running_version,
        other_build: build_matches == Some(false),
        same_build: build_matches == Some(true),
    }
}

/// The running program is the installed one, so a start never hands off, and setup runs until it was completed.
fn in_place_facts(paths: &AppPaths) -> Facts {
    Facts {
        running_is_installed: true,
        installed: app_state::setup_completed(paths),
        installed_version: None,
        running_version: selfupdate::running_version(),
        other_build: false,
        same_build: false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Another copy took over: this process exits (0).
    Exit,
    /// This process runs the launcher, and `installed` is false when setup must run.
    Run { installed: bool },
}

pub fn installed_request(paths: &AppPaths, args: &[OsString]) -> unelevated::Request {
    unelevated::Request {
        program: paths.installed_exe(),
        args: args.to_vec(),
        working_dir: Some(paths.local_root().to_path_buf()),
    }
}

/// Stages `running` as the replacing copy, following the self-update protocol, and returns the request that starts it.
pub fn replacing_request(paths: &AppPaths, running: &Path) -> std::io::Result<unelevated::Request> {
    let version = selfupdate::running_version();
    let bytes = fs::read(running)?;
    let staged = selfupdate::stage(paths, version, &bytes)?;
    // A copy that never runs still counts as a failed update at the next start.
    selfupdate::record_attempt(paths, version);
    Ok(unelevated::Request {
        working_dir: staged.parent().map(Path::to_path_buf),
        args: selfupdate::replace_args(std::process::id(), paths.override_root()),
        program: staged,
    })
}

/// Carries out `role`, and `before_start` releases the single-instance claim before another launcher starts.
/// The copies start unelevated, so an elevated download never makes the installed launcher elevated.
pub fn act(
    role: Role,
    paths: &AppPaths,
    running: &Path,
    args: &[OsString],
    platform: &dyn unelevated::Platform,
    before_start: &dyn Fn(),
) -> Next {
    let start = |request: &unelevated::Request, what: &str| {
        before_start();
        match unelevated::launch_unelevated(platform, request) {
            Ok(_) => {
                log::info(AREA, &format!("Started {what}; this copy closes"));
                true
            }
            Err(error) => {
                log::error(AREA, &format!("Could not start {what}"), &error);
                false
            }
        }
    };
    match role {
        Role::Continue => Next::Run { installed: true },
        Role::Setup => {
            log::info(AREA, "No installed launcher: setup runs");
            Next::Run { installed: false }
        }
        // The start-up resolves `OtherBuild` by asking, and without an answer the installed copy wins.
        Role::StartInstalled | Role::SameBuild | Role::OtherBuild => {
            if start(
                &installed_request(paths, args),
                "the installed launcher (same version or newer)",
            ) {
                Next::Exit
            } else {
                Next::Run { installed: true }
            }
        }
        Role::ReplaceInstalled => {
            log::info(
                AREA,
                "The installed launcher is older: replacing it like a launcher update",
            );
            match replacing_request(paths, running) {
                Ok(request) if start(&request, "the replacing copy") => return Next::Exit,
                // A copy that never ran has its failure taken back, so the installed launcher still offers that version.
                Ok(_) => drop(selfupdate::take_last_result(paths)),
                Err(error) => log::error(AREA, "Could not stage this launcher", &error),
            }
            // The installed launcher still runs and updates itself.
            if start(&installed_request(paths, args), "the installed launcher") {
                Next::Exit
            } else {
                Next::Run { installed: true }
            }
        }
    }
}
