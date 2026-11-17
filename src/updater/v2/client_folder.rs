//! The client release folder (PATCH_FORMAT 3.1, 6.3 steps 1-4, phases B1 and B3), one per channel
//! and game: `client\<channel>\.<game>-new\` is built from the store, then swapped in as
//! `client\<channel>\<game>\` by two renames within `client\<channel>\`, and recovered at
//! start-up.
//!
//! - Build: every file is hard-linked from its store body (7.1), falling back to a copy whose
//!   SHA-256 is checked; every size is checked; files are read-only. The release identity file
//!   [`IDENTITY_FILE`] is written last: a folder is "complete" exactly when it holds a valid one.
//! - Swap: refused while any process runs from `client\<channel>\<game>\`; that folder moves to
//!   `client\<channel>\releases\<game>\<old id>\` (when that exists, to a trash folder deleted
//!   afterwards), then `client\<channel>\.<game>-new\` becomes `client\<channel>\<game>\`, then
//!   `client\<channel>\<game>.json` is replaced atomically.
//! - Recovery: `client\<channel>\<game>\` missing and the new folder complete finishes the second
//!   rename;
//!   otherwise the old release is renamed back. A record that does not match the folder's
//!   identity (a crash between the rename and the record) is rewritten.
//!
//! Every path passes [`guard`]: below the data root, through no link or junction (11.4).

use super::AREA;
use super::{
    ClientRelease, V2Game, is_hex, safe_segment,
    store::{InstallError, ObjectStore, check_cancel, guard, make_read_only, remove_tree},
    v2_checked_name, windows_key,
};
use crate::{fsutil, log, paths::AppPaths, updater::Cancel};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// Written last into a built client folder; it travels with the folder through the renames.
pub const IDENTITY_FILE: &str = ".genonline-release.json";

/// Which client release a folder or `client\<channel>\<game>.json` holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub id: String,
    /// The SHA-256 of the client manifest's exact bytes (lowercase hex).
    pub manifest_sha256: String,
}

impl Installed {
    fn valid(self) -> Option<Self> {
        (safe_segment(&self.id) && is_hex(&self.manifest_sha256, 64)).then_some(self)
    }
}

/// What a build did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BuildReport {
    pub linked: usize,
    pub copied: usize,
}

/// A finished swap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Swapped {
    pub installed: Installed,
    /// The release that was moved to `client\<channel>\releases\<game>\`, if a client was
    /// installed.
    pub previous: Option<String>,
}

/// What start-up recovery found and did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recovery {
    /// Nothing to do: the folder and the record of the channel and game agree.
    Intact,
    /// No client is installed for the channel and game (and none could be restored).
    NoClient,
    /// An interrupted swap was completed: the new release is installed.
    Finished(String),
    /// An interrupted swap was undone: the previous release is back.
    RolledBack(String),
}

/// Whether a process runs from a folder (6.3 step 2).
pub trait ClientProcesses {
    fn runs_from(&self, folder: &Path) -> bool;
}

/// The running processes of this machine ([`crate::process::running_images`]). When they cannot
/// be listed, a process is assumed to run (the swap waits).
pub struct SystemProcesses;

impl ClientProcesses for SystemProcesses {
    fn runs_from(&self, folder: &Path) -> bool {
        crate::process::running_images().map_or(true, |images| {
            crate::process::any_runs_from(&images, folder)
        })
    }
}

/// How a file is linked from the store; tests replace it to force the copy fallback.
pub(super) type Linker<'a> = &'a dyn Fn(&Path, &Path) -> io::Result<()>;

/// The client folders of one channel and game.
#[derive(Clone, Debug)]
pub struct ClientFolders {
    root: PathBuf,
    /// `client\<channel>\`.
    dir: PathBuf,
    game: V2Game,
}

fn read_identity(path: &Path) -> Option<Installed> {
    let bytes = fsutil::read_limited(path, 64 * 1024).ok()?;
    serde_json::from_slice::<Installed>(&bytes).ok()?.valid()
}

fn write_identity(path: &Path, installed: &Installed) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(installed).map_err(io::Error::other)?;
    fsutil::atomic_write(path, &json)
}

/// A real folder (not a link or junction).
pub(super) fn is_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
        && !fsutil::is_reparse_point(path).unwrap_or(true)
}

pub(super) fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

