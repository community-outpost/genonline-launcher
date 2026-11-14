//! The launcher (UI process) side of an update: `PrepareGameUpdateAsync` and
//! `DownloadAndStartUpdateAsync` (spec 4.5), repair (spec 4.6, the same flow) and the Easy
//! Anti-Cheat setup download (spec 4.7).

use super::{
    AREA, Cancel, ManifestCheck, Progress, UpdateClient, UpdateError,
    apply::{ApplyRequest, Mode},
    extract,
    helper::{self, Elevator, HELPER_EXE},
    runtime::{self, RuntimePackage},
    sanitize_path_segment,
};
use crate::{config::UpdaterSettings, fsutil, log, vcruntime::RuntimeAction};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// A downloaded, verified and extracted update with its helper copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prepared {
    pub staging: PathBuf,
    pub helper: PathBuf,
    pub identity: String,
}

/// `%LOCALAPPDATA%\GeneralsOnline\Updates`.
pub fn updates_root(local_root: &Path) -> PathBuf {
    local_root.join("Updates")
}

/// `TryDeleteStagingDirectory`: only a folder strictly inside the updates root is deleted.
pub fn delete_staging(updates_root: &Path, staging: &Path) {
    if fsutil::is_strictly_within(updates_root, staging) && staging.is_dir() {
        let _ = fs::remove_dir_all(staging);
    }
}

/// Removes staging folders left by earlier updates (the C# launcher never deletes them after a
/// successful update). A folder whose helper is still running cannot be deleted and is skipped.
pub fn cleanup_stale(updates_root: &Path) {
    let Ok(entries) = fs::read_dir(updates_root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_plain_dir = fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir())
            && !fsutil::is_reparse_point(&path).unwrap_or(true);
        if is_plain_dir {
            delete_staging(updates_root, &path);
        }
    }
}

/// `PrepareGameUpdateAsync`: staging folder `<updates>\<identity>-<token>` with `package.zip`,
/// `payload\` and `helper\GenOnlineLauncher.exe` (a copy of `current_exe`). Everything is removed again
/// on failure or cancellation.
pub async fn prepare(
    client: &UpdateClient,
    check: &ManifestCheck,
    settings: &UpdaterSettings,
    updates_root: &Path,
    current_exe: &Path,
    progress: &(dyn Fn(Progress) + Send + Sync),
    cancel: &Cancel,
) -> Result<Prepared, UpdateError> {
    let identity = check.manifest.release_identity(settings);
    let staging = updates_root.join(format!(
        "{}-{}",
        sanitize_path_segment(&identity),
        fsutil::unique_token()
    ));
    fs::create_dir_all(&staging)?;
    let result = async {
        let archive = staging.join("package.zip");
        client
            .download(
                &check.manifest,
                Some(&check.source),
                &archive,
                progress,
                cancel,
            )
            .await?;
        progress(Progress::Verifying);
        let (zip, payload, token) = (archive.clone(), staging.join("payload"), cancel.clone());
        tokio::task::spawn_blocking(move || extract::extract_safely(&zip, &payload, &token))
            .await
            .map_err(|e| UpdateError::Io(std::io::Error::other(e)))??;
        // The archive is no longer needed once extracted.
        let _ = fs::remove_file(&archive);
        cancel.check()?;
        let helper_dir = staging.join("helper");
        fs::create_dir_all(&helper_dir)?;
        let helper = helper_dir.join(HELPER_EXE);
        fs::copy(current_exe, &helper)?;
        Ok(Prepared {
            staging: staging.clone(),
            helper,
            identity: identity.clone(),
        })
    }
    .await;
    if result.is_err() {
        delete_staging(updates_root, &staging);
    }
    result
}

/// Stages a runtime-only run (no game update pending): `<updates>\runtime-<token>` with the
/// verified redistributable in `runtime\` and `helper\GenOnlineLauncher.exe`, a copy of
/// `current_exe`. Everything is removed again on failure or cancellation.
pub async fn prepare_runtime(
    http: &reqwest::Client,
    package: &RuntimePackage,
    updates_root: &Path,
    current_exe: &Path,
    progress: &(dyn Fn(Progress) + Send + Sync),
    cancel: &Cancel,
) -> Result<Prepared, UpdateError> {
    let staging = updates_root.join(format!("runtime-{}", fsutil::unique_token()));
    fs::create_dir_all(&staging)?;
    let result = async {
        runtime::stage(http, package, &staging, progress, cancel).await?;
        cancel.check()?;
        let helper_dir = staging.join("helper");
        fs::create_dir_all(&helper_dir)?;
        let helper = helper_dir.join(HELPER_EXE);
        fs::copy(current_exe, &helper)?;
        Ok(Prepared {
            staging: staging.clone(),
            helper,
            identity: "runtime".to_owned(),
        })
    }
    .await;
    if result.is_err() {
        delete_staging(updates_root, &staging);
    }
    result
}

