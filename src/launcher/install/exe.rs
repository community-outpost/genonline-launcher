use super::AREA;
use crate::{
    game::paths::AppPaths,
    platform::{fsutil, log},
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// What [`install_exe`] changed, to finish or undo it.
pub(crate) struct InstalledExe {
    pub(super) installed: PathBuf,
    replaced: PathBuf,
    copied: bool,
    /// An installed copy from before was renamed to `.old`.
    moved_old: bool,
}

impl InstalledExe {
    /// The installed exe stays as it is (a newer launcher setup does not replace).
    pub(super) fn kept(paths: &AppPaths) -> Self {
        Self {
            installed: paths.installed_exe(),
            replaced: paths.replaced_exe(),
            copied: false,
            moved_old: false,
        }
    }

    /// The running launcher is the installed one, so nothing is copied, finished or undone.
    pub(super) fn in_place(running: PathBuf) -> Self {
        Self {
            installed: running,
            replaced: PathBuf::new(),
            copied: false,
            moved_old: false,
        }
    }

    /// A replaced copy that still runs stays until the next start.
    pub(crate) fn finish(&self) {
        if self.moved_old
            && let Err(error) = fs::remove_file(&self.replaced)
        {
            log::info(
                AREA,
                &format!(
                    "{} stays until the next start: {error}",
                    self.replaced.display()
                ),
            );
        }
    }

    pub(crate) fn undo(&self) {
        if self.copied
            && let Err(error) = fs::remove_file(&self.installed)
        {
            log::error(AREA, "Could not remove the installed launcher", &error);
        }
        if self.moved_old
            && let Err(error) = fs::rename(&self.replaced, &self.installed)
        {
            log::error(AREA, "Could not restore the installed launcher", &error);
        }
    }
}

/// Windows allows renaming a running exe, so an installed copy from before is moved to `.old` first.
/// The copy goes through a temporary file and a rename.
pub(crate) fn install_exe(running: &Path, paths: &AppPaths) -> io::Result<InstalledExe> {
    let installed = paths.installed_exe();
    let replaced = paths.replaced_exe();
    let mut done = InstalledExe {
        installed: installed.clone(),
        replaced: replaced.clone(),
        copied: false,
        moved_old: false,
    };
    if fsutil::same_file(running, &installed) {
        log::info(AREA, "The launcher already runs from its installed place");
        return Ok(done);
    }
    fs::create_dir_all(paths.local_root())?;
    let mut temporary = installed.as_os_str().to_owned();
    temporary.push(format!(".{}.tmp", fsutil::unique_token()));
    let temporary = PathBuf::from(temporary);
    let result = (|| {
        fs::copy(running, &temporary)?;
        if installed.exists() {
            match fs::remove_file(&replaced) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            fs::rename(&installed, &replaced)?;
            done.moved_old = true;
        }
        if let Err(error) = fs::rename(&temporary, &installed) {
            if done.moved_old {
                fs::rename(&replaced, &installed)?;
                done.moved_old = false;
            }
            return Err(error);
        }
        done.copied = true;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    log::info(
        AREA,
        &format!("Installed the launcher as {}", installed.display()),
    );
    Ok(done)
}

/// How "Open Generals Online" on Finished continues.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opening {
    /// This process switches to the launcher home.
    InProcess,
    /// The installed copy was started, and this downloaded copy exits.
    Started,
}

/// Starts the installed copy unelevated when `running_exe` is a downloaded copy, and falls back to
/// this process when the start fails.
pub fn open_installed(
    paths: &AppPaths,
    running_exe: &Path,
    platform: &dyn crate::platform::unelevated::Platform,
) -> Opening {
    let installed = paths.installed_exe();
    if !installed.is_file() || fsutil::same_file(running_exe, &installed) {
        return Opening::InProcess;
    }
    let mut args = Vec::new();
    if let Some(root) = paths.override_root() {
        args.push("--data-dir".into());
        args.push(root.as_os_str().to_owned());
    }
    let request = crate::platform::unelevated::Request {
        program: installed,
        args,
        working_dir: Some(paths.local_root().to_path_buf()),
    };
    match crate::platform::unelevated::launch_unelevated(platform, &request) {
        Ok(_) => {
            log::info(
                AREA,
                "Started the installed launcher; the downloaded copy closes",
            );
            Opening::Started
        }
        Err(error) => {
            log::error(AREA, "Could not start the installed launcher", &error);
            Opening::InProcess
        }
    }
}