impl ClientFolders {
    /// `channel` must be a safe segment (letters, digits, `_`, `-`, `.`, not starting with `.`),
    /// such as `live`, `stage` or `dev`.
    pub fn new(paths: &AppPaths, channel: &str, game: V2Game) -> Result<Self, InstallError> {
        if !safe_segment(channel) {
            return Err(InstallError::Unsafe(format!(
                "{channel:?} is not a channel"
            )));
        }
        Ok(Self {
            root: paths.local_root().to_path_buf(),
            dir: paths.client_folders().join(channel),
            game,
        })
    }

    /// The game these folders are for.
    pub fn game(&self) -> V2Game {
        self.game
    }

    /// `client\<channel>\<game>\`: the installed, runnable client.
    pub fn current(&self) -> PathBuf {
        self.dir.join(self.game.machine_name())
    }

    /// `client\<channel>\.<game>-new\`: the folder being built.
    pub fn staging(&self) -> PathBuf {
        self.dir.join(format!(".{}-new", self.game.machine_name()))
    }

    /// `client\<channel>\<game>.json`: the installed release id and its manifest sha256.
    pub fn record(&self) -> PathBuf {
        self.dir.join(format!("{}.json", self.game.machine_name()))
    }

    /// `client\<channel>\releases\<game>\<id>\`: an earlier release of this channel and game.
    pub fn release_dir(&self, id: &str) -> Result<PathBuf, InstallError> {
        if !safe_segment(id) {
            return Err(InstallError::Unsafe(format!("{id:?} is not a release id")));
        }
        Ok(self.releases().join(id))
    }

    fn releases(&self) -> PathBuf {
        self.dir.join("releases").join(self.game.machine_name())
    }

    fn guard(&self, path: &Path) -> Result<(), InstallError> {
        Ok(guard(&self.root, path)?)
    }

    fn remove(&self, path: &Path, store: &ObjectStore) -> Result<(), InstallError> {
        if exists(path) {
            remove_tree(&self.root, path)?;
            store.protect()?;
        }
        Ok(())
    }

    /// The release `client\<channel>\<game>.json` names, if it is valid.
    pub fn installed(&self) -> Option<Installed> {
        self.guard(&self.record()).ok()?;
        read_identity(&self.record())
    }

    /// The release a folder holds, from its [`IDENTITY_FILE`]; `None` when it is incomplete.
    fn identity(&self, folder: &Path) -> Option<Installed> {
        let file = folder.join(IDENTITY_FILE);
        self.guard(&file).ok()?;
        is_folder(folder).then(|| read_identity(&file)).flatten()
    }

    /// The release `client\<channel>\<game>\` holds, from its identity file; `None` when there
    /// is no complete client folder.
    pub fn current_release(&self) -> Option<Installed> {
        self.identity(&self.current())
    }

    /// `client\<channel>\.<game>-new\` is a complete build; the release it holds.
    pub fn staged(&self) -> Option<Installed> {
        self.identity(&self.staging())
    }

    /// Builds `client\<channel>\.<game>-new\` for `release` from the store (6.3 step 1): any earlier
    /// staging folder is deleted first; each file is hard-linked from its body, or copied and its
    /// SHA-256 checked; sizes are checked; files are read-only; the identity file comes last.
    pub fn build(
        &self,
        store: &ObjectStore,
        release: &ClientRelease,
        manifest_sha256: &str,
        cancel: &Cancel,
    ) -> Result<BuildReport, InstallError> {
        self.build_with(store, release, manifest_sha256, cancel, &|from, to| {
            fs::hard_link(from, to)
        })
    }

    pub(super) fn build_with(
        &self,
        store: &ObjectStore,
        release: &ClientRelease,
        manifest_sha256: &str,
        cancel: &Cancel,
        link: Linker<'_>,
    ) -> Result<BuildReport, InstallError> {
        let installed = Installed {
            id: release.id.clone(),
            manifest_sha256: manifest_sha256.to_ascii_lowercase(),
        }
        .valid()
        .ok_or_else(|| InstallError::Unsafe(format!("{:?} is not a release id", release.id)))?;
        let staging = self.staging();
        self.guard(&staging)?;
        check_cancel(cancel)?;
        self.remove(&staging, store)?;
        fs::create_dir_all(&staging)?;
        self.guard(&staging)?;
        let report = populate(
            &self.root,
            store,
            &staging,
            &release.files,
            &[IDENTITY_FILE],
            cancel,
            link,
        )?;
        check_cancel(cancel)?;
        write_identity(&staging.join(IDENTITY_FILE), &installed)?;
        Ok(report)
    }