/// Starts the prepared helper elevated with `args`; a declined prompt or a failed start deletes
/// the staging folder.
fn launch_helper(
    prepared: &Prepared,
    args: &[std::ffi::OsString],
    elevator: &dyn Elevator,
    updates_root: &Path,
) -> Result<(), UpdateError> {
    let working_dir = prepared
        .helper
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    match elevator.launch(&prepared.helper, args, &working_dir) {
        Ok(()) => {
            log::info(AREA, "Update helper started");
            Ok(())
        }
        Err(error) => {
            delete_staging(updates_root, &prepared.staging);
            if error.raw_os_error() == Some(crate::eac::ERROR_CANCELLED) {
                Err(UpdateError::UacCancelled)
            } else {
                Err(UpdateError::HelperStart(error))
            }
        }
    }
}

/// Starts the runtime-only helper elevated (`--install-runtime`). Blocks while the UAC prompt is
/// open, so call it off the UI thread.
pub fn start_runtime_helper(
    prepared: &Prepared,
    action: RuntimeAction,
    restart_executable: &Path,
    parent_pid: u32,
    data_dir: Option<&Path>,
    elevator: &dyn Elevator,
    updates_root: &Path,
) -> Result<(), UpdateError> {
    let args = helper::install_runtime_arguments(
        &prepared.staging,
        action,
        restart_executable,
        parent_pid,
        data_dir,
    );
    launch_helper(prepared, &args, elevator, updates_root)
}

/// `DownloadAndStartUpdateAsync` after the prepare step: starts the helper elevated. Blocks while
/// the UAC prompt is open, so call it off the UI thread. A declined prompt or a failed start
/// deletes the staging folder.
#[allow(clippy::too_many_arguments)]
pub fn start_helper(
    prepared: &Prepared,
    target: &Path,
    documents: &Path,
    install_eac: bool,
    play_after: bool,
    restart_executable: &Path,
    parent_pid: u32,
    data_dir: Option<&Path>,
    elevator: &dyn Elevator,
    updates_root: &Path,
) -> Result<(), UpdateError> {
    start_helper_with_runtime(
        prepared,
        target,
        documents,
        install_eac,
        false,
        play_after,
        None,
        restart_executable,
        parent_pid,
        data_dir,
        elevator,
        updates_root,
    )
}

/// `start_helper` for an update whose staging folder also holds the verified runtime
/// (`runtime`): the helper runs it after the game files committed. `install_eos` (EOS P2P on)
/// installs the EOS plugin even when its folder is missing.
#[allow(clippy::too_many_arguments)]
pub fn start_helper_with_runtime(
    prepared: &Prepared,
    target: &Path,
    documents: &Path,
    install_eac: bool,
    install_eos: bool,
    play_after: bool,
    runtime: Option<RuntimeAction>,
    restart_executable: &Path,
    parent_pid: u32,
    data_dir: Option<&Path>,
    elevator: &dyn Elevator,
    updates_root: &Path,
) -> Result<(), UpdateError> {
    let request = ApplyRequest {
        staging: prepared.staging.clone(),
        target: target.to_path_buf(),
        documents: documents.to_path_buf(),
        version: prepared.identity.clone(),
        install_eac,
        install_eos,
        mode: Mode::Interactive,
    };
    let args = helper::apply_arguments_with_runtime(
        &request,
        restart_executable,
        parent_pid,
        data_dir,
        play_after,
        runtime,
    );
    launch_helper(prepared, &args, elevator, updates_root)
}

/// `DownloadEasyAntiCheatSetupAsync`: downloads and verifies the full package into
/// `<temp>\GeneralsOnline-EAC-<token>`, extracts only the setup entry and moves it to
/// `destination` (`EacLocations::cached_installer`). The temporary folder is always removed.
pub async fn download_eac_setup(
    client: &UpdateClient,
    settings: &UpdaterSettings,
    destination: &Path,
    temp_root: &Path,
    cancel: &Cancel,
) -> Result<PathBuf, UpdateError> {
    let check = client.fetch_manifest().await?;
    let staging = temp_root.join(format!("GeneralsOnline-EAC-{}", fsutil::unique_token()));
    fs::create_dir_all(&staging)?;
    let result = async {
        let archive = staging.join("package.zip");
        client
            .download(
                &check.manifest,
                Some(&check.source),
                &archive,
                &|_| {},
                cancel,
            )
            .await?;
        let extracted = staging.join("EasyAntiCheat_EOS_Setup.exe");
        let entry = settings.easy_anticheat.installer_archive_path.clone();
        let (zip, out) = (archive.clone(), extracted.clone());
        tokio::task::spawn_blocking(move || extract::extract_single(&zip, &entry, &out))
            .await
            .map_err(|e| UpdateError::Io(std::io::Error::other(e)))??;
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        if fs::rename(&extracted, destination).is_err() {
            // Another volume: copy instead.
            fs::copy(&extracted, destination)?;
        }
        Ok(destination.to_path_buf())
    }
    .await;
    let _ = fs::remove_dir_all(&staging);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_staging_folders_are_removed_but_nothing_outside() {
        let dir = tempfile::tempdir().unwrap();
        let updates = dir.path().join("Updates");
        fs::create_dir_all(updates.join("240117-a/payload")).unwrap();
        fs::write(updates.join("last-update-result.json"), "{}").unwrap();
        fs::write(dir.path().join("keep.txt"), "k").unwrap();
        cleanup_stale(&updates);
        assert!(!updates.join("240117-a").exists());
        assert!(updates.join("last-update-result.json").exists());
        delete_staging(&updates, dir.path());
        assert!(dir.path().join("keep.txt").exists());
    }
}
