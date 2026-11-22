//! Where a normal start of the launcher ends up (LAUNCHER_LIFECYCLE §2.1 step 1): in the one
//! installed copy, `AppPaths::installed_exe` (`%LOCALAPPDATA%\GeneralsOnline\genonline_launcher.exe`).
//!
//! [`facts`] reads what the decision needs, [`decide`] is the pure rule and [`act`] carries it
//! out through `unelevated::Platform` (faked in tests):
//! - the running exe is the installed one (same file, not same spelling) → it runs as today;
//! - an installed copy that is the same version or newer → it is started, unelevated, with the
//!   same arguments (`--data-dir` included), and this copy exits;
//! - an installed copy of the same version that is a different build of it → the player is asked
//!   to open the installed copy or replace it with this one (`Role::OtherBuild`);
//! - an older installed copy → it is replaced the way self-update replaces it (§6): this exe is
//!   staged into `Updates\launcher-<version>\` and started as the replacing copy
//!   (`--replace-launcher --parent-pid <self>`), which puts it in place with rollback through
//!   `.old`, writes the result file and starts it; this copy exits;
//! - no installed launcher → setup (also when `launcher-ui.json` exists, pre-filled from it).
//!
//! "Installed" means the uninstall entry and the installed exe both exist. A `--data-dir`
//! sandbox has no entry (it never reads or writes the real registry), so there the sandbox's
//! installed exe alone counts.

use crate::{
    log,
    paths::AppPaths,
    selfupdate::{self, Version},
    unelevated,
    uninstall::EntryStore,
};
use std::{ffi::OsString, fs, path::Path};

const AREA: &str = "Startup";

/// What the decision needs to know about this start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    /// The running exe is the installed exe (same file).
    pub running_is_installed: bool,
    /// The launcher is installed: the installed exe and the uninstall entry exist (in a sandbox
    /// the exe alone).
    pub installed: bool,
    /// The installed exe's PE version; `None` when it cannot be read (or was not needed).
    pub installed_version: Option<Version>,
    pub running_version: Version,
    /// The installed exe has the same version as this one but other bytes: a rebuilt or repaired
    /// copy, not the same download.
    pub other_build: bool,
}

/// What this start does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// This is the installed launcher: it runs.
    Continue,
    /// No launcher is installed: setup runs from this copy.
    Setup,
    /// The installed copy is the same version or newer: start it and exit.
    StartInstalled,
    /// The installed copy has this version but is another build of it: the start-up asks whether
    /// to open the installed copy (`StartInstalled`) or replace it (`ReplaceInstalled`).
    OtherBuild,
    /// The installed copy is older (or its version unreadable): replace it like self-update.
    ReplaceInstalled,
}

/// The rule of §2.1 step 1.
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
        Some(installed) if installed >= facts.running_version => Role::StartInstalled,
        // An unreadable installed exe is replaced, as self-update's replacing copy allows.
        _ => Role::ReplaceInstalled,
    }
}

/// Whether two paths name the same existing file.
fn same_file(a: &Path, b: &Path) -> bool {
    matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// Reads the facts of this start. `entry` is the uninstall entry; it is never read for a
/// `--data-dir` sandbox. A registry read error counts as installed (logged): a launcher that is
/// installed must not be sent to setup by a passing error.
pub fn facts(paths: &AppPaths, running: &Path, entry: &dyn EntryStore) -> Facts {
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
    // A running exe this process cannot resolve (no path, an unusual volume) counts as the
    // installed one: a launcher that does not know where it runs never hands off, so it can never
    // start itself over and over.
    let running_unknown = fs::canonicalize(running).is_err();
    let running_is_installed = exe_present && (running_unknown || same_file(running, &exe));
    // The version is only needed when this copy is not the installed one.
    let installed_bytes = (exe_present && !running_is_installed)
        .then(|| fs::read(&exe).ok())
        .flatten();
    let installed_version = installed_bytes
        .as_deref()
        .and_then(|bytes| selfupdate::exe_version(bytes).ok());
    let running_version = selfupdate::running_version();
    // The bytes are compared only for the same version, where a hand-off could hide a rebuild.
    let other_build = installed_version == Some(running_version)
        && installed_bytes
            .as_deref()
            .is_some_and(|installed| fs::read(running).is_ok_and(|bytes| bytes != installed));
    Facts {
        running_is_installed,
        installed: exe_present && registered,
        installed_version,
        running_version,
        other_build,
    }
}

/// What the start-up continues with after [`act`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Another copy took over: this process exits (0).
    Exit,
    /// This process runs the launcher; `installed` is false when setup must run (S2).
    Run { installed: bool },
}

/// The request that starts the installed copy with this start's arguments.
pub fn installed_request(paths: &AppPaths, args: &[OsString]) -> unelevated::Request {
    unelevated::Request {
        program: paths.installed_exe(),
        args: args.to_vec(),
        working_dir: Some(paths.local_root().to_path_buf()),
    }
}

/// Stages `running` as the replacing copy and returns the request that starts it
/// (`selfupdate::stage`, `record_attempt`, `replace_args`: the self-update protocol).
pub fn replacing_request(paths: &AppPaths, running: &Path) -> std::io::Result<unelevated::Request> {
    let version = selfupdate::running_version();
    let bytes = fs::read(running)?;
    let staged = selfupdate::stage(paths, version, &bytes)?;
    // A copy that never runs still counts as a failed update at the next start (§6).
    selfupdate::record_attempt(paths, version);
    Ok(unelevated::Request {
        working_dir: staged.parent().map(Path::to_path_buf),
        args: selfupdate::replace_args(std::process::id(), paths.override_root()),
        program: staged,
    })
}

/// Carries out `role`. `before_start` runs right before another launcher is started (it
/// releases the single-instance claim). The copies are started unelevated, like every launcher
/// start (an elevated download never makes the installed launcher elevated). A start that fails
/// is logged and this process runs the launcher itself.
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
        // The start-up resolves `OtherBuild` by asking; without an answer the installed copy wins.
        Role::StartInstalled | Role::OtherBuild => {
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
                // It never ran: take back the failure written for it, so the installed launcher
                // still offers that version through its own update.
                Ok(_) => drop(selfupdate::take_last_result(paths)),
                Err(error) => log::error(AREA, "Could not stage this launcher", &error),
            }
            // The installed launcher still runs and updates itself (§6).
            if start(&installed_request(paths, args), "the installed launcher") {
                Next::Exit
            } else {
                Next::Run { installed: true }
            }
        }
    }
}