    /// Swaps the complete staging folder in (6.3 steps 2-3). Refused, with nothing changed,
    /// while a process runs from `client\<channel>\<game>\`.
    pub fn swap(
        &self,
        store: &ObjectStore,
        processes: &dyn ClientProcesses,
    ) -> Result<Swapped, InstallError> {
        self.swap_until(store, processes, false)
    }

    /// [`Self::swap`]; tests stop it right after the first rename (a crash).
    pub(super) fn swap_until(
        &self,
        store: &ObjectStore,
        processes: &dyn ClientProcesses,
        crash_after_first_rename: bool,
    ) -> Result<Swapped, InstallError> {
        let (current, staging, record) = (self.current(), self.staging(), self.record());
        for path in [&current, &staging, &record, &self.releases()] {
            self.guard(path)?;
        }
        let new = self.staged().ok_or(InstallError::NotComplete)?;
        if processes.runs_from(&current) {
            return Err(InstallError::GameRunning);
        }
        let mut previous = None;
        let mut trash = None;
        // Where the old client went, so a failed second rename can put it back.
        let mut moved_to = None;
        if exists(&current) {
            let old_id = self
                .identity(&current)
                .or_else(|| self.installed())
                .map_or_else(
                    || format!("unrecorded-{}", fsutil::unique_token()),
                    |i| i.id,
                );
            let keep = self.release_dir(&old_id)?;
            self.guard(&keep)?;
            fs::create_dir_all(self.releases())?;
            self.guard(&self.releases())?;
            if exists(&keep) {
                let bin = self
                    .releases()
                    .join(format!(".trash-{}", fsutil::unique_token()));
                self.guard(&bin)?;
                fs::rename(&current, &bin)?;
                moved_to = Some(bin.clone());
                trash = Some(bin);
            } else {
                fs::rename(&current, &keep)?;
                moved_to = Some(keep);
            }
            previous = Some(old_id);
        }
        if crash_after_first_rename {
            return Err(InstallError::Io(io::Error::other("simulated crash")));
        }
        if let Err(error) = fs::rename(&staging, &current) {
            // Windows refuses a folder rename while a file in it is open without delete
            // sharing (an antivirus scan, the indexer, a preview pane): put the old client back,
            // so the channel never stays without one (6.3).
            if let Some(from) = &moved_to
                && let Err(undo) = fs::rename(from, &current)
            {
                log::error(
                    AREA,
                    "Could not put the previous client back after a failed swap",
                    &undo,
                );
            }
            return Err(error.into());
        }
        write_identity(&record, &new)?;
        // The swap and its record are done: a trash folder that cannot be deleted now is left
        // for the next recovery, not reported as a failed update.
        if let Some(trash) = trash
            && let Err(error) = self.remove(&trash, store)
        {
            log::warning(
                AREA,
                &format!(
                    "Could not delete {} after the swap: {error}",
                    trash.display()
                ),
            );
        }
        Ok(Swapped {
            installed: new,
            previous,
        })
    }

    /// Start-up recovery (6.3 step 4). A channel and game never end without a runnable client
    /// when one was installed: a missing `client\<channel>\<game>\` is replaced by the complete new folder, else
    /// by the previous release. Trash folders of interrupted swaps and an incomplete staging
    /// folder are deleted.
    pub fn recover(&self, store: &ObjectStore) -> Result<Recovery, InstallError> {
        let (current, staging, record) = (self.current(), self.staging(), self.record());
        for path in [&current, &staging, &record, &self.releases()] {
            self.guard(path)?;
        }
        if let Ok(entries) = fs::read_dir(self.releases()) {
            for entry in entries.flatten() {
                if entry.file_name().to_string_lossy().starts_with(".trash-") {
                    self.remove(&entry.path(), store)?;
                }
            }
        }
        let staged = self.staged();
        // Finishing the second rename can fail for the same reason the swap did (a file in the
        // new folder held open): then the previous release comes back instead.
        let finished = match (exists(&current), staged) {
            (false, Some(new)) => match fs::rename(&staging, &current) {
                Ok(()) => Some(new),
                Err(error) => {
                    log::warning(
                        AREA,
                        &format!("Could not finish the client swap ({error}); rolling back"),
                    );
                    None
                }
            },
            _ => None,
        };
        let outcome = if let Some(new) = finished {
            write_identity(&record, &new)?;
            Recovery::Finished(new.id)
        } else if !exists(&current) {
            if let Some(old) = self.installed()
                && let Ok(keep) = self.release_dir(&old.id)
                && self.guard(&keep).is_ok()
                && is_folder(&keep)
            {
                fs::rename(&keep, &current)?;
                Recovery::RolledBack(old.id)
            } else {
                Recovery::NoClient
            }
        } else {
            match self.identity(&current) {
                Some(identity) if self.installed().as_ref() != Some(&identity) => {
                    write_identity(&record, &identity)?;
                    Recovery::Finished(identity.id)
                }
                _ => Recovery::Intact,
            }
        };
        if exists(&staging) && self.staged().is_none() {
            self.remove(&staging, store)?;
        }
        Ok(outcome)
    }
}

/// Fills `folder` (created, empty) with `files` from the store (6.3 step 1, 6.4 steps 1-2): each
/// file is hard-linked from its body, or copied and its SHA-256 checked; every size is checked;
/// files are read-only. A file named like one of `reserved` (the launcher's identity files) is
/// refused. Every path passes [`guard`].
pub(super) fn populate<'a>(
    root: &Path,
    store: &ObjectStore,
    folder: &Path,
    files: impl IntoIterator<Item = &'a super::FileEntry>,
    reserved: &[&str],
    cancel: &Cancel,
    link: Linker<'_>,
) -> Result<BuildReport, InstallError> {
    let reserved: Vec<String> = reserved.iter().map(|name| windows_key(name)).collect();
    let mut report = BuildReport::default();
    for file in files {
        check_cancel(cancel)?;
        let name = v2_checked_name(&file.path).map_err(InstallError::Unsafe)?;
        if reserved.contains(&windows_key(&name)) {
            return Err(InstallError::Unsafe(format!(
                "{:?} is reserved for the launcher",
                file.path
            )));
        }
        let body = store.verified_body(&file.sha256, file.size)?;
        let target = folder.join(&name);
        guard(root, &target)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        guard(root, &target)?;
        if link(&body, &target).is_ok() {
            report.linked += 1;
        } else {
            fs::copy(&body, &target)?;
            let actual = fsutil::sha256_file_hex_upper(&target)?;
            if !actual.eq_ignore_ascii_case(&file.sha256) {
                remove_tree(root, &target)?;
                return Err(InstallError::Integrity(format!(
                    "the copy of {:?} has SHA-256 {actual}, not {}",
                    file.path, file.sha256
                )));
            }
            report.copied += 1;
        }
        let length = fs::symlink_metadata(&target)?.len();
        if length != file.size {
            return Err(InstallError::Integrity(format!(
                "{:?} has {length} bytes, not {}",
                file.path, file.size
            )));
        }
        make_read_only(&target)?;
    }
    Ok(report)
}

/// Everything for one client release after a valid check: cache the verified manifest (7.1),
/// download the missing objects (6.2), build the new folder and swap it in (6.3). The channel
/// and game are the target pointer's, which the check matched against the ones asked for.
pub async fn install_client(
    client: &super::V2Client,
    target: &super::Target,
    paths: &AppPaths,
    processes: &dyn ClientProcesses,
    free_space: &dyn crate::updater::diskspace::FreeSpace,
    cancel: &Cancel,
) -> Result<Swapped, InstallError> {
    let store = ObjectStore::new(paths);
    let folders = ClientFolders::new(paths, &target.pointer.channel, target.pointer.game)?;
    let pin = &target.pointer.client;
    if let Err(error) = store.cache_client_manifest(
        target.pointer.game,
        &pin.id,
        &target.client_manifest.body,
        &target.client_manifest.signature,
    ) {
        crate::log::warning(
            super::AREA,
            &format!("Could not cache the client manifest {}: {error}", pin.id),
        );
    }
    client
        .fetch_objects(&target.client.files, &store, free_space, cancel)
        .await?;
    folders.build(&store, &target.client, &pin.sha256, cancel)?;
    folders.swap(&store, processes)
}
